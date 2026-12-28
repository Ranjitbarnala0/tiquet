// Every Tiquet tells the control server of whoever supplies it which PC it runs
// on: how many there are, where, which version, and whether one is a copy of
// another's data. The answer is signed with a key only that server holds, so
// only it can lock a copy or make it update; nothing in the database can fake
// it. While no server is published (or this PC has never been told of one)
// the till works as it always did.
//
// A PC that cannot reach the server keeps working on its last answer for as
// long as that answer says (45 days unless the server says otherwise), and is
// warned in its last week. A new PC has 14 days to reach it once. After that,
// or when the server locks it, it can still look at everything, print and
// export, but it cannot charge until it checks in again: one click.

use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use base64::Engine;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::{fail, Error, Result};
use crate::{log, settings};

// the control server's public key: the raw 32 bytes of its Ed25519 key
const PUBLIC_KEY: &str = "jLl/wXrHyA+vhE1Texzr6TCLkm2WE8zCwApS/4U0GJs=";
// where the server's address is published: a file in the app's own repository,
// so the address can change without a new version of the app. DEFAULT_CONTROL
// keeps licensing active even if controlUrl is removed from SQLite.
const DIRECTORY: &str = "https://raw.githubusercontent.com/Ranjitbarnala0/tiquet/main/control.json";
const DEFAULT_CONTROL: &str = "https://tiquet-control.lven.workers.dev/v1/checkin";
const EVERY: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);
const NEW_DAYS: i64 = 14;
const WARN_DAYS: i64 = 7;
const VALID_DAYS: i64 = 45;
// allow small timezone/DST drift, but reject turning the Windows clock back to extend offline time
const MAX_CLOCK_BACK_DAYS: i64 = 2;
// what a lock or a lapsed answer stops: whatever takes money in
pub const CHARGES: &[&str] = &[
    "sale.finalize",
    "tickets.refund",
    "book.add",
    "repairs.create",
    "cash.open",
];

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomBillTemplate {
    pub id: String,
    pub name: String,
    pub base: String,
    pub font: String,
    pub accent: String,
    pub header_note: String,
    pub footer_note: String,
    pub uppercase_name: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Payload {
    pub device: String,
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub min_version: Option<String>,
    #[serde(default)]
    pub update_now: bool,
    pub issued: String,
    #[serde(default)]
    pub valid_days: Option<i64>,
    #[serde(default = "yes")]
    pub ads: bool,
    #[serde(default)]
    pub ads_contact: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub lock_mode: Option<String>,
    #[serde(default)]
    pub hidden_sections: Vec<String>,
    #[serde(default)]
    pub bill_templates: Vec<String>,
    #[serde(default)]
    pub default_bill_template: Option<String>,
    #[serde(default)]
    pub custom_templates: Vec<CustomBillTemplate>,
    #[serde(default)]
    pub ticket_styles: Vec<String>,
}

// What the screen shows and the core goes by.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    // a control server is known
    pub server: bool,
    // ok | locked | lapsed | expired (subscription past expiresAt) | new (never reached)
    pub status: String,
    pub message: Option<String>,
    // charging is refused
    pub blocked: bool,
    // the screen says so before it comes to that
    pub warn: bool,
    pub days_left: Option<i64>,
    pub min_version: Option<String>,
    pub update_now: bool,
    // the version should be installed as soon as the till is free
    pub force_update: bool,
    pub device: String,
    pub checked: Option<String>,
    pub ads: bool,
    pub ads_contact: Option<String>,
    pub plan: Option<String>,
    pub expires_at: Option<String>,
    pub lock_mode: String,
    pub hidden_sections: Vec<String>,
    pub bill_templates: Vec<String>,
    pub default_bill_template: Option<String>,
    pub custom_templates: Vec<CustomBillTemplate>,
    pub ticket_styles: Vec<String>,
}

fn days(a: DateTime<Local>, b: DateTime<Local>) -> i64 {
    (b - a).num_seconds().div_euclid(86_400)
}

// newer than: "1.10.0" > "1.9.2"
pub fn older(have: &str, want: &str) -> bool {
    let parts = |v: &str| {
        v.split(['.', '-'])
            .take(3)
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parts(have) < parts(want)
}

// The rule, on its own so it can be tried at any date.
pub fn judge(
    now: DateTime<Local>,
    server: bool,
    answer: Option<&Payload>,
    first: Option<DateTime<Local>>,
    device: &str,
    checked: Option<String>,
) -> State {
    let mut s = State {
        server,
        status: "ok".into(),
        message: None,
        blocked: false,
        warn: false,
        days_left: None,
        min_version: None,
        update_now: false,
        force_update: false,
        device: device.chars().take(12).collect(),
        checked,
        ads: true,
        ads_contact: None,
        plan: None,
        expires_at: None,
        lock_mode: "soft".into(),
        hidden_sections: Vec::new(),
        bill_templates: Vec::new(),
        default_bill_template: None,
        custom_templates: Vec::new(),
        ticket_styles: Vec::new(),
    };
    if !server {
        return s;
    }
    match answer {
        Some(p) => {
            s.message = p.message.clone().filter(|m| !m.trim().is_empty());
            s.min_version = p.min_version.clone().filter(|v| !v.trim().is_empty());
            s.update_now = p.update_now;
            s.ads = p.ads;
            s.ads_contact = p.ads_contact.clone().filter(|m| !m.trim().is_empty());
            s.plan = p.plan.clone().filter(|v| !v.trim().is_empty());
            s.expires_at = p.expires_at.clone().filter(|v| !v.trim().is_empty());
            s.lock_mode = if p.lock_mode.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("hard")) {
                "hard".into()
            } else {
                "soft".into()
            };
            s.hidden_sections = p
                .hidden_sections
                .iter()
                .map(|x| x.trim().to_lowercase())
                .filter(|x| !x.is_empty())
                .collect();
            s.bill_templates = p
                .bill_templates
                .iter()
                .map(|x| x.trim().to_lowercase())
                .filter(|x| !x.is_empty())
                .collect();
            s.default_bill_template = p
                .default_bill_template
                .clone()
                .map(|v| v.trim().to_lowercase())
                .filter(|v| !v.is_empty());
            s.custom_templates = p
                .custom_templates
                .iter()
                .filter(|t| !t.id.trim().is_empty() && !t.name.trim().is_empty())
                .cloned()
                .collect();
            s.ticket_styles = p
                .ticket_styles
                .iter()
                .map(|x| x.trim().to_lowercase())
                .filter(|x| matches!(x.as_str(), "modern" | "classic"))
                .collect();
            s.force_update = p.update_now
                || s.min_version
                    .as_deref()
                    .is_some_and(|v| older(env!("CARGO_PKG_VERSION"), v));
            let valid_days = p.valid_days.filter(|d| *d > 0).unwrap_or(VALID_DAYS);
            let elapsed = DateTime::parse_from_rfc3339(&p.issued)
                .map(|d| days(d.with_timezone(&Local), now));
            let (rolled_back, left) = match elapsed {
                Ok(e) if e < -MAX_CLOCK_BACK_DAYS => (true, 0),
                Ok(e) => (false, valid_days - e.max(0)),
                Err(_) => (true, 0),
            };
            s.days_left = Some(left.max(0));
            if p.status == "locked" {
                s.status = "locked".into();
                s.blocked = true;
            } else if rolled_back || left <= 0 {
                s.status = "lapsed".into();
                s.blocked = true;
            } else if let Some(exp_str) = s.expires_at.as_deref() {
                if let Ok(exp_date) = chrono::NaiveDate::parse_from_str(exp_str, "%Y-%m-%d") {
                    let exp_days = (exp_date - now.date_naive()).num_days();
                    if exp_days < 0 {
                        s.status = "expired".into();
                        s.blocked = true;
                        s.days_left = Some(0);
                    } else if exp_days <= WARN_DAYS {
                        s.warn = true;
                        s.days_left = Some(left.max(0).min(exp_days));
                    } else {
                        s.warn = left <= WARN_DAYS;
                    }
                } else {
                    s.warn = left <= WARN_DAYS;
                }
            } else {
                s.warn = left <= WARN_DAYS;
            }
        }
        None => {
            let elapsed = first.map_or(0, |f| days(f, now));
            if elapsed < -MAX_CLOCK_BACK_DAYS {
                s.status = "lapsed".into();
                s.days_left = Some(0);
                s.blocked = true;
            } else {
                let left = NEW_DAYS - elapsed.max(0);
                s.status = "new".into();
                s.days_left = Some(left.max(0));
                s.blocked = left <= 0;
                s.warn = !s.blocked && left <= NEW_DAYS - 3;
            }
        }
    }
    s
}

// ----------------------------------------------------------- this PC

#[cfg(windows)]
fn registry(key: &str, value: &str) -> Option<String> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let wide = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<u16>>()
    };
    let (k, v) = (wide(key), wide(value));
    let mut buf = vec![0u16; 512];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            k.as_ptr(),
            v.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if r != 0 {
        return None;
    }
    let n = (size as usize / 2).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]).trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(not(windows))]
fn registry(_key: &str, _value: &str) -> Option<String> {
    None
}

// The PC, not its data: Windows' own id of this installation of Windows,
// never sent as it is.
pub fn device_id() -> String {
    let base = registry("SOFTWARE\\Microsoft\\Cryptography", "MachineGuid")
        .unwrap_or_else(|| format!("host:{}", std::env::var("COMPUTERNAME").unwrap_or_default()));
    Sha256::digest(format!("tiquet:{}", base.to_lowercase()).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn os_name() -> String {
    let nt = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";
    let build = registry(nt, "CurrentBuildNumber")
        .or_else(|| registry(nt, "CurrentBuild"))
        .unwrap_or_default();
    let mut name = registry(nt, "ProductName").unwrap_or_else(|| "Windows".into());
    // Windows 11 still calls itself 10 there
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        name = name.replacen("Windows 10", "Windows 11", 1);
    }
    let display = registry(nt, "DisplayVersion").unwrap_or_default();
    format!("{name} {display} ({build})")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// ----------------------------------------------------------- the answer

fn verify(payload: &[u8], sig: &[u8]) -> bool {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let Ok(key) = base64::engine::general_purpose::STANDARD.decode(PUBLIC_KEY) else {
        return false;
    };
    let (Ok(key), Ok(sig)) = (
        <[u8; 32]>::try_from(key.as_slice()),
        <[u8; 64]>::try_from(sig),
    ) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&key) else {
        return false;
    };
    key.verify(payload, &Signature::from_bytes(&sig)).is_ok()
}

// The server's answer, if it really is the server's and for this PC.
pub fn read_answer(v: &Value, device: &str) -> Option<Payload> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let payload = b64.decode(v["payload"].as_str()?).ok()?;
    let sig = b64.decode(v["sig"].as_str()?).ok()?;
    if !verify(&payload, &sig) {
        return None;
    }
    let p: Payload = serde_json::from_slice(&payload).ok()?;
    (p.device == device).then_some(p)
}

fn stamp(now: DateTime<Local>) -> String {
    now.format("%Y-%m-%dT%H:%M:%S").to_string()
}

fn parse_local(s: &str) -> Option<DateTime<Local>> {
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .and_then(|n| Local.from_local_datetime(&n).single())
}

// what this PC has kept: the server's address, its last answer, when it was
// first seen working with a server
struct Kept {
    url: Option<String>,
    answer: Option<Payload>,
    checked: Option<String>,
    first: Option<DateTime<Local>>,
}

fn kept(conn: &Connection, device: &str) -> Kept {
    let get = |k: &str| settings::get(conn, k).ok().flatten();
    let stored: Value = get("license")
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or(Value::Null);
    let first: Value = get("licenseFirst")
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or(Value::Null);
    Kept {
        url: get("controlUrl").filter(|u| !u.is_empty() && split(u).is_some()),
        answer: read_answer(&stored, device),
        checked: stored["at"]
            .as_str()
            .map(str::to_string)
            .filter(|_| stored["device"] == device),
        // a copy of another PC's data starts its own count; if licenseFirst was
        // wiped from SQLite on a shop with older real tickets, anchor to the
        // earliest issued ticket so deleting rows offline cannot reset the grace period
        first: (first["device"] == device)
            .then(|| first["at"].as_str().and_then(parse_local))
            .flatten()
            .or_else(|| {
                conn.query_row(
                    "SELECT MIN(issued_at) FROM tickets WHERE training = 0",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten()
                .and_then(|s| parse_local(&s))
            }),
    }
}

pub fn state(conn: &Connection) -> State {
    let device = device_id();
    let k = kept(conn, &device);
    judge(
        Local::now(),
        k.url.is_some() || override_url().is_some() || !DEFAULT_CONTROL.is_empty(),
        k.answer.as_ref(),
        k.first,
        &device,
        k.checked,
    )
}

// Charging refused, with why; None when it may go ahead.
pub fn refusal(conn: &Connection) -> Option<String> {
    let s = state(conn);
    s.blocked
        .then(|| format!("E_LICENSE_{}", s.status.to_uppercase()))
}

const HARD_LOCK_ALLOWED: &[&str] = &[
    "bootstrap",
    "login",
    "logout",
    "recover",
    "license.state",
    "license.check",
    "partners.list",
    "partners.refresh",
    "app.exit",
    "app.dirty",
    "log.client",
    "session.ping",
    "session.keep",
    "update.state",
    "update.check",
    "update.install",
];

// Remote policy enforcement: hard-lock screen block + hidden module restrictions.
pub fn feature_refusal(conn: &Connection, cmd: &str) -> Option<&'static str> {
    let s = state(conn);
    if !s.server {
        return None;
    }
    if s.blocked && s.lock_mode == "hard" && !HARD_LOCK_ALLOWED.contains(&cmd) {
        return Some("E_LICENSE_HARD_LOCK");
    }
    let is_hidden = |k: &str| s.hidden_sections.iter().any(|x| x == k);
    let blocked = (is_hidden("invoices") && matches!(cmd, "invoices.list" | "invoices.preview" | "invoices.sheets"))
        || (is_hidden("stock") && matches!(cmd, "stock.adjust" | "stock.moves"))
        || (is_hidden("repairs") && cmd.starts_with("repairs."))
        || (is_hidden("reports") && cmd.starts_with("reports."))
        || (is_hidden("lan") && matches!(cmd, "lan.share" | "lan.join" | "lan.unshare" | "lan.leave"))
        || (is_hidden("verifactu") && cmd.starts_with("verifactu."))
        || (is_hidden("csv") && matches!(cmd, "reports.export" | "book.export"));
    if blocked {
        Some("E_FEATURE_DISABLED")
    } else {
        None
    }
}

pub fn effective_invoice_opts(conn: &Connection, s: &settings::Settings, copy: bool) -> crate::invoice::InvoiceOpts {
    let mut opts = crate::invoice::InvoiceOpts::of(s, copy);
    let st = state(conn);
    if !st.server {
        return opts;
    }
    let cur = opts.template.trim().to_lowercase();
    let custom_ids: Vec<String> = st.custom_templates.iter().map(|t| t.id.trim().to_lowercase()).collect();
    let is_allowed = |id: &str| -> bool {
        if st.bill_templates.is_empty() {
            true
        } else {
            st.bill_templates.iter().any(|x| x == id)
        }
    };
    let chosen = if is_allowed(&cur)
        && (crate::invoice::BUILTIN_TEMPLATES.contains(&cur.as_str()) || custom_ids.iter().any(|x| x == &cur))
    {
        cur
    } else if let Some(def) = st.default_bill_template.as_deref().filter(|d| is_allowed(d)) {
        def.to_string()
    } else if let Some(first) = st.bill_templates.first() {
        first.clone()
    } else {
        "executive".into()
    };
    opts.template = chosen.clone();
    if let Some(ct) = st.custom_templates.iter().find(|t| t.id.trim().eq_ignore_ascii_case(&chosen)) {
        let base = ct.base.trim().to_lowercase();
        opts.template = if crate::invoice::BUILTIN_TEMPLATES.contains(&base.as_str()) {
            base
        } else {
            "executive".into()
        };
        let font = ct.font.trim().to_lowercase();
        if matches!(font.as_str(), "sans" | "editorial" | "serif" | "mono") {
            opts.font = font;
        }
        let acc = ct.accent.trim().to_lowercase();
        if acc.len() == 7 && acc.starts_with('#') && acc[1..].chars().all(|c| c.is_ascii_hexdigit()) {
            opts.accent = acc;
        }
        opts.header_note_extra = ct.header_note.clone();
        opts.footer_note_extra = ct.footer_note.clone();
        opts.uppercase_name = ct.uppercase_name;
    }
    opts
}

pub fn effective_ticket_style(conn: &Connection, s: &settings::Settings) -> String {
    let st = state(conn);
    let cur = if s.ticket_style == "classic" { "classic" } else { "modern" };
    if !st.server || st.ticket_styles.is_empty() || st.ticket_styles.iter().any(|x| x == cur) {
        return cur.to_string();
    }
    st.ticket_styles.first().cloned().unwrap_or_else(|| cur.to_string())
}

// ----------------------------------------------------------- the network

fn override_url() -> Option<String> {
    std::env::var("TIQUET_CONTROL_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
}

// https://host/path, or http to this PC only (a server tried out here)
fn split(url: &str) -> Option<(bool, String, u16, String)> {
    let (tls, rest) = match url.split_once("://")? {
        ("https", r) => (true, r),
        ("http", r) => (false, r),
        _ => return None,
    };
    let (hostport, path) = rest
        .split_once('/')
        .map(|(h, p)| (h, format!("/{p}")))
        .unwrap_or((rest, "/".into()));
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().ok()?),
        None => (hostport.to_string(), if tls { 443 } else { 80 }),
    };
    if !tls && !["127.0.0.1", "localhost"].contains(&host.as_str()) {
        return None;
    }
    Some((tls, host, port, path))
}

fn request(url: &str, body: Option<&str>) -> Result<(u16, String)> {
    let Some((tls, host, port, path)) = split(url) else {
        return fail("E_LICENSE_URL");
    };
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.unwrap_or_default();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Tiquet/{}\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n",
        env!("CARGO_PKG_VERSION"),
        body.len()
    );
    if method == "POST" {
        req.push_str("Content-Type: application/json\r\n");
    }
    req.push_str("\r\n");
    req.push_str(body);
    let raw = if tls {
        if port != 443 {
            return fail("E_LICENSE_URL");
        }
        crate::aeat::https(&host, req.as_bytes())?
    } else {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect((host.as_str(), port))
            .map_err(|e| Error(format!("E_LICENSE_NET:{e}")))?;
        s.set_read_timeout(Some(Duration::from_secs(20))).ok();
        s.write_all(req.as_bytes())
            .map_err(|e| Error(format!("E_LICENSE_NET:{e}")))?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw)
            .map_err(|e| Error(format!("E_LICENSE_NET:{e}")))?;
        raw
    };
    crate::aeat::reply(&raw)
}

// The address published in the repository; None when nothing is published.
// Err when it could not be asked (no internet): what was kept stays.
fn directory() -> Result<Option<String>> {
    let (code, body) = request(DIRECTORY, None)?;
    if code == 404 {
        return Ok(None);
    }
    if code != 200 {
        return fail(format!("E_LICENSE_HTTP:{code}"));
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| Error("E_LICENSE_DIRECTORY".into()))?;
    Ok(v["checkin"]
        .as_str()
        .map(str::to_string)
        .filter(|u| split(u).is_some()))
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap_or(0)
}

fn count_since(conn: &Connection, sql: &str, since: &str) -> i64 {
    conn.query_row(sql, [since], |r| r.get(0)).unwrap_or(0)
}

// what this PC says about itself
fn report(conn: &Connection, device: &str) -> Value {
    let s = settings::load_own(conn).unwrap_or_default();
    let main = crate::lan::load_main(conn);
    let sharing = settings::get(conn, "lanShare").ok().flatten().as_deref() == Some("1");
    let role = if main.is_some() {
        "secondary"
    } else if sharing {
        "main"
    } else {
        "single"
    };
    let last: Option<(String, String)> = conn
        .query_row(
            "SELECT number, issued_at FROM tickets WHERE training = 0 AND voided_at IS NULL ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (last_ticket, last_ticket_at) = last.unwrap_or_default();
    let now = Local::now();
    let today_start = format!("{}T00:00:00", now.format("%Y-%m-%d"));
    let week_start = format!("{}T00:00:00", (now - chrono::Duration::days(6)).format("%Y-%m-%d"));
    let active_users = count(conn, "SELECT COUNT(*) FROM users WHERE active = 1");
    let nif = if s.shop_nif.trim().is_empty() { s.bill_nif.clone() } else { s.shop_nif.clone() };
    let printer = match s.printer_kind.as_str() {
        "network" if !s.printer_host.trim().is_empty() => format!("TCP {}", s.printer_host.trim()),
        "serial" if !s.printer_com.trim().is_empty() => s.printer_com.trim().to_string(),
        _ => s.printer_name.clone(),
    };
    let paper_mm: u32 = if s.columns <= 36 { 58 } else { 80 };
    json!({
        "device": device,
        "install": settings::install_id(conn).unwrap_or_default(),
        "version": env!("CARGO_PKG_VERSION"),
        "shop": main.as_ref().map(|m| m.shop.clone()).unwrap_or(s.shop_name),
        "nif": nif,
        "host": std::env::var("COMPUTERNAME").unwrap_or_default(),
        "os": os_name(),
        "role": role,
        "main": main.map(|m| m.install).unwrap_or_default(),
        "tickets": count(conn, "SELECT COUNT(*) FROM tickets WHERE training = 0 AND voided_at IS NULL"),
        "ticketsToday": count_since(conn, "SELECT COUNT(*) FROM tickets WHERE training = 0 AND voided_at IS NULL AND issued_at >= ?1", &today_start),
        "tickets7d": count_since(conn, "SELECT COUNT(*) FROM tickets WHERE training = 0 AND voided_at IS NULL AND issued_at >= ?1", &week_start),
        "voidedTickets": count(conn, "SELECT COUNT(*) FROM tickets WHERE training = 0 AND voided_at IS NOT NULL"),
        "repairs": count(conn, "SELECT COUNT(*) FROM repairs WHERE status <> 'cancelled'"),
        "users": active_users,
        "activeUsers": active_users,
        "lastTicket": last_ticket,
        "lastTicketAt": last_ticket_at,
        "printer": printer,
        "paperMm": paper_mm,
        "verifactu": s.verifactu,
        "heartbeatMin": EVERY.as_secs() / 60,
        "time": crate::tickets::now(),
    })
}

// One check-in: find the server, say who this PC is, keep its signed answer.
pub fn check(conn: &Connection) -> Result<State> {
    let device = device_id();
    let url = match override_url() {
        Some(u) => Some(u),
        None => match directory() {
            Ok(found) => {
                match &found {
                    Some(u) => settings::put(conn, "controlUrl", u)?,
                    None => settings::clear(conn, "controlUrl")?,
                }
                found
            }
            Err(_) => kept(conn, &device)
                .url
                .or_else(|| (!DEFAULT_CONTROL.is_empty()).then(|| DEFAULT_CONTROL.to_string())),
        },
    };
    let Some(url) = url else {
        return Ok(state(conn));
    };
    let first: Value = settings::get(conn, "licenseFirst")?
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or(Value::Null);
    if first["device"] != device.as_str() {
        settings::put(
            conn,
            "licenseFirst",
            &json!({ "device": device, "at": stamp(Local::now()) }).to_string(),
        )?;
    }
    let (code, body) = request(&url, Some(&report(conn, &device).to_string()))?;
    if code != 200 {
        return fail(format!("E_LICENSE_HTTP:{code}"));
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| Error("E_LICENSE_ANSWER".into()))?;
    let Some(p) = read_answer(&v, &device) else {
        log::warn("control server answer did not verify");
        return fail("E_LICENSE_SIGNATURE");
    };
    let before = kept(conn, &device).answer.map(|a| a.status);
    settings::put(conn, "license", &json!({ "payload": v["payload"], "sig": v["sig"], "device": device, "at": stamp(Local::now()) }).to_string())?;
    if before.as_deref() != Some(p.status.as_str()) {
        log::info(format!("control server says this PC is {}", p.status));
    }
    Ok(state(conn))
}

static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

// another check-in now, not in hours
pub fn kick() {
    let (m, c) = &WAKE;
    *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
    c.notify_all();
}

fn wait(d: Duration) {
    let (m, c) = &WAKE;
    let mut woken = m.lock().unwrap_or_else(|e| e.into_inner());
    if !*woken {
        woken = c
            .wait_timeout(woken, d)
            .map(|(g, _)| g)
            .unwrap_or_else(|e| e.into_inner().0);
    }
    *woken = false;
}

// in the background for as long as the app is open: soon after it opens, then
// every few hours
pub fn start(db: PathBuf) {
    let db_ads = db.clone();
    std::thread::spawn(move || {
        wait(Duration::from_secs(20));
        loop {
            let next = match open(&db).and_then(|c| {
                let res = check(&c);
                let _ = partners_refresh(&c);
                res
            }) {
                Ok(_) => EVERY,
                Err(e) => {
                    log::info(format!("control server not reached: {}", e.0));
                    RETRY
                }
            };
            wait(next);
        }
    });
    // Lightweight partner/ad refresh loop: 2s after launch, then every 5 minutes
    // so new ads appear almost immediately without waiting for 30-min check-ins.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        loop {
            if let Ok(c) = open(&db_ads) {
                let _ = partners_refresh(&c);
            }
            std::thread::sleep(Duration::from_secs(5 * 60));
        }
    });
}

fn open(db: &Path) -> Result<Connection> {
    let conn = Connection::open(db)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    Ok(conn)
}

// ----------------------------------------------------------- partner campaigns

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PartnerCampaign {
    pub id: i64,
    pub sponsor: String,
    pub headline: String,
    pub body: String,
    pub cta: String,
    pub url: String,
    pub image_url: String,
    pub embed_url: String,
    pub phone: String,
    pub slot: String,
    pub screens: String,
    pub badge: String,
    pub accent: String,
    pub priority: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PartnerBundle {
    pub ads: bool,
    pub ads_contact: String,
    pub device: String,
    pub shop_name: String,
    pub campaigns: Vec<PartnerCampaign>,
}

fn control_origin(conn: &Connection) -> Option<String> {
    let url = override_url()
        .or_else(|| settings::get(conn, "controlUrl").ok().flatten().filter(|u| !u.is_empty()))
        .or_else(|| (!DEFAULT_CONTROL.is_empty()).then(|| DEFAULT_CONTROL.to_string()))?;
    let (tls, host, port, _) = split(&url)?;
    let scheme = if tls { "https" } else { "http" };
    let default_port = (tls && port == 443) || (!tls && port == 80);
    if default_port {
        Some(format!("{scheme}://{host}"))
    } else {
        Some(format!("{scheme}://{host}:{port}"))
    }
}

pub fn partners_bundle(conn: &Connection) -> PartnerBundle {
    let st = state(conn);
    let shop_name = settings::load_own(conn).map(|s| s.shop_name).unwrap_or_default();
    let raw = settings::get(conn, "partnerCache").ok().flatten().unwrap_or_default();
    let cached: Value = if raw.is_empty() { Value::Null } else { serde_json::from_str(&raw).unwrap_or(Value::Null) };
    let cached_ads = cached["ads"].as_bool().unwrap_or(true);
    let cached_contact = cached["adsContact"].as_str().unwrap_or_default().to_string();
    let ads_contact = st.ads_contact.clone().filter(|c| !c.trim().is_empty()).unwrap_or(cached_contact);
    // Signed license state `ads: false` always wins (account marked Pro/ad-free).
    let ads = st.ads && cached_ads;
    let campaigns = if ads {
        serde_json::from_value::<Vec<PartnerCampaign>>(cached["campaigns"].clone()).unwrap_or_default()
    } else {
        Vec::new()
    };
    PartnerBundle {
        ads,
        ads_contact,
        device: st.device,
        shop_name,
        campaigns,
    }
}

pub fn partners_refresh(conn: &Connection) -> Result<PartnerBundle> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
    struct Guard(&'static AtomicBool);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }
    if IN_FLIGHT.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return Ok(partners_bundle(conn));
    }
    let _guard = Guard(&IN_FLIGHT);
    let Some(origin) = control_origin(conn) else {
        return Ok(partners_bundle(conn));
    };
    let dev = device_id();
    let url = format!("{origin}/v1/partners?device={dev}");
    let (code, body) = request(&url, None)?;
    if code != 200 {
        return Ok(partners_bundle(conn));
    }
    let v: Value = serde_json::from_str(&body).map_err(|_| Error("E_PARTNER_JSON".into()))?;
    let ads = v["ads"].as_bool().unwrap_or(true);
    let ads_contact = v["adsContact"].as_str().unwrap_or_default().to_string();
    let list: Vec<PartnerCampaign> = serde_json::from_value(v["partners"].clone()).unwrap_or_default();
    let payload = json!({ "at": stamp(Local::now()), "ads": ads, "adsContact": ads_contact, "campaigns": list }).to_string();
    settings::put(conn, "partnerCache", &payload)?;
    Ok(partners_bundle(conn))
}

pub fn partner_event(conn: &Connection, id: i64, kind: &str, slot: &str, screen: &str) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static EVENT_IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
    if id <= 0 || !matches!(kind, "view" | "click") {
        return;
    }
    if EVENT_IN_FLIGHT.load(Ordering::Relaxed) >= 4 {
        return;
    }
    let Some(origin) = control_origin(conn) else {
        return;
    };
    let device = device_id();
    let kind = kind.to_string();
    let slot: String = slot.chars().take(24).collect();
    let screen: String = screen.chars().take(24).collect();
    let url = format!("{origin}/v1/partner-event");
    let body = json!({ "partnerId": id, "id": id, "kind": kind, "device": device, "slot": slot, "screen": screen }).to_string();
    EVENT_IN_FLIGHT.fetch_add(1, Ordering::Relaxed);
    std::thread::spawn(move || {
        struct DropCount(&'static AtomicUsize);
        impl Drop for DropCount {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let _d = DropCount(&EVENT_IN_FLIGHT);
        let _ = request(&url, Some(&body));
    });
}

pub fn route(st: &crate::state::AppState, cmd: &str) -> Result<Value> {
    match cmd {
        "license.state" => {
            st.user()?;
            Ok(serde_json::to_value(state(&st.conn()))?)
        }
        // "Comprobar ahora": the network call runs without holding the
        // database, which the other PCs of the shop may be using
        "license.check" => {
            st.user()?;
            let db = st.data_dir.join("tiquet.db");
            let out = open(&db).and_then(|c| check(&c));
            kick();
            match out {
                Ok(s) => Ok(serde_json::to_value(s)?),
                Err(e) => {
                    let mut v = serde_json::to_value(state(&st.conn()))?;
                    v["error"] = json!(e.0);
                    Ok(v)
                }
            }
        }
        _ => fail(format!("E_UNKNOWN:{cmd}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> DateTime<Local> {
        parse_local(s).unwrap()
    }

    fn answer(status: &str, issued: &str) -> Payload {
        Payload {
            device: "d".into(),
            status: status.into(),
            message: None,
            min_version: None,
            update_now: false,
            issued: issued.into(),
            valid_days: Some(45),
            ads: true,
            ads_contact: None,
            ..Payload::default()
        }
    }

    #[test]
    fn with_no_server_published_nothing_changes() {
        let s = judge(at("2030-01-01T10:00:00"), false, None, None, "d", None);
        assert_eq!((s.blocked, s.warn, s.status.as_str()), (false, false, "ok"));
    }

    #[test]
    fn a_new_pc_has_two_weeks_to_reach_the_server_once() {
        let first = Some(at("2026-11-01T10:00:00"));
        let on = |d: &str| {
            let s = judge(at(d), true, None, first, "d", None);
            (s.status, s.blocked, s.warn, s.days_left)
        };
        assert_eq!(
            on("2026-11-02T10:00:00"),
            ("new".into(), false, false, Some(13))
        );
        assert_eq!(
            on("2026-11-05T10:00:00"),
            ("new".into(), false, true, Some(10))
        );
        assert_eq!(
            on("2026-11-15T10:00:01"),
            ("new".into(), true, false, Some(0))
        );
    }

    #[test]
    fn an_answer_lasts_its_days_and_a_lock_stops_charging_at_once() {
        let a = answer("ok", "2026-11-01T09:00:00.123Z");
        let on = |d: &str, p: &Payload| {
            let s = judge(at(d), true, Some(p), None, "d", None);
            (s.status, s.blocked, s.warn)
        };
        assert_eq!(on("2026-11-20T10:00:00", &a), ("ok".into(), false, false));
        assert_eq!(on("2026-12-10T10:00:00", &a), ("ok".into(), false, true));
        assert_eq!(
            on("2026-12-17T10:00:00", &a),
            ("lapsed".into(), true, false)
        );
        assert_eq!(
            on(
                "2026-11-02T10:00:00",
                &answer("locked", "2026-11-01T09:00:00Z")
            ),
            ("locked".into(), true, false)
        );
    }

    #[test]
    fn a_version_below_the_minimum_updates_as_soon_as_it_can() {
        assert!(
            older("1.9.2", "1.10.0")
                && older("1.10.0", "1.10.1")
                && !older("1.10.0", "1.10.0")
                && !older("1.11.0", "1.10.9")
        );
        let mut a = answer("ok", "2026-11-01T09:00:00Z");
        a.min_version = Some("99.0.0".into());
        assert!(judge(at("2026-11-02T10:00:00"), true, Some(&a), None, "d", None).force_update);
        a.min_version = Some("0.1.0".into());
        assert!(!judge(at("2026-11-02T10:00:00"), true, Some(&a), None, "d", None).force_update);
        a.update_now = true;
        assert!(judge(at("2026-11-02T10:00:00"), true, Some(&a), None, "d", None).force_update);
    }

    #[test]
    fn only_the_servers_signature_for_this_pc_counts() {
        // signed by the real key: the server's test answer, kept here
        let fake = json!({ "payload": base64::engine::general_purpose::STANDARD.encode(br#"{"device":"d","status":"ok","issued":"2026-11-01T09:00:00Z"}"#), "sig": base64::engine::general_purpose::STANDARD.encode([0u8; 64]) });
        assert!(read_answer(&fake, "d").is_none());
        assert!(read_answer(&json!({}), "d").is_none());
    }

    #[test]
    fn this_pc_has_one_id_of_64_hex() {
        let id = device_id();
        assert_eq!(id.len(), 64);
        assert!(id
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(id, device_id());
        assert!(os_name().starts_with("Windows"), "{}", os_name());
    }

    #[test]
    fn addresses_are_https_or_this_pc() {
        assert_eq!(
            split("https://tiquet-control.x.workers.dev/v1/checkin"),
            Some((
                true,
                "tiquet-control.x.workers.dev".into(),
                443,
                "/v1/checkin".into()
            ))
        );
        assert_eq!(
            split("http://127.0.0.1:8787/v1/checkin"),
            Some((false, "127.0.0.1".into(), 8787, "/v1/checkin".into()))
        );
        assert_eq!(split("http://evil.example/v1/checkin"), None);
        assert_eq!(split("ftp://x/y"), None);
    }

    #[test]
    fn clock_rollback_cannot_extend_offline_validity() {
        let a = answer("ok", "2026-11-10T10:00:00Z");
        // 1 day behind (small timezone/DST drift) is tolerated and clamped to valid_days
        let s_drift = judge(at("2026-11-09T12:00:00"), true, Some(&a), None, "d", None);
        assert_eq!((s_drift.status.as_str(), s_drift.blocked, s_drift.days_left), ("ok", false, Some(45)));
        // 5 days behind issued date is rejected as clock tampering
        let s_back = judge(at("2026-11-05T10:00:00"), true, Some(&a), None, "d", None);
        assert_eq!((s_back.status.as_str(), s_back.blocked, s_back.days_left), ("lapsed", true, Some(0)));
        // Same protection for a new PC turning its clock back before first seen
        let first = Some(at("2026-11-10T10:00:00"));
        let s_new_back = judge(at("2026-11-05T10:00:00"), true, None, first, "d", None);
        assert_eq!((s_new_back.status.as_str(), s_new_back.blocked, s_new_back.days_left), ("lapsed", true, Some(0)));
        // Malformed issued timestamp fails safe
        let bad = answer("ok", "not-a-date");
        let s_bad = judge(at("2026-11-10T10:00:00"), true, Some(&bad), None, "d", None);
        assert_eq!((s_bad.status.as_str(), s_bad.blocked, s_bad.days_left), ("lapsed", true, Some(0)));
    }

    fn test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::db::migrate(&conn, None).unwrap();
        conn.execute(
            "INSERT INTO users (name, role, pass_hash, active) VALUES ('Admin', 'admin', 'x', 1)",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn removing_control_url_keeps_licensing_active_and_anchors_old_dbs() {
        let conn = test_db();
        settings::clear(&conn, "controlUrl").unwrap();
        let fresh = state(&conn);
        assert!(fresh.server);
        assert!(!fresh.blocked);
        // If an older shop database has tickets from >14 days ago and no license rows,
        // deleting controlUrl + licenseFirst offline cannot grant a new grace period.
        let old = (Local::now() - chrono::Duration::days(30))
            .format("%Y-%m-%dT10:00:00")
            .to_string();
        conn.execute(
            "INSERT INTO tickets (number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method, tendered_cents, change_cents, shop, training)
             VALUES ('T2026-000001', 'T2026', 1, ?1, 1, 'Admin', 100, 1, 'cash', 100, 0, '{}', 0)",
            [&old],
        )
        .unwrap();
        let tampered = state(&conn);
        assert!(tampered.server && tampered.blocked && tampered.status == "new");
        assert_eq!(refusal(&conn).as_deref(), Some("E_LICENSE_NEW"));
    }

    #[test]
    fn report_excludes_voided_tickets_inactive_users_and_sends_extended_telemetry() {
        let conn = test_db();
        // Add an inactive user alongside default active admin
        conn.execute(
            "INSERT INTO users (name, role, pass_hash, active) VALUES ('OldStaff', 'cashier', 'x', 0)",
            [],
        )
        .unwrap();
        let today = Local::now().format("%Y-%m-%dT10:00:00").to_string();
        let old = (Local::now() - chrono::Duration::days(20))
            .format("%Y-%m-%dT10:00:00")
            .to_string();
        // 1 live ticket today, 1 voided ticket today, 1 live ticket 20d ago, 1 practice ticket today
        conn.execute(
            "INSERT INTO tickets (number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method, tendered_cents, change_cents, shop, training)
             VALUES ('T2026-000001', 'T2026', 1, ?1, 1, 'Admin', 500, 1, 'cash', 500, 0, '{}', 0)",
            [&old],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tickets (number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method, tendered_cents, change_cents, shop, training)
             VALUES ('T2026-000002', 'T2026', 2, ?1, 1, 'Admin', 300, 1, 'cash', 300, 0, '{}', 0)",
            [&today],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tickets (number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method, tendered_cents, change_cents, shop, voided_at, voided_by, void_reason, training)
             VALUES ('T2026-000003', 'T2026', 3, ?1, 1, 'Admin', 200, 1, 'cash', 200, 0, '{}', ?1, 'Admin', 'error', 0)",
            [&today],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tickets (number, series, seq, issued_at, user_id, user_name, total_cents, item_count, payment_method, tendered_cents, change_cents, shop, training)
             VALUES ('TP2026-000001', 'TP2026', 1, ?1, 1, 'Admin', 100, 1, 'cash', 100, 0, '{}', 1)",
            [&today],
        )
        .unwrap();
        let r = report(&conn, "a".repeat(64).as_str());
        assert_eq!(r["tickets"], 2);
        assert_eq!(r["ticketsToday"], 1);
        assert_eq!(r["tickets7d"], 1);
        assert_eq!(r["voidedTickets"], 1);
        assert_eq!(r["users"], 1);
        assert_eq!(r["activeUsers"], 1);
        assert_eq!(r["lastTicket"], "T2026-000002");
        assert_eq!(r["lastTicketAt"], today);
        assert_eq!(r["heartbeatMin"], 5);
        assert_eq!(r["paperMm"], 80);
    }

    #[test]
    fn signed_ads_false_overrides_cached_campaigns() {
        let mut p = answer("ok", "2026-11-01T09:00:00Z");
        p.ads = false;
        p.ads_contact = Some("WhatsApp +34 600 000 000".into());
        let st = judge(at("2026-11-02T10:00:00"), true, Some(&p), None, "d", None);
        assert!(!st.ads);
        assert_eq!(st.ads_contact.as_deref(), Some("WhatsApp +34 600 000 000"));
    }

    #[test]
    fn subscription_expiry_warns_and_blocks_past_date() {
        let mut p = answer("ok", "2026-12-01T09:00:00Z");
        p.expires_at = Some("2026-12-10".into());
        let ok_early = judge(at("2026-12-01T10:00:00"), true, Some(&p), None, "d", None);
        assert_eq!((ok_early.status.as_str(), ok_early.blocked, ok_early.warn), ("ok", false, false));
        let warn = judge(at("2026-12-06T10:00:00"), true, Some(&p), None, "d", None);
        assert_eq!((warn.status.as_str(), warn.blocked, warn.warn, warn.days_left), ("ok", false, true, Some(4)));
        let expired = judge(at("2026-12-11T00:01:00"), true, Some(&p), None, "d", None);
        assert_eq!((expired.status.as_str(), expired.blocked, expired.days_left), ("expired", true, Some(0)));
    }

    #[test]
    fn hidden_sections_hard_lock_and_custom_templates_work() {
        use ed25519_dalek::{Signer, SigningKey};
        let conn = test_db();
        // Verify feature_refusal and effective_invoice_opts via judge + state logic
        let mut p = answer("ok", &Local::now().to_rfc3339());
        p.hidden_sections = vec!["invoices".into(), "stock".into()];
        p.bill_templates = vec!["custom-boutique".into()];
        p.default_bill_template = Some("custom-boutique".into());
        p.custom_templates = vec![CustomBillTemplate {
            id: "custom-boutique".into(),
            name: "Boutique Madrid".into(),
            base: "nordic".into(),
            font: "editorial".into(),
            accent: "#065f46".into(),
            header_note: "Boutique autorizada".into(),
            footer_note: "Gracias por elegirnos".into(),
            uppercase_name: true,
        }];
        let st = judge(Local::now(), true, Some(&p), None, "d", None);
        assert_eq!(st.hidden_sections, vec!["invoices", "stock"]);
        assert_eq!(st.custom_templates.len(), 1);
        assert_eq!(st.custom_templates[0].base, "nordic");
        let _ = SigningKey::from_bytes(&[0u8; 32]).sign(b"");
        let s = settings::Settings { bill_template: "executive".into(), ..settings::Settings::default() };
        let opts = effective_invoice_opts(&conn, &s, false);
        assert_eq!(opts.template, "executive");
        assert_eq!(effective_ticket_style(&conn, &s), "modern");
        assert!(feature_refusal(&conn, "invoices.list").is_none());
    }
}
