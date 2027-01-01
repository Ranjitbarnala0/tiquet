// Single entry point for the UI. The Tauri shell and the dev HTTP server
// both call `dispatch`, so they exercise exactly the same code.

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{fail, Error, Result};
use crate::escpos::{self, Opts};
use crate::layout::{self, TicketView};
use crate::printer::Job;
use crate::settings::{self, Logo, OneOff, Settings};
use crate::state::{self, AppState, SessionUser};
use crate::tickets::{self, PaymentIn, RefundIn, SaleLine, SaleOpts, ShopInfo, TicketRecord, VatView};
use crate::verifactu::{self, Env};
use crate::{aeat, auth, backup, book, cash, diag, lan, log, mail, money, os, printer, products, recovery, repairs, reports, share, users};

// who was signed in as Tiquet closed to update itself
const RESUME: &str = "resumeUser";
// how long that lasts: more than this and it was no update
const RESUME_SECS: i64 = 300;

// the screen shows the newest of a long period; the totals count them all
const DAY_ROWS: usize = 1500;

// key of the recovery code's own attempt counter (no user has id 0)
const RECOVERY: i64 = 0;

// asked by the screen on its own every few seconds, not by a person: they do
// not keep an idle till unlocked
const PASSIVE: &[&str] = &[
    "printers.status",
    "printers.auto",
    "bootstrap",
    "log.client",
    "sale.status",
    "recovery.status",
    "backup.status",
    "verifactu.status",
    "cash.state",
];

pub fn dispatch(st: &AppState, cmd: &str, args: Value) -> std::result::Result<Value, String> {
    // a bug in one handler must answer with an error, not take the till down
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| route(st, cmd, args)));
    if !PASSIVE.contains(&cmd) && st.current().is_some() {
        st.touch();
    }
    match out {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => {
            if serious(&e.0) {
                log::error(format!("{cmd}: {}", e.0));
            }
            Err(e.0)
        }
        Err(p) => {
            let what = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            log::error(format!("{cmd} panicked: {what}"));
            Err("E_INTERNAL:panic".into())
        }
    }
}

// refusals the UI expects (bad input, wrong password, no permission) are
// not faults worth a log line
fn serious(code: &str) -> bool {
    !code.starts_with("E_") || ["E_PRINT", "E_DB", "E_IO", "E_INTERNAL"].iter().any(|c| code.starts_with(c))
}

pub fn client_log(a: &Value) {
    let msg = a.get("message").and_then(Value::as_str).unwrap_or_default();
    log::error(format!("ui: {msg}"));
}

fn parse<T: DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| Error(format!("E_ARGS:{e}")))
}

fn to<T: Serialize>(v: T) -> Result<Value> {
    Ok(serde_json::to_value(v)?)
}

fn id(a: &Value) -> Result<i64> {
    a.get("id").and_then(Value::as_i64).ok_or_else(|| Error("E_ARGS:id".into()))
}

fn flag(a: &Value, key: &str, default: bool) -> bool {
    a.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn route(st: &AppState, cmd: &str, a: Value) -> Result<Value> {
    // another PC of the shop never touches this till's printer, folders,
    // network or backups, nor asks it to go and find another till
    if state::caller().is_some() && ((lan::local(cmd) && cmd != "log.client") || cmd == "backup.restore") {
        return fail("E_LAN_HERE");
    }
    // a copy the control server locked, or that has not reached it for too
    // long, shows and prints everything but takes no money
    if crate::license::CHARGES.contains(&cmd) {
        if let Some(e) = crate::license::refusal(&st.conn()) {
            return fail(e);
        }
    }
    // remote policy enforcement: hard-lock screen or hidden module restrictions
    if let Some(e) = crate::license::feature_refusal(&st.conn(), cmd) {
        return fail(e);
    }
    // a PC that works with the main till: everything but its own printer,
    // folders and screen is answered there
    if st.remote().is_some() && state::caller().is_none() {
        if !lan::local(cmd) {
            return lan::forward(st, cmd, a);
        }
        let mut v = here(st, cmd, a)?;
        // settings that changed here come back whole: the shop's with this PC's
        if v.get("settings").is_some_and(Value::is_object) {
            if let Ok(s) = lan::forward(st, "settings.get", json!({})) {
                v["settings"] = s;
            }
        }
        return Ok(v);
    }
    here(st, cmd, a)
}

// A file made for another PC of the shop goes back to it, to be kept in its
// own Documents\Tiquet; this till keeps no copy.
fn hand_back(path: &Path, mut out: Value) -> Result<Value> {
    if state::caller().is_none() {
        return Ok(out);
    }
    use base64::Engine;
    let sub = path
        .strip_prefix(backup::documents())
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| PathBuf::from(path.file_name().unwrap_or_default()));
    let data = fs::read(path)?;
    let _ = fs::remove_file(path);
    out["_file"] = json!({ "sub": sub.to_string_lossy(), "data": base64::engine::general_purpose::STANDARD.encode(data) });
    Ok(out)
}

fn here(st: &AppState, cmd: &str, a: Value) -> Result<Value> {
    match cmd {
        "bootstrap" => bootstrap(st),
        "setup" => setup(st, parse(a)?),
        "login" => login(st, parse(a)?),
        "recover" => recover(st, parse(a)?),
        "recovery.status" => {
            st.admin()?;
            recovery::status(&st.conn())
        }
        "recovery.new" => {
            let me = st.admin()?;
            let code = recovery::issue(&st.conn())?;
            log::info(format!("new recovery code made by {}", me.name));
            Ok(json!({ "code": code }))
        }
        "recovery.print" => {
            let me = st.admin()?;
            let code = a.get("code").and_then(Value::as_str).unwrap_or_default();
            let s = settings::load(&st.conn())?;
            let job = Job::doc(&layout::recovery_slip(&s, code, &me.name), None, &Opts::new(&s, false));
            let warning = printer::send_job(&st.sink, &s, "recuperacion", &job)?;
            Ok(json!({ "warning": warning }))
        }
        "logout" => {
            st.set_session(None);
            if state::caller().is_none() {
                settings::clear(&st.conn(), RESUME)?;
            }
            Ok(Value::Null)
        }
        // another PC of the shop could not print what was made for it: that
        // ticket's last print did not reach the paper, so the next is no copy
        "tickets.printFailed" => {
            st.user()?;
            let number = a.get("number").and_then(Value::as_str).unwrap_or_default();
            let detail = a.get("detail").and_then(Value::as_str).unwrap_or("E_PRINT");
            tickets::print_failed(&st.conn(), number, detail)?;
            Ok(Value::Null)
        }
        // Tiquet is closing to update itself and opens again by itself: whoever
        // is signed in carries on, with no password to type
        "session.keep" => {
            let me = st.user()?;
            settings::put(&st.conn(), RESUME, &json!({ "id": me.id, "at": tickets::now() }).to_string())?;
            Ok(Value::Null)
        }
        // the screen says someone is using it (typing, clicking, scrolling):
        // a till in use never locks itself
        "session.ping" => {
            st.user()?;
            Ok(Value::Null)
        }
        "log.client" => {
            client_log(&a);
            Ok(Value::Null)
        }

        "settings.get" => {
            st.user()?;
            to(settings::load(&st.conn())?)
        }
        "settings.save" => {
            let me = st.admin()?;
            log::info(format!("settings saved by {}", me.name));
            // another PC of the shop keeps its printer and paper to itself
            let remote = state::caller().is_some();
            // keys the caller leaves out keep their saved value
            let old = settings::load_own(&st.conn())?;
            let mut merged = serde_json::to_value(&old)?;
            if let (Some(cur), Some(new)) = (merged.as_object_mut(), a.as_object()) {
                for (k, v) in new {
                    if !(remote && settings::DEVICE_KEYS.contains(&k.as_str())) {
                        cur.insert(k.clone(), v.clone());
                    }
                }
            }
            let mut new: Settings = parse(merged)?;
            if !remote {
                // a width given without Automático is the shop's own choice
                if a.get("columns").is_some() && a.get("paperAuto").is_none() {
                    new.paper_auto = false;
                }
                // asked of the printer before the database is held
                if new.paper_auto {
                    new.columns = printer::auto_columns(&st.sink, &new).unwrap_or(new.columns);
                }
            }
            let conn = st.conn();
            let saved = settings::save(&conn, new)?;
            st.set_lock_after(saved.auto_lock_min);
            if remote {
                return to(settings::load(&conn)?);
            }
            settings::printer_choice(&conn, &old, &saved)?;
            to(saved)
        }
        "logo.get" => {
            st.user()?;
            to(settings::logo(&st.conn())?)
        }
        "logo.set" => {
            st.admin()?;
            let l: Logo = parse(a)?;
            settings::set_logo(&st.conn(), &l)?;
            Ok(Value::Null)
        }
        "logo.clear" => {
            st.admin()?;
            settings::clear_logo(&st.conn())?;
            Ok(Value::Null)
        }

        "products.list" => {
            st.user()?;
            to(products::list(&st.conn(), flag(&a, "all", false))?)
        }
        "products.save" => {
            st.admin()?;
            to(products::save(&st.conn(), parse(a)?)?)
        }
        "products.delete" => {
            let me = st.admin()?;
            let deleted = products::delete(&st.conn(), id(&a)?)?;
            log::info(format!("product {} {} by {}", id(&a)?, if deleted { "deleted" } else { "archived" }, me.name));
            Ok(json!({ "deleted": deleted }))
        }
        "products.import" => {
            st.admin()?;
            let rows: Vec<products::ImportRow> = parse(a.get("rows").cloned().unwrap_or_default())?;
            let mut conn = st.conn();
            let vat = settings::load(&conn)?.default_vat_bp;
            to(products::import(&mut conn, rows, vat)?)
        }
        "products.low_stock" => {
            st.user()?;
            to(products::low_stock(&st.conn())?)
        }
        "products.stock.adjust" => {
            let me = st.user()?;
            let pid = id(&a)?;
            let delta = a.get("delta").and_then(Value::as_i64);
            let set_qty = a.get("setQty").and_then(Value::as_i64);
            let note = a.get("note").or_else(|| a.get("reason")).and_then(Value::as_str).unwrap_or("ajuste");
            to(products::adjust_stock(&st.conn(), pid, delta, set_qty, &me.name, note)?)
        }
        "products.stock.moves" => {
            st.user()?;
            let pid = a.get("productId").or_else(|| a.get("id")).and_then(Value::as_i64);
            let limit = a.get("limit").and_then(Value::as_i64).unwrap_or(100);
            to(products::stock_moves(&st.conn(), pid, limit)?)
        }
        "products.stock.export" => {
            st.user()?;
            let path = products::export_stock_csv(&st.conn())?;
            hand_back(&path, json!({ "path": path.to_string_lossy() }))
        }

        "customers.list" => {
            st.user()?;
            let q = a.get("q").and_then(Value::as_str).unwrap_or_default();
            to(tickets::customers_list(&st.conn(), q)?)
        }
        "customers.save" => {
            st.user()?;
            let row: tickets::CustomerRow = parse(a)?;
            to(tickets::customer_save(&st.conn(), row)?)
        }
        "customers.delete" => {
            st.user()?;
            tickets::customer_delete(&st.conn(), id(&a)?)?;
            Ok(json!({ "ok": true }))
        }

        "partners.list" => {
            st.user()?;
            to(crate::license::partners_bundle(&st.conn()))
        }
        "partners.refresh" => {
            st.user()?;
            let db = st.data_dir.join("tiquet.db");
            let bundle = rusqlite::Connection::open(&db)
                .ok()
                .and_then(|conn| {
                    let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
                    crate::license::partners_refresh(&conn).ok()
                })
                .unwrap_or_else(|| crate::license::partners_bundle(&st.conn()));
            to(bundle)
        }
        "partners.event" => {
            st.user()?;
            let pid = id(&a)?;
            let kind = a.get("kind").and_then(Value::as_str).unwrap_or_default();
            let slot = a.get("slot").and_then(Value::as_str).unwrap_or_default();
            let screen = a.get("screen").and_then(Value::as_str).unwrap_or_default();
            crate::license::partner_event(&st.conn(), pid, kind, slot, screen);
            Ok(json!({ "ok": true }))
        }
        "partners.open" => {
            st.user()?;
            let url = a.get("url").and_then(Value::as_str).unwrap_or_default().trim();
            let valid = url.starts_with("https://") && url.len() <= 300 && !url.chars().any(char::is_whitespace);
            let opened = valid && st.desktop() && os::open(url);
            Ok(json!({ "opened": opened }))
        }

        "desk.summary" => {
            st.user()?;
            let conn = st.conn();
            let low_stock: i64 = conn.query_row(
                "SELECT COUNT(*) FROM products WHERE active = 1 AND stock_qty IS NOT NULL AND stock_qty <= min_stock",
                [],
                |r| r.get(0),
            ).unwrap_or(0);
            let ready_repairs: i64 = conn.query_row(
                "SELECT COUNT(*) FROM repairs WHERE status = 'ready'",
                [],
                |r| r.get(0),
            ).unwrap_or(0);
            Ok(json!({ "lowStock": low_stock, "readyRepairs": ready_repairs }))
        }

        "sale.preview" => {
            st.user()?;
            preview(st, parse(a)?)
        }
        "sale.finalize" => {
            st.user()?;
            finalize(st, parse(a)?)
        }
        // a cart restored after a crash may already have been charged
        "sale.status" => {
            st.user()?;
            let sale_id = a.get("saleId").and_then(Value::as_str).unwrap_or_default();
            let conn = st.conn();
            let t = tickets::by_sale_id(&conn, sale_id)?.map(|id| tickets::load(&conn, id)).transpose()?;
            Ok(json!({ "ticket": t.map(|t| json!({ "id": t.id, "number": t.number, "totalCents": t.total_cents, "voided": t.voided_at.is_some() })) }))
        }

        "tickets.list" => {
            st.user()?;
            to(tickets::list(&st.conn(), &parse(a)?)?)
        }
        "tickets.get" => ticket_get(st, id(&a)?),
        // any user may reprint; the core decides whether it says COPIA
        // "a4" or "ticket" chooses the paper; left out, a full invoice comes out
        // on A4 when this PC has a printer for it
        "tickets.print" => {
            st.user()?;
            let (rec, s, logo) = {
                let conn = st.conn();
                let rec = tickets::load(&conn, id(&a)?)?;
                let logo = tickets::logo_for(&conn, &rec)?;
                (rec, settings::load(&conn)?, logo)
            };
            let s = OneOff::over(one_off(&a), s);
            // the retry of a print that failed at the sale: the drawer opens
            // with it, as it would have (never for a copy)
            let at_sale = a.get("atSale").and_then(Value::as_bool).unwrap_or(false);
            let warning = match a.get("format").and_then(Value::as_str) {
                Some("a4") => print_as(st, &rec, &s, logo.as_ref(), at_sale, true)?,
                Some("ticket") => print_as(st, &rec, &s, logo.as_ref(), at_sale, false)?,
                _ => print_ticket(st, &rec, &s, logo.as_ref(), at_sale)?,
            };
            Ok(json!({ "warning": warning }))
        }
        // the full invoices, newest first, to find one by number, customer,
        // NIF or amount
        "invoices.list" => {
            st.user()?;
            let conn = st.conn();
            let q = tickets::InvoiceQuery { training: settings::load(&conn)?.training, ..parse(a)? };
            to(tickets::invoices(&conn, &q)?)
        }
        // customers of earlier invoices, to fill in the next one
        "invoices.customers" => {
            st.user()?;
            to(tickets::customers(&st.conn(), a.get("q").and_then(Value::as_str).unwrap_or_default())?)
        }
        // the A4 page of a bill being made, exactly as it will print
        "invoices.preview" => invoice_preview(st, parse(a)?),
        // the A4 page of one already made
        "invoices.sheets" => {
            st.user()?;
            let conn = st.conn();
            let rec = tickets::load(&conn, id(&a)?)?;
            let logo = tickets::logo_for(&conn, &rec)?;
            let s = settings::load(&conn)?;
            // as the customer got it; a reprint adds COPIA, which the screen says
            Ok(json!({ "sheets": crate::invoice::invoice(&rec, logo.as_ref(), &crate::license::effective_invoice_opts(&conn, &s, false)) }))
        }
        // the ticket for the customer's phone or inbox, as text and as PDF
        "tickets.text" => {
            st.user()?;
            let conn = st.conn();
            let rec = tickets::load(&conn, id(&a)?)?;
            Ok(json!({ "text": share::text(&rec, &settings::load(&conn)?) }))
        }
        "tickets.pdf" => {
            st.user()?;
            let path = {
                let conn = st.conn();
                let rec = tickets::load(&conn, id(&a)?)?;
                let logo = tickets::logo_for(&conn, &rec)?;
                share::save_pdf_with_conn(&conn, &rec, &settings::load(&conn)?, logo.as_ref())?
            };
            let copied = flag(&a, "copy", false) && st.desktop() && os::copy_file(&path);
            if flag(&a, "reveal", false) && st.desktop() {
                os::reveal(&path);
            }
            hand_back(&path, json!({ "path": path.to_string_lossy(), "copied": copied }))
        }
        "tickets.whatsapp" => {
            st.user()?;
            let phone = share::phone(a.get("phone").and_then(Value::as_str).unwrap_or_default()).ok_or_else(|| Error("E_INVALID:phone".into()))?;
            let (number, text) = {
                let conn = st.conn();
                let rec = tickets::load(&conn, id(&a)?)?;
                (rec.number.clone(), share::text(&rec, &settings::load(&conn)?))
            };
            let out = whatsapp_ticket(st, &phone, &text, flag(&a, "web", false));
            log::info(format!("ticket {number} sent by WhatsApp"));
            Ok(out)
        }
        // with no mail account set up, the mail app this PC has opens with
        // the PDF on the clipboard to paste in
        "tickets.email" => {
            let me = st.user()?;
            let to = a.get("to").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            if !mail::valid(&to) {
                return fail("E_INVALID:email");
            }
            let (account, rec, s, logo) = {
                let conn = st.conn();
                let rec = tickets::load(&conn, id(&a)?)?;
                let logo = tickets::logo_for(&conn, &rec)?;
                (mail::account(&conn), rec, settings::load(&conn)?, logo)
            };
            match account {
                Ok(acc) => {
                    let pdf = {
                        let conn = st.conn();
                        share::pdf_with_conn(&conn, &rec, &s, logo.as_ref())
                    };
                    acc.send(&rec.shop.name, &to, &share::subject(&rec), &share::email_body(&rec), Some((share::file_name_of(&rec), pdf)))?;
                    log::info(format!("ticket {} emailed by {}", rec.number, me.name));
                    Ok(json!({ "sent": true }))
                }
                Err(e) if e.0 == "E_MAIL_SETUP" => {
                    let path = {
                        let conn = st.conn();
                        share::save_pdf_with_conn(&conn, &rec, &s, logo.as_ref())?
                    };
                    let url = share::mailto_url(&to, &share::subject(&rec), &share::email_body(&rec));
                    let opened = st.desktop() && os::handles("mailto") && os::open(&url);
                    let copied = st.desktop() && os::copy_file(&path);
                    hand_back(&path, json!({ "sent": false, "opened": opened, "copied": copied, "url": url, "path": path.to_string_lossy() }))
                }
                Err(e) => Err(e),
            }
        }
        // Deleting a sale voids it: it stays on record with who and when, and
        // leaves every list and total. A cashier deletes what they sold today,
        // when Ajustes allows it; the owner any sale, or today's alone once
        // VERI*FACTU is on.
        "tickets.void" => {
            let me = st.user()?;
            let t = id(&a)?;
            let reason = match a.get("reason").and_then(Value::as_str).map(str::trim) {
                Some(r) if !r.is_empty() => r.to_string(),
                _ => format!("Borrado por {}", me.name),
            };
            {
                let mut conn = st.conn();
                let s = settings::load(&conn)?;
                may_fix(&conn, &me, &s, t)?;
                tickets::void_on(&mut conn, t, &me.name, &reason, me.role == "admin" && verifactu::Env::of(&s).is_none())?;
            }
            aeat::kick();
            log::info(format!("ticket {t} voided by {}: {reason}", me.name));
            ticket_get(st, t)
        }
        // charged the wrong way: put right on the ticket itself, which keeps
        // who changed it and when
        "tickets.payment" => {
            let me = st.user()?;
            let t = id(&a)?;
            let method = a.get("method").and_then(Value::as_str).unwrap_or_default();
            let machine = a.get("machine").and_then(Value::as_i64);
            {
                let mut conn = st.conn();
                let s = settings::load(&conn)?;
                may_fix(&conn, &me, &s, t)?;
                tickets::set_payment(&mut conn, &s, t, method, machine, &me.name)?;
            }
            log::info(format!("ticket {t} now paid by {method}, changed by {}", me.name));
            ticket_get(st, t)
        }
        "tickets.refund" => {
            let me = st.user()?;
            if me.role != "admin" && !settings::load(&st.conn())?.staff_refund {
                return fail("E_FORBIDDEN");
            }
            let r: RefundIn = parse(a.clone())?;
            if flag(&a, "preview", false) {
                return refund_preview(st, &me, &r);
            }
            let (rec, s, logo) = {
                let mut conn = st.conn();
                let s = settings::load(&conn)?;
                let rec = tickets::refund(&mut conn, &me, &s, &r)?;
                let logo = tickets::logo_for(&conn, &rec)?;
                (rec, s, logo)
            };
            st.note(&rec);
            aeat::kick();
            let of = rec.refund_of.as_ref().map(|t| t.number.as_str()).unwrap_or("?");
            log::info(format!(
                "refund {} of {of} {} {} by {}",
                rec.number,
                money::fmt(rec.total_cents),
                rec.payment.method,
                me.name
            ));
            Ok(issue(st, rec, &s, logo.as_ref(), flag(&a, "print", true)))
        }

        // cashiers take phones in, change their status, print and hand them
        // back; only an admin cancels one
        "repairs.list" => {
            st.user()?;
            to(repairs::list(&st.conn(), &parse(a)?)?)
        }
        "repairs.get" => repair_get(st, id(&a)?),
        "repairs.preview" => {
            let me = st.user()?;
            repair_preview(st, &me, parse(a)?)
        }
        "repairs.create" => {
            let me = st.user()?;
            if settings::load(&st.conn())?.training {
                return fail("E_TRAINING_REAL");
            }
            repair_create(st, &me, parse(a)?)
        }
        "repairs.update" => {
            let me = st.user()?;
            let r: repairs::RepairIn = parse(a.clone())?;
            let required = settings::load(&st.conn())?.repair_required;
            repairs::update(&mut st.conn(), id(&a)?, &me.name, &r, &required)?;
            repair_get(st, id(&a)?)
        }
        "repairs.status" => {
            let me = st.user()?;
            let status = a.get("status").and_then(Value::as_str).unwrap_or_default();
            let r = repairs::set_status(&mut st.conn(), id(&a)?, &me.name, status)?;
            log::info(format!("repair {} now {status}, by {}", r.number, me.name));
            repair_get(st, id(&a)?)
        }
        "repairs.print" => {
            st.user()?;
            let what = a.get("what").and_then(Value::as_str).unwrap_or("both");
            if !["resguardo", "slip", "both", "delivery"].contains(&what) {
                return fail("E_ARGS:what");
            }
            let (r, s, logo) = {
                let conn = st.conn();
                let r = repairs::load(&conn, id(&a)?)?;
                let logo = tickets::shop_logo(&conn, &r.shop)?;
                (r, settings::load(&conn)?, logo)
            };
            let warning = print_repair(st, &r, &s, logo.as_ref(), what)?;
            Ok(json!({ "warning": warning }))
        }
        "repairs.deliver" => {
            let me = st.user()?;
            let r = repairs::deliver(&mut st.conn(), id(&a)?, &me.name)?;
            log::info(format!("repair {} handed back by {} with nothing left to pay", r.number, me.name));
            repair_get(st, id(&a)?)
        }
        "repairs.cancel" => {
            let me = st.admin()?;
            let reason = a.get("reason").and_then(Value::as_str).unwrap_or_default();
            let r = repairs::cancel(&mut st.conn(), id(&a)?, &me.name, reason)?;
            log::info(format!("repair {} cancelled by {}: {reason}", r.number, me.name));
            repair_get(st, id(&a)?)
        }

        "share.whatsapp" => {
            st.user()?;
            let phone = share::phone(a.get("phone").and_then(Value::as_str).unwrap_or_default()).ok_or_else(|| Error("E_INVALID:phone".into()))?;
            let text = a.get("text").and_then(Value::as_str).unwrap_or_default();
            if text.trim().is_empty() || text.chars().count() > 4000 {
                return fail("E_ARGS:text");
            }
            Ok(whatsapp(st, &phone, text, flag(&a, "web", false)))
        }

        // the shop's own mail account, for tickets sent straight from here
        // whether tickets go straight from Tiquet or through the mail app
        "email.status" => {
            st.user()?;
            Ok(json!({ "ready": mail::load(&st.conn())?.0.ready() }))
        }
        "email.get" => {
            st.admin()?;
            let (config, has_password) = mail::load(&st.conn())?;
            Ok(json!({ "config": config, "hasPassword": has_password }))
        }
        "email.save" => {
            let me = st.admin()?;
            let cfg: mail::Config = parse(a.get("config").cloned().unwrap_or_default())?;
            let conn = st.conn();
            let config = mail::save(&conn, cfg, a.get("password").and_then(Value::as_str))?;
            log::info(format!("mail account saved by {}", me.name));
            Ok(json!({ "config": config, "hasPassword": mail::load(&conn)?.1 }))
        }
        "email.test" => {
            st.admin()?;
            let to = a.get("to").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            if !mail::valid(&to) {
                return fail("E_INVALID:email");
            }
            let (acc, shop) = {
                let conn = st.conn();
                (mail::account(&conn)?, settings::load(&conn)?.shop_name)
            };
            let body = "Este es un correo de prueba enviado desde Tiquet.\n\nSi lo recibes, los tickets ya se pueden enviar por email.";
            acc.send(&shop, &to, "Prueba de Tiquet", body, None)?;
            Ok(json!({ "sent": true }))
        }

        "reports.summary" => {
            st.admin()?;
            let r: reports::Range = parse(a)?;
            let conn = st.conn();
            let mut out = to(reports::summary(&conn, &r)?)?;
            out["day"] = to(book::summary(&book::rows(&conn, &r, false, false)?))?;
            Ok(out)
        }
        "reports.preview" => {
            let me = st.admin()?;
            let p: ReportPrintIn = parse(a)?;
            let r = reports::Range { from: p.from, to: p.to };
            let detail = p.detail.unwrap_or(true);
            let (s, sum, rows, day) = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                let sum = reports::summary(&conn, &r)?;
                let rows = book::rows(&conn, &r, false, false)?;
                let day = book::summary(&rows);
                (s, sum, rows, day)
            };
            let s = OneOff::over(p.printer, s);
            let fmt = report_format(p.format.as_deref(), &s);
            let count = rows.iter().filter(|x| !x.gone).count();
            if fmt == "a4" {
                let sheets = crate::invoice::report_sheets(&sum, &day, &rows, &r.from, &r.to, &s, &me.name, detail);
                Ok(json!({ "format": "a4", "sheets": sheets, "count": count, "totalCents": day.net_cents }))
            } else {
                let lines = layout::summary_detailed(&sum, &day, &rows, &r.from, &r.to, &s, &me.name, detail);
                Ok(json!({ "format": "ticket", "lines": lines, "count": count, "totalCents": day.net_cents }))
            }
        }
        "reports.print" => {
            let me = st.admin()?;
            let p: ReportPrintIn = parse(a)?;
            let r = reports::Range { from: p.from, to: p.to };
            let explicit_fmt = p.format.clone();
            let detail = p.detail.unwrap_or(explicit_fmt.is_some());
            let (s, sum, rows, day) = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                let sum = reports::summary(&conn, &r)?;
                let rows = book::rows(&conn, &r, false, false)?;
                let day = book::summary(&rows);
                (s, sum, rows, day)
            };
            let s = OneOff::over(p.printer, s);
            let fmt = if explicit_fmt.is_some() || s.one_off.is_some() {
                report_format(explicit_fmt.as_deref(), &s)
            } else if has_receipt_printer(&s) {
                "ticket"
            } else if !s.invoice_printer.trim().is_empty() {
                "a4"
            } else {
                "ticket"
            };
            let warning = if fmt == "a4" {
                let sheets = crate::invoice::report_sheets(&sum, &day, &rows, &r.from, &r.to, &s, &me.name, detail);
                printer::send_sheets(&st.sink, &s, "hoja-ventas", &sheets)?
            } else {
                let lines = layout::summary_detailed(&sum, &day, &rows, &r.from, &r.to, &s, &me.name, detail);
                let job = Job::doc(&lines, None, &Opts::new(&s, false));
                printer::send_job(&st.sink, &s, "resumen", &job)?
            };
            Ok(json!({ "warning": warning, "format": fmt }))
        }
        "reports.pdf" => {
            let me = st.admin()?;
            let p: ReportPrintIn = parse(a)?;
            let r = reports::Range { from: p.from, to: p.to };
            let detail = p.detail.unwrap_or(true);
            let (s, sum, rows, day) = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                let sum = reports::summary(&conn, &r)?;
                let rows = book::rows(&conn, &r, false, false)?;
                let day = book::summary(&rows);
                (s, sum, rows, day)
            };
            let fmt = report_format(p.format.as_deref(), &s);
            let title = if r.from == r.to {
                format!("Hoja de ventas {}", r.from)
            } else {
                format!("Hoja de ventas {} - {}", r.from, r.to)
            };
            let bytes = if fmt == "a4" {
                let sheets = crate::invoice::report_sheets(&sum, &day, &rows, &r.from, &r.to, &s, &me.name, detail);
                crate::invoice::to_pdf(&sheets, &title)
            } else {
                let lines = layout::summary_detailed(&sum, &day, &rows, &r.from, &r.to, &s, &me.name, detail);
                crate::pdf::render(&[printer::Page { lines, logo: None, cols: s.columns as usize, modern: s.ticket_style == "modern" }], &title)
            };
            let dir = backup::documents().join("Exportaciones");
            fs::create_dir_all(&dir)?;
            let name = if r.from == r.to {
                format!("hoja_ventas_{}.pdf", r.from)
            } else {
                format!("hoja_ventas_{}_{}.pdf", r.from, r.to)
            };
            let path = share::write_free(&dir.join(name), &bytes)?;
            hand_back(&path, json!({ "path": path.to_string_lossy(), "format": fmt }))
        }
        "reports.export" => {
            st.admin()?;
            let vat_book = a.get("kind").and_then(Value::as_str) == Some("vat");
            let r: reports::Range = parse(a)?;
            let path = if vat_book { reports::export_vat_book(&st.conn(), &r)? } else { reports::export_csv(&st.conn(), &r)? };
            hand_back(&path, json!({ "path": path.to_string_lossy() }))
        }

        "users.list" => {
            st.admin()?;
            to(users::list(&st.conn(), false)?)
        }
        "users.save" => {
            let me = st.admin()?;
            let u: users::UserIn = parse(a)?;
            // the admin on duty cannot lock themselves out; another admin can
            if u.id == Some(me.id) && (!u.active || u.role != "admin") {
                return fail("E_SELF");
            }
            let row = users::save(&st.conn(), u)?;
            log::info(format!("user {} saved by {} (role {}, active {})", row.name, me.name, row.role, row.active));
            if row.id == me.id {
                st.set_session(Some(SessionUser { id: row.id, name: row.name.clone(), role: row.role.clone() }));
            }
            to(row)
        }

        // recharges and expenses, one line each. Either way money moves, so the
        // drawer opens like it does for a sale.
        "book.add" => {
            let me = st.user()?;
            let (entry, duplicate, s) = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                let (entry, duplicate) = book::add(&conn, &me, &s, parse(a)?)?;
                (entry, duplicate, s)
            };
            let mut print_error = None;
            if !duplicate {
                log::info(format!("book: {} {} {} by {}", entry.kind, entry.concept, money::fmt(entry.cents), me.name));
                let opens = drawer_opens(&s, &entry.method);
                if s.recharge_print && entry.cost_cents.is_some() {
                    // the entry is saved: a printer that fails only reports it
                    let job = Job::doc(&layout::recharge_slip(&entry, &s), None, &Opts::new(&s, opens));
                    print_error = printer::send_job(&st.sink, &s, "recarga", &job).err().map(|e| e.0).filter(|e| e != "E_NO_PRINTER");
                } else if opens {
                    printer::send_detached(&st.sink, &s, "cajon", &escpos::kick(&s));
                }
            }
            Ok(json!({ "entry": entry, "duplicate": duplicate, "printError": print_error }))
        }
        "book.edit" => {
            let me = st.user()?;
            let conn = st.conn();
            let s = settings::load(&conn)?;
            let e = book::edit(&conn, &me, &s, id(&a)?, parse(a)?)?;
            log::info(format!("book: {} {} corrected by {}", e.concept, money::fmt(e.cents), me.name));
            to(e)
        }
        // a receipt for a recharge, when the customer asks for one
        "book.print" => {
            st.user()?;
            let (lines, s) = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                (layout::recharge_slip(&book::get(&conn, id(&a)?)?, &s), s)
            };
            let warning = printer::send_job(&st.sink, &s, "recarga", &Job::doc(&lines, None, &Opts::new(&s, false)))?;
            Ok(json!({ "warning": warning }))
        }
        // the day: sales, recharges and expenses with their totals. A cashier
        // sees today, the owner any period and what was deleted.
        "day.list" => {
            let me = st.user()?;
            let admin = me.role == "admin";
            let mut range: reports::Range = parse(a.clone())?;
            if !admin {
                let today = tickets::now()[..10].to_string();
                range = reports::Range { from: today.clone(), to: today };
            }
            let conn = st.conn();
            let s = settings::load(&conn)?;
            let mut rows = book::rows(&conn, &range, s.training, admin && flag(&a, "deleted", false))?;
            let summary = book::summary(&rows);
            let hidden = !admin && !s.staff_totals;
            let capped = rows.len() > DAY_ROWS;
            rows.truncate(DAY_ROWS);
            Ok(json!({
                "rows": rows,
                "summary": if hidden { Value::Null } else { to(summary)? },
                "from": range.from,
                "to": range.to,
                "capped": capped,
                "staffDelete": s.book_staff_delete,
                "anyDay": admin && verifactu::Env::of(&s).is_none(),
            }))
        }
        // the figures under the main page, after every sale
        "day.totals" => {
            let me = st.user()?;
            let conn = st.conn();
            let s = settings::load(&conn)?;
            if me.role != "admin" && !s.staff_totals {
                return Ok(Value::Null);
            }
            let today = tickets::now()[..10].to_string();
            let range = reports::Range { from: today.clone(), to: today };
            to(book::summary(&book::rows(&conn, &range, s.training, false)?))
        }
        // A whole day, or only its sales, recharges or expenses, out of every
        // list and total, for the owner. Nothing is erased: each ticket is
        // voided and each entry marked, with who and why.
        "day.delete" => {
            let me = st.admin()?;
            let date = a.get("date").and_then(Value::as_str).unwrap_or_default().to_string();
            reports::Range { from: date.clone(), to: date.clone() }.bounds()?;
            let what = a.get("what").and_then(Value::as_str).unwrap_or("all").to_string();
            if !["all", "sales", "recharges", "expenses"].contains(&what.as_str()) {
                return fail("E_INVALID:kind");
            }
            let reason = match a.get("reason").and_then(Value::as_str).map(str::trim) {
                Some(r) if !r.is_empty() => r.to_string(),
                _ => format!("Día borrado por {}", me.name),
            };
            let gone = {
                let mut conn = st.conn();
                let s = settings::load(&conn)?;
                tickets::void_day(&mut conn, &me.name, &date, s.training, &reason, verifactu::Env::of(&s).is_none(), &what)?
            };
            aeat::kick();
            log::warn(format!("day {date} ({what}) deleted by {}: {} tickets, {} entries, {reason}", me.name, gone.tickets, gone.entries));
            to(gone)
        }
        "book.delete" => {
            let me = st.user()?;
            let conn = st.conn();
            let staff = settings::load(&conn)?.book_staff_delete;
            let reason = a.get("reason").and_then(Value::as_str).unwrap_or_default();
            let e = book::delete(&conn, &me, staff, id(&a)?, reason)?;
            log::info(format!("book: {} {} deleted by {}", e.concept, money::fmt(e.cents), me.name));
            to(e)
        }
        "book.restore" => {
            let me = st.user()?;
            let conn = st.conn();
            let staff = settings::load(&conn)?.book_staff_delete;
            to(book::restore(&conn, &me, staff, id(&a)?)?)
        }
        "book.quick" => {
            st.user()?;
            let conn = st.conn();
            let training = settings::load(&conn)?.training;
            to(book::quick(&conn, training)?)
        }
        "book.export" => {
            st.admin()?;
            let r: reports::Range = parse(a)?;
            let conn = st.conn();
            let path = book::export(&conn, &settings::load(&conn)?, &r)?;
            hand_back(&path, json!({ "path": path.to_string_lossy() }))
        }

        "cash.state" => {
            st.user()?;
            let conn = st.conn();
            let open = cash::open_session(&conn)?;
            to(cash::drawer(&conn, open)?)
        }
        "cash.open" => {
            let me = st.user()?;
            let float = a.get("floatCents").and_then(Value::as_i64).unwrap_or(0);
            let s = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                if s.training {
                    return fail("E_TRAINING_REAL");
                }
                cash::open(&conn, &me.name, float)?;
                s
            };
            log::info(format!("till opened by {} with {}", me.name, money::fmt(float)));
            printer::send_detached(&st.sink, &s, "cajon", &escpos::kick(&s));
            let conn = st.conn();
            let open = cash::open_session(&conn)?;
            to(cash::drawer(&conn, open)?)
        }
        "cash.move" => {
            let me = st.user()?;
            let cents = a.get("cents").and_then(Value::as_i64).unwrap_or(0);
            let reason = a.get("reason").and_then(Value::as_str).unwrap_or_default();
            let client_id = a.get("clientId").and_then(Value::as_str);
            let s = {
                let conn = st.conn();
                let s = settings::load(&conn)?;
                if s.training {
                    return fail("E_TRAINING_REAL");
                }
                cash::add_move_id(&conn, &me.name, cents, reason, client_id)?;
                s
            };
            log::info(format!("cash {} by {}: {reason}", money::fmt(cents), me.name));
            printer::send_detached(&st.sink, &s, "cajon", &escpos::kick(&s));
            let conn = st.conn();
            let open = cash::open_session(&conn)?;
            to(cash::drawer(&conn, open)?)
        }
        "cash.close" => {
            let me = st.user()?;
            if settings::load(&st.conn())?.training {
                return fail("E_TRAINING_REAL");
            }
            let counted = a.get("countedCents").and_then(Value::as_i64).unwrap_or(0);
            let note = a.get("note").and_then(Value::as_str).unwrap_or_default();
            let session = cash::close(&mut st.conn(), &me.name, counted, note)?;
            log::info(format!(
                "till closed by {}: counted {}, expected {}",
                me.name,
                money::fmt(counted),
                money::fmt(session.expected_cents.unwrap_or_default())
            ));
            let print_error = if flag(&a, "print", true) { print_close(st, session.id, &me.name).err().map(|e| e.0) } else { None };
            Ok(json!({ "session": session, "printError": print_error }))
        }
        "cash.print" => {
            let me = st.user()?;
            let warning = print_close(st, id(&a)?, &me.name)?;
            Ok(json!({ "warning": warning }))
        }
        "cash.history" => {
            st.admin()?;
            to(cash::history(&st.conn(), 60)?)
        }
        "training.wipe" => {
            let me = st.admin()?;
            let n = tickets::wipe_training(&mut st.conn())?;
            book::wipe_training(&st.conn())?;
            log::info(format!("{n} practice tickets wiped by {}", me.name));
            Ok(json!({ "deleted": n }))
        }

        "printers.list" => {
            st.admin()?;
            Ok(json!({ "printers": printer::list(), "ports": printer::ports() }))
        }
        // the printers of this PC to choose from when printing, for anyone,
        // with the ones set up in Ajustes
        "printers.choices" => {
            st.user()?;
            let s = settings::load(&st.conn())?;
            Ok(json!({ "printers": printer::list(), "receipt": printer::label(&s), "a4": s.invoice_printer }))
        }
        "printers.detect" => {
            st.admin()?;
            to(printer::detect(&printer::list()))
        }
        // The receipt printer and the A4 printer of this PC, each set up on
        // its own when it is clear which one it is.
        "printers.auto" => {
            let me = st.user()?;
            let mut out = receipt_auto(st, &me)?;
            if let Some(saved) = a4_auto(st, &me.name)? {
                out["a4"] = json!(saved.invoice_printer);
                out["settings"] = to(saved)?;
            }
            Ok(out)
        }
        // A printer picked for an A4 bill on a PC that had none becomes that
        // PC's A4 printer: nobody has to find Ajustes for it. One already
        // chosen is never replaced this way.
        "printers.a4" => {
            let me = st.user()?;
            let name = a.get("name").and_then(Value::as_str).unwrap_or_default().trim().to_string();
            let conn = st.conn();
            let s = settings::load_own(&conn)?;
            if name.is_empty() || !s.invoice_printer.trim().is_empty() {
                return Ok(json!({ "applied": false }));
            }
            let saved = settings::save(&conn, Settings { invoice_printer: name.clone(), ..s })?;
            settings::clear(&conn, "invoicePrinterOff")?;
            log::info(format!("A4 printer {name} kept for this PC, picked by {}", me.name));
            Ok(json!({ "applied": true, "settings": saved }))
        }
        "printers.status" => {
            st.user()?;
            let (s, last) = {
                let conn = st.conn();
                (settings::load(&conn)?, tickets::last_print(&conn)?)
            };
            let status = printer::status(&st.sink, &s);
            Ok(json!({ "name": printer::label(&s), "state": status.state, "jobs": status.jobs, "last": last }))
        }
        "printers.test" => {
            st.admin()?;
            printer_test(st, parse(a)?)
        }

        "backup.now" => {
            st.admin()?;
            let conn = st.conn();
            let s = settings::load(&conn)?;
            let path = backup::run(&conn, &backup::dir(&s))?;
            Ok(json!({ "path": path.to_string_lossy() }))
        }
        "backup.status" => {
            st.admin()?;
            let conn = st.conn();
            let s = settings::load(&conn)?;
            Ok(json!({
                "dir": backup::dir(&s).to_string_lossy(),
                "defaultDir": backup::default_dir().to_string_lossy(),
                "last": settings::get(&conn, "lastBackupAt")?,
                "lastPath": settings::get(&conn, "lastBackupPath")?,
                "error": settings::get(&conn, "lastBackupError")?,
                "auto": s.auto_backup,
                "dataDir": st.data_dir.to_string_lossy(),
                "logPath": log::path().map(|p| p.to_string_lossy().into_owned()),
            }))
        }
        "backup.list" => {
            st.admin()?;
            let s = settings::load(&st.conn())?;
            to(backup::list(&backup_dirs(st, &s)))
        }
        "backup.restore" => {
            let me = st.admin()?;
            let path = PathBuf::from(a.get("path").and_then(Value::as_str).unwrap_or_default());
            let safety = {
                let mut conn = st.conn();
                let dirs = backup_dirs(st, &settings::load(&conn)?);
                let file = backup::allowed(&path, &dirs)?;
                backup::restore(&mut conn, &file, &st.data_dir)?
            };
            let missing = st.sync_marks()?;
            log::warn(format!("backup {} restored by {}", path.display(), me.name));
            // users and passwords may differ in the copy: everyone signs in again
            st.set_session(None);
            let missing: Vec<Value> = missing
                .iter()
                .map(|(series, from, to)| json!({ "first": format!("{series}-{from:06}"), "last": format!("{series}-{to:06}") }))
                .collect();
            Ok(json!({ "safetyCopy": safety.to_string_lossy(), "missing": missing }))
        }
        // VERI*FACTU: how the records are doing, the certificates this
        // Windows user has, a correction for a record the AEAT refused, and
        // the producer's declaration, which anyone may read
        "verifactu.status" => {
            st.user()?;
            let conn = st.conn();
            let s = settings::load(&conn)?;
            let mut out = serde_json::to_value(verifactu::status(&conn, &s)?)?;
            out["clockDrift"] = json!(settings::get(&conn, "aeatClockDrift")?.and_then(|d| d.parse::<i64>().ok()));
            Ok(out)
        }
        "verifactu.certs" => {
            st.admin()?;
            to(aeat::certificates())
        }
        "verifactu.correct" => {
            let me = st.admin()?;
            let conn = st.conn();
            let s = settings::load(&conn)?;
            let new = verifactu::correct(&conn, id(&a)?, &s)?;
            drop(conn);
            aeat::kick();
            log::info(format!("billing record {} corrected by {}", id(&a)?, me.name));
            Ok(json!({ "id": new }))
        }
        "verifactu.reach" => {
            st.admin()?;
            let env = a.get("env").and_then(Value::as_str).and_then(Env::parse).unwrap_or(Env::Prod);
            Ok(json!({ "status": aeat::reach(env)? }))
        }
        "verifactu.declaration" => {
            st.user()?;
            Ok(json!({ "text": verifactu::declaration() }))
        }

        // a zip for whoever gives support; Explorer opens on it
        "diagnostics.save" => {
            let me = st.admin()?;
            let path = diag::save(st)?;
            log::info(format!("diagnostics saved to {} by {}", path.display(), me.name));
            if st.desktop() {
                os::reveal(&path);
            }
            Ok(json!({ "path": path.to_string_lossy() }))
        }
        "app.reveal" => {
            st.admin()?;
            let what = a.get("what").and_then(Value::as_str).unwrap_or_default();
            let s = settings::load(&st.conn())?;
            let dir = match what {
                "data" => st.data_dir.clone(),
                "backups" => backup::dir(&s),
                "exports" => backup::documents().join("Exportaciones"),
                _ => return fail("E_ARGS:what"),
            };
            fs::create_dir_all(&dir)?;
            // a bare file name inside that folder, never a path of its own
            let name = a.get("name").and_then(Value::as_str).filter(|n| Path::new(n).file_name().is_some_and(|f| f == *n));
            let path = name.map(|n| dir.join(n)).filter(|p| p.exists()).unwrap_or(dir);
            if st.desktop() {
                os::reveal(&path);
            }
            Ok(json!({ "path": path.to_string_lossy() }))
        }

        // several PCs in one shop
        c if c.starts_with("lan.") => lan::route(st, c, &a),
        // this copy and the control server
        c if c.starts_with("license.") => crate::license::route(st, c),

        _ => fail(format!("E_UNKNOWN:{cmd}")),
    }
}

// where backups may be listed and restored from: the configured folder, the
// default one, and the copies the app took itself before restores and upgrades
fn backup_dirs(st: &AppState, s: &Settings) -> Vec<PathBuf> {
    let mut dirs = vec![backup::dir(s), backup::default_dir(), st.data_dir.join("restauraciones"), st.data_dir.join("migraciones")];
    dirs.dedup();
    dirs
}

// WhatsApp opens on that chat with the message written, ready to send: the
// app when this PC has it, WhatsApp Web otherwise
fn whatsapp(st: &AppState, phone: &str, message: &str, web: bool) -> Value {
    let app = !web && os::handles("whatsapp");
    let url = share::whatsapp_url(phone, message, app);
    let opened = st.desktop() && os::open(&url);
    json!({ "url": url, "opened": opened, "app": app })
}

// a whole ticket: as much of it as a link can carry, its totals always
fn whatsapp_ticket(st: &AppState, phone: &str, text: &str, web: bool) -> Value {
    let app = !web && os::handles("whatsapp");
    let url = share::whatsapp_fit(phone, text, app);
    let opened = st.desktop() && os::open(&url);
    json!({ "url": url, "opened": opened, "app": app })
}

fn bootstrap(st: &AppState) -> Result<Value> {
    let conn = st.conn();
    let s = settings::load(&conn)?;
    // Ajustes can sign someone in as Tiquet opens: on its first screen only,
    // never again after they lock the till or sign out; another PC of the
    // shop signs in with its own password
    let first = state::caller().is_none() && st.first_open();
    if first && st.current().is_none() {
        let resumed = resume(&conn)?;
        let open_as = resumed.or((s.auto_login > 0).then_some(s.auto_login));
        if let Some((u, _, true)) = open_as.map(|id| users::credentials(&conn, id)).transpose()?.flatten() {
            log::info(format!("{} signed in as Tiquet opened", u.name));
            st.touch();
            st.set_session(Some(u));
            backup::auto(&conn);
        }
    }
    let list: Vec<Value> = users::list(&conn, true)?
        .into_iter()
        .map(|u| json!({ "id": u.id, "name": u.name, "role": u.role }))
        .collect();
    Ok(json!({
        "needsSetup": users::count(&conn)? == 0,
        "canRecover": recovery::exists(&conn)?,
        "installId": settings::install_id(&conn)?,
        "users": list,
        "lang": s.lang,
        "shopName": s.shop_name,
        "session": st.current(),
        "version": env!("CARGO_PKG_VERSION"),
        "autoUpdate": s.auto_update,
        "lan": if state::caller().is_none() { lan::role(st) } else { Value::Null },
    }))
}

// who to sign back in after an update, if Tiquet closed for one moments ago
fn resume(conn: &rusqlite::Connection) -> Result<Option<i64>> {
    let Some(stored) = settings::get(conn, RESUME)? else {
        return Ok(None);
    };
    settings::clear(conn, RESUME)?;
    let v: Value = serde_json::from_str(&stored).unwrap_or(Value::Null);
    let at = v["at"].as_str().and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok());
    let fresh = at.is_some_and(|at| (0..=RESUME_SECS).contains(&(chrono::Local::now().naive_local() - at).num_seconds()));
    Ok(v["id"].as_i64().filter(|_| fresh))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetupIn {
    shop_name: String,
    // the owner's or the company's name, when the shop trades under another
    #[serde(default)]
    legal_name: String,
    #[serde(default)]
    shop_address: String,
    #[serde(default)]
    shop_phone: String,
    #[serde(default)]
    shop_nif: String,
    admin_name: String,
    password: String,
    #[serde(default)]
    samples: bool,
    #[serde(default)]
    lang: String,
}

fn setup(st: &AppState, a: SetupIn) -> Result<Value> {
    let mut conn = st.conn();
    if users::count(&conn)? > 0 {
        return fail("E_SETUP_DONE");
    }
    if a.shop_name.trim().is_empty() {
        return fail("E_INVALID:shopName");
    }
    // optional: a shop that only wants simple tickets may leave it out
    if !a.shop_nif.trim().is_empty() && !crate::nif::spanish(&a.shop_nif) {
        return fail("E_INVALID:nif");
    }
    let s = Settings {
        shop_name: a.shop_name.trim().into(),
        legal_name: a.legal_name.trim().chars().take(80).collect(),
        shop_address: a.shop_address.trim().into(),
        shop_phone: a.shop_phone.trim().into(),
        shop_nif: crate::nif::normalize(&a.shop_nif),
        lang: a.lang,
        ..settings::load_own(&conn)?
    };
    let tx = conn.transaction()?;
    settings::save(&tx, s)?;
    let u = users::save(
        &tx,
        users::UserIn { id: None, name: a.admin_name, role: "admin".into(), password: a.password, active: true },
    )?;
    if a.samples {
        products::seed(&tx)?;
    }
    let code = recovery::issue(&tx)?;
    tx.commit()?;
    drop(conn);
    log::info(format!("first-run setup by {}", u.name));
    let me = SessionUser { id: u.id, name: u.name, role: u.role };
    st.set_session(Some(me.clone()));
    Ok(json!({ "user": me, "recoveryCode": code }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginIn {
    user_id: i64,
    password: String,
}

fn login(st: &AppState, a: LoginIn) -> Result<Value> {
    auth::check_lock(&st.conn(), a.user_id)?;
    let row = users::credentials(&st.conn(), a.user_id)?;
    let user = match row {
        Some((u, hash, true)) if auth::verify(&a.password, &hash) => u,
        _ => {
            let n = auth::missed(&st.conn(), a.user_id, 30)?;
            log::warn(format!("wrong password for user {} ({n} in a row)", a.user_id));
            return fail("E_AUTH");
        }
    };
    auth::cleared(&st.conn(), a.user_id)?;
    st.touch();
    log::info(format!("{} signed in", user.name));
    st.set_session(Some(user.clone()));
    backup::auto(&st.conn());
    Ok(json!({ "user": user }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecoverIn {
    code: String,
    user_id: i64,
    password: String,
}

// the code is spent on use: the answer carries the new one to write down
fn recover(st: &AppState, a: RecoverIn) -> Result<Value> {
    let mut conn = st.conn();
    auth::check_lock(&conn, RECOVERY)?;
    if !recovery::matches(&conn, &a.code)? {
        let n = auth::missed(&conn, RECOVERY, 300)?;
        log::warn(format!("wrong recovery code ({n} in a row)"));
        return fail("E_RECOVERY");
    }
    let user = match users::credentials(&conn, a.user_id)? {
        Some((u, _, true)) if u.role == "admin" => u,
        Some(_) => return fail("E_FORBIDDEN"),
        None => return fail("E_NOT_FOUND"),
    };
    let tx = conn.transaction()?;
    users::set_password(&tx, user.id, &a.password)?;
    let code = recovery::issue(&tx)?;
    auth::cleared(&tx, RECOVERY)?;
    auth::cleared(&tx, user.id)?;
    tx.commit()?;
    drop(conn);
    st.touch();
    log::warn(format!("password of {} reset with the recovery code", user.name));
    st.set_session(Some(user.clone()));
    Ok(json!({ "user": user, "recoveryCode": code }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewIn {
    #[serde(default)]
    lines: Vec<SaleLine>,
    #[serde(default)]
    payment: Option<PaymentIn>,
    #[serde(default)]
    settings: Option<Settings>,
    #[serde(default)]
    sample: bool,
    #[serde(default)]
    customer: Option<tickets::Customer>,
    // the sale this one corrects, whose day and time it keeps
    #[serde(default)]
    replaces: Option<i64>,
    // a bill: whether it shows its VAT, and its note
    #[serde(default)]
    show_vat: Option<bool>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    bill: bool,
    #[serde(default)]
    custom_number: Option<String>,
    #[serde(default)]
    custom_at: Option<String>,
    #[serde(default)]
    doc_title: Option<String>,
    #[serde(default)]
    tax_label: Option<String>,
    #[serde(default)]
    tax_note: Option<String>,
    #[serde(default)]
    vat_view: Option<VatView>,
    #[serde(default)]
    shop_name_only: Option<bool>,
}

fn preview(st: &AppState, a: PreviewIn) -> Result<Value> {
    let me = st.user()?;
    if a.settings.is_some() {
        st.admin()?;
    }
    let conn = st.conn();
    let s = match a.settings {
        Some(s) => s.clean(),
        None => settings::load(&conn)?,
    };
    let logo = settings::logo(&conn)?;
    let mut lines = if a.sample { tickets::sample_lines(s.default_vat_bp) } else { tickets::clamp(a.lines) };
    repairs::canon(&conn, &mut lines)?;
    let totals = tickets::compute(&lines);
    let payment_in = if a.sample { Some(PaymentIn { method: "cash".into(), tendered_cents: Some(5000), machine: None, splits: None }) } else { a.payment };
    let (payment, payment_error) = match payment_in.map(|p| tickets::resolve_payment(&p, totals.total_cents)) {
        Some(Ok(p)) => (Some(p), None),
        Some(Err(e)) => (None, Some(e.0)),
        None => (None, None),
    };
    let issued_at = a.custom_at.as_deref().map(str::trim).filter(|t| !t.is_empty() && verifactu::Env::of(&s).is_none()).map(str::to_string)
        .or_else(|| tickets::correction_time(&conn, &s, a.replaces).ok().flatten())
        .unwrap_or_else(tickets::now);
    let customer = a.customer.filter(|c| !c.is_empty());
    // as it will be kept: six lines at most
    let note = tickets::note_of(a.note.as_deref());
    let fiscal = customer.as_ref().is_some_and(tickets::Customer::is_fiscal);
    let tag = tickets::series_tag("sale", fiscal, s.training);
    let number = a.custom_number.as_deref().map(str::trim).filter(|n| !n.is_empty() && verifactu::Env::of(&s).is_none())
        .map(str::to_string)
        .unwrap_or_else(|| tickets::next_number(&conn, &s.ticket_prefix, &tag, &issued_at).map(|(_, _, n)| n).unwrap_or_default());
    let mut shop = ShopInfo::from_settings_for(&s, fiscal || a.bill);
    if let Some(v) = a.shop_name_only {
        shop.name_only = v;
    }
    let qr = verifactu::preview_qr(&s, &number, &issued_at, totals.total_cents);
    let vat_view = a.vat_view.or_else(|| a.show_vat.map(VatView::bill)).unwrap_or(if fiscal { VatView::Full } else { VatView::of(&s) });
    let doc_title = a.doc_title.unwrap_or_default();
    let tax_label = a.tax_label.unwrap_or_default();
    let tax_note = a.tax_note.unwrap_or_default();
    let v = TicketView {
        shop: &shop,
        kind: "sale",
        number: &number,
        issued_at: &issued_at,
        user_name: &me.name,
        lines: &lines,
        totals: &totals,
        payment: payment.as_ref(),
        refund_of: None,
        reason: None,
        vat: vat_view,
        note: note.as_deref(),
        copy: false,
        voided: false,
        customer: customer.as_ref(),
        training: s.training,
        qr: qr.as_deref(),
        doc_title: &doc_title,
        tax_label: &tax_label,
        tax_note: &tax_note,
    };
    Ok(json!({
        "lines": layout::ticket(&v, &s, logo.is_some() && !shop.name_only),
        "totals": totals,
        "number": number,
        "payment": payment,
        "paymentError": payment_error,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReportPrintIn {
    from: String,
    to: String,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    detail: Option<bool>,
    #[serde(default)]
    printer: Option<OneOff>,
}

fn has_receipt_printer(s: &Settings) -> bool {
    match s.printer_kind.as_str() {
        "network" => !s.printer_host.trim().is_empty(),
        "serial" => !s.printer_com.trim().is_empty(),
        _ => !s.printer_name.trim().is_empty(),
    }
}

fn report_format(req: Option<&str>, s: &Settings) -> &'static str {
    match req.map(|x| x.trim().to_lowercase()).as_deref() {
        Some("a4") => "a4",
        Some("ticket") => "ticket",
        _ => {
            if let Some(o) = &s.one_off {
                if o.kind == "document" {
                    return "a4";
                }
                return "ticket";
            }
            if !s.invoice_printer.trim().is_empty() {
                "a4"
            } else if has_receipt_printer(s) {
                "ticket"
            } else {
                "a4"
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftIn {
    #[serde(default)]
    lines: Vec<SaleLine>,
    #[serde(default)]
    customer: Option<tickets::Customer>,
    #[serde(default)]
    payment: Option<PaymentIn>,
    // Ajustes: the sample page, with the settings not saved yet
    #[serde(default)]
    sample: bool,
    #[serde(default)]
    settings: Option<Settings>,
    // the bill this one corrects, whose day and time it keeps
    #[serde(default)]
    replaces: Option<i64>,
    // whether it shows its VAT (left out: as Ajustes says), and its note
    #[serde(default)]
    show_vat: Option<bool>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    custom_number: Option<String>,
    #[serde(default)]
    custom_at: Option<String>,
    #[serde(default)]
    doc_title: Option<String>,
    #[serde(default)]
    tax_label: Option<String>,
    #[serde(default)]
    tax_note: Option<String>,
    #[serde(default)]
    vat_view: Option<VatView>,
    #[serde(default)]
    shop_name_only: Option<bool>,
}

// What a bill being made looks like on A4: the next number, today, the
// shop, the customer if there is one, and what is on it.
fn invoice_preview(st: &AppState, a: DraftIn) -> Result<Value> {
    let me = st.user()?;
    if a.settings.is_some() {
        st.admin()?;
    }
    let conn = st.conn();
    let s = match a.settings {
        Some(s) => s.clean(),
        None => settings::load(&conn)?,
    };
    let logo = settings::logo(&conn)?;
    let lines = if a.sample { crate::invoice::sample(&s).lines } else { tickets::clamp(a.lines) };
    let totals = tickets::compute(&lines);
    let customer = a.customer.filter(|c| !c.is_empty());
    let issued_at = a.custom_at.as_deref().map(str::trim).filter(|t| !t.is_empty() && verifactu::Env::of(&s).is_none()).map(str::to_string)
        .or_else(|| tickets::correction_time(&conn, &s, a.replaces).ok().flatten())
        .unwrap_or_else(tickets::now);
    let fiscal = customer.as_ref().is_some_and(tickets::Customer::is_fiscal);
    let tag = tickets::series_tag("sale", fiscal, s.training);
    let number = a.custom_number.as_deref().map(str::trim).filter(|n| !n.is_empty() && verifactu::Env::of(&s).is_none())
        .map(str::to_string)
        .unwrap_or_else(|| tickets::next_number(&conn, &s.ticket_prefix, &tag, &issued_at).map(|(_, _, n)| n).unwrap_or_default());
    let payment = a.payment.as_ref()
        .and_then(|p| tickets::resolve_payment(p, totals.total_cents).ok())
        .unwrap_or(tickets::Payment { method: "cash".into(), tendered_cents: totals.total_cents, change_cents: 0, machine: None, splits: None });
    let qr = verifactu::preview_qr(&s, &number, &issued_at, totals.total_cents);
    let vat_view = a.vat_view.unwrap_or_else(|| VatView::bill(a.show_vat.unwrap_or(s.invoice_show_vat)));
    let name_only = a.shop_name_only.unwrap_or(s.invoice_name_only);
    let rec = TicketRecord {
        id: 0,
        kind: "sale".into(),
        number: number.clone(),
        issued_at,
        user_name: me.name,
        total_cents: totals.total_cents,
        item_count: totals.item_count,
        payment,
        voided_at: None,
        voided_by: None,
        void_reason: None,
        refund_of: None,
        refund_reason: None,
        refunds: Vec::new(),
        lines,
        vat: totals.vat.clone(),
        prints: Vec::new(),
        payment_changes: Vec::new(),
        shop: ShopInfo { vat: Some(vat_view), name_only, ..ShopInfo::from_settings_for(&s, true) },
        customer,
        training: s.training,
        qr,
        aeat: None,
        bill: true,
        replaces: None,
        replaced_by: None,
        note: tickets::note_of(a.note.as_deref()),
        doc_title: a.doc_title.unwrap_or_default(),
        tax_label: a.tax_label.unwrap_or_default(),
        tax_note: a.tax_note.unwrap_or_default(),
    };
    let sheets = crate::invoice::invoice(&rec, if name_only { None } else { logo.as_ref() }, &crate::license::effective_invoice_opts(&conn, &s, false));
    Ok(json!({ "sheets": sheets, "number": number, "totals": totals }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinalizeIn {
    lines: Vec<SaleLine>,
    payment: PaymentIn,
    #[serde(default = "yes")]
    print: bool,
    #[serde(flatten)]
    opts: SaleOpts,
    // a bill made in Facturas: "a4" or "ticket"; left out, the usual rule
    #[serde(default)]
    format: Option<String>,
    // a printer for this print only
    #[serde(default)]
    printer: Option<OneOff>,
}

// the printer a request chose for this print only, if it named one
fn one_off(a: &Value) -> Option<OneOff> {
    a.get("printer").cloned().and_then(|v| serde_json::from_value::<OneOff>(v).ok()).filter(|o| !o.name.trim().is_empty())
}

fn yes() -> bool {
    true
}

fn drawer_opens(s: &Settings, method: &str) -> bool {
    match s.drawer.as_str() {
        "always" => true,
        "cash" => method == "cash",
        _ => false,
    }
}

// A cashier corrects or deletes what they sold today, when Ajustes allows it;
// the owner anything.
fn may_fix(conn: &rusqlite::Connection, me: &SessionUser, s: &Settings, ticket: i64) -> Result<()> {
    if me.role == "admin" {
        return Ok(());
    }
    let t = tickets::load(conn, ticket)?;
    if s.book_staff_delete && t.user_name == me.name && t.issued_at.get(..10) == tickets::now().get(..10) {
        Ok(())
    } else {
        fail("E_FORBIDDEN")
    }
}

fn finalize(st: &AppState, a: FinalizeIn) -> Result<Value> {
    let me = st.user()?;
    let FinalizeIn { lines, payment, print, mut opts, format, printer } = a;
    let (rec, dup, s, logo) = {
        let mut conn = st.conn();
        let s = settings::load(&conn)?;
        if let Some(old) = opts.replaces {
            may_fix(&conn, &me, &s, old)?;
            // a mistake found days later is put right too: by the owner, while
            // VERI*FACTU is off, as a void can be
            opts.any_day = me.role == "admin" && verifactu::Env::of(&s).is_none();
        }
        let (rec, dup) = tickets::sell(&mut conn, &me, &s, lines, &payment, &opts)?;
        let logo = tickets::logo_for(&conn, &rec)?;
        (rec, dup, s, logo)
    };
    if dup {
        log::warn(format!("sale {} was already charged; not issued again", rec.number));
        return Ok(json!({ "ticket": rec, "printed": false, "printError": null, "printWarning": null, "duplicate": true }));
    }
    if !rec.training {
        st.note(&rec);
        aeat::kick();
    }
    log::info(format!(
        "sale {} {} {} by {}",
        rec.number,
        money::fmt(rec.total_cents),
        rec.payment.method,
        me.name
    ));
    let s = OneOff::over(printer, s);
    let out = issue_as(st, rec, &s, logo.as_ref(), print, format.as_deref());
    // the day's copy for a till left open overnight runs beside the till:
    // the first sale of the day never waits for it
    if backup::due(&st.conn()) {
        backup::later(st.data_dir.join("tiquet.db"));
    }
    Ok(out)
}

// the ticket is committed before anything is sent to the printer: a jammed
// or unplugged printer never loses a ticket, it only reports printError
fn issue(st: &AppState, rec: TicketRecord, s: &Settings, logo: Option<&Logo>, print: bool) -> Value {
    issue_as(st, rec, s, logo, print, None)
}

// `format` "a4" or "ticket" for a bill made in Facturas
fn issue_as(st: &AppState, rec: TicketRecord, s: &Settings, logo: Option<&Logo>, print: bool, format: Option<&str>) -> Value {
    let (print_error, print_warning) = if print {
        let out = match format {
            Some("a4") => print_as(st, &rec, s, logo, true, true),
            Some("ticket") => print_as(st, &rec, s, logo, true, false),
            _ => print_ticket(st, &rec, s, logo, true),
        };
        match out {
            Ok(w) => (None, w),
            Err(e) => (Some(e.0), None),
        }
    } else {
        if drawer_opens(s, &rec.payment.method) {
            printer::send_detached(&st.sink, s, "cajon", &escpos::kick(s));
        }
        (None, None)
    };
    if let Some(e) = print_error.as_ref().or(print_warning.as_ref()) {
        log::warn(format!("print {}: {e}", rec.number));
    }
    json!({
        "ticket": rec,
        "printed": print && print_error.is_none(),
        "printError": print_error,
        "printWarning": print_warning,
    })
}

fn refund_preview(st: &AppState, me: &SessionUser, r: &RefundIn) -> Result<Value> {
    let conn = st.conn();
    let s = settings::load(&conn)?;
    let plan = tickets::plan_refund(&conn, &s, r)?;
    let issued_at = tickets::now();
    let tag = tickets::series_tag("refund", plan.original.customer.as_ref().is_some_and(tickets::Customer::is_fiscal), plan.original.training);
    let (_, _, number) = tickets::next_number(&conn, &s.ticket_prefix, &tag, &issued_at)?;
    let shop = ShopInfo::from_settings_for(&s, plan.original.bill || plan.original.customer.as_ref().is_some_and(tickets::Customer::is_fiscal));
    let lines = plan.sale_lines();
    let qr = verifactu::preview_qr(&s, &number, &issued_at, plan.totals.total_cents).filter(|_| !plan.original.training);
    let v = TicketView {
        shop: &shop,
        kind: "refund",
        number: &number,
        issued_at: &issued_at,
        user_name: &me.name,
        lines: &lines,
        totals: &plan.totals,
        payment: Some(&plan.payment),
        refund_of: Some((&plan.original.number, &plan.original.issued_at)),
        reason: Some(&plan.reason),
        vat: plan.original.shop.vat_view(plan.original.customer.as_ref().is_some_and(tickets::Customer::is_fiscal), s.show_vat),
        note: None,
        copy: false,
        voided: false,
        customer: plan.original.customer.as_ref(),
        training: plan.original.training,
        qr: qr.as_deref(),
        doc_title: &plan.original.doc_title,
        tax_label: &plan.original.tax_label,
        tax_note: &plan.original.tax_note,
    };
    let logo = settings::logo(&conn)?.is_some();
    Ok(json!({ "lines": layout::ticket(&v, &s, logo), "totals": plan.totals, "number": number }))
}

// The first print that may have reached the paper is the original; every
// later one, by anyone, says COPIA, and so do the extra copies set in Ajustes.
// The drawer opens only with the original printed at the sale itself. A full
// invoice comes out on A4 when this PC has a printer for them.
// A bill goes to this PC's A4 printer by itself when it has one, unless
// Ajustes says bills are tickets here.
fn print_ticket(st: &AppState, rec: &TicketRecord, s: &Settings, logo: Option<&Logo>, at_sale: bool) -> Result<Option<String>> {
    let a4 = rec.is_bill() && s.invoice_format != "ticket" && !s.invoice_printer.trim().is_empty();
    print_as(st, rec, s, logo, at_sale, a4)
}

fn print_as(st: &AppState, rec: &TicketRecord, s: &Settings, logo: Option<&Logo>, at_sale: bool, a4: bool) -> Result<Option<String>> {
    if a4 {
        let picked = s.one_off.as_ref().is_some_and(|o| !o.name.trim().is_empty());
        if !picked && s.invoice_printer.trim().is_empty() {
            // no A4 printer on this PC: the bill still comes out, as a ticket
            // on the receipt printer, and the screen says why
            // (a ticket saved as a PDF says where it went instead)
            return print_as(st, rec, s, logo, at_sale, false).map(|w| Some(w.filter(|w| w.starts_with("W_SAVED:")).unwrap_or_else(|| "W_A4_AS_TICKET".into())));
        }
        let (attempt, copy) = tickets::begin_print(&st.conn(), rec.id, false)?;
        let sheets = crate::invoice::invoice(rec, logo, &crate::license::effective_invoice_opts(&st.conn(), s, copy));
        let out = printer::send_sheets(&st.sink, s, &rec.number, &sheets);
        // The usual A4 printer is no longer in Windows (unplugged from the
        // PC for good, or renamed): nothing was sent, so the bill comes out
        // as a ticket instead, and the screen says why.
        if !picked && out.as_ref().is_err_and(|e| e.0.starts_with("E_PRINTER_MISSING")) {
            tickets::end_print(&st.conn(), attempt, "failed", out.as_ref().err().map(|e| e.0.as_str()))?;
            return print_as(st, rec, s, logo, at_sale, false).map(|w| Some(w.filter(|w| w.starts_with("W_SAVED:")).unwrap_or_else(|| "W_A4_GONE".into())));
        }
        // The drawer hangs on the receipt printer and opens whether the page
        // came out or not, so change can be given: once, at the sale, and
        // not again on each retry of the page.
        if at_sale && !copy && rec.prints.is_empty() && drawer_opens(s, &rec.payment.method) {
            printer::send_detached(&st.sink, s, "cajon", &escpos::kick(s));
        }
        let (status, detail) = match &out {
            Ok(_) => ("printed", None),
            Err(e) if e.0 == "E_PRINT:timeout" || e.0.starts_with("E_PRINT:partial") => ("unknown", Some(e.0.as_str())),
            Err(e) => ("failed", Some(e.0.as_str())),
        };
        tickets::end_print(&st.conn(), attempt, status, detail)?;
        return out;
    }
    let (attempt, copy) = tickets::begin_print(&st.conn(), rec.id, false)?;
    let kick = at_sale && !copy && drawer_opens(s, &rec.payment.method);
    // on a printer picked for this print, the drawer still opens on the
    // receipt printer it hangs from
    let elsewhere = s.one_off.is_some();
    let mut job = Job::doc(&layout::record(rec, s, logo.is_some(), copy), logo, &Opts::new(s, kick && !elsewhere));
    if !copy {
        let extra = layout::record(rec, s, logo.is_some(), true);
        for _ in 1..s.copies {
            job.push(&extra, logo, &Opts::new(s, false));
        }
    }
    let out = printer::send_job(&st.sink, s, &rec.number, &job);
    if kick && elsewhere && rec.prints.is_empty() {
        printer::send_detached(&st.sink, s, "cajon", &escpos::kick(s));
    }
    let (status, detail) = match &out {
        Ok(None) => ("printed", None),
        Ok(Some(w)) => ("sent", Some(w.as_str())),
        Err(e) if e.0 == "E_PRINT:timeout" || e.0.starts_with("E_PRINT:partial") => ("unknown", Some(e.0.as_str())),
        Err(e) => ("failed", Some(e.0.as_str())),
    };
    tickets::end_print(&st.conn(), attempt, status, detail)?;
    out
}

// A receipt printer set up on its own, asked every few seconds by the screen:
// on a new PC, when one is plugged in later, or when Windows renamed its
// queue (another USB port makes "POS-80 (Copia 1)"). Only a clear receipt
// printer is taken, never over a network or COM printer, nor when someone
// chose "None" on purpose.
fn receipt_auto(st: &AppState, me: &SessionUser) -> Result<Value> {
    let (s, off) = {
        let conn = st.conn();
        (settings::load(&conn)?, settings::get(&conn, "printerOff")?.is_some())
    };
    let name = s.printer_name.trim().to_string();
    let kind_ok = ["windows", "document"].contains(&s.printer_kind.as_str());
    if !kind_ok || (name.is_empty() && off) {
        return Ok(json!({ "applied": false }));
    }
    if !name.is_empty() && printer::status(&st.sink, &s).state != "missing" {
        return paper_check(st, &me.name, s);
    }
    let found = printer::detect(&printer::list());
    let Some(best) = found.best.clone().filter(|b| *b != name) else {
        return Ok(json!({ "applied": false, "candidates": found.candidates }));
    };
    // the paper its driver or its name says, else 58 mm; a width someone chose stays
    let columns = if s.paper_auto { found.columns } else { s.columns };
    let saved = settings::save(&st.conn(), Settings { printer_name: best.clone(), printer_kind: "windows".into(), columns, ..s })?;
    st.set_paper_read();
    log::info(format!("receipt printer {best} chosen automatically for {}, {columns} columns (was {name:?})", me.name));
    Ok(json!({ "applied": true, "name": best, "columns": columns, "replaced": Some(name).filter(|n| !n.is_empty()), "settings": saved }))
}

// The A4 printer of this PC, looked after the same way: with none chosen (and
// "None" not chosen on purpose), or the one chosen gone from Windows, the
// default printer is taken when it prints pages, or the only printer that
// does. Listing printers is not free, so it is asked every half minute at
// most, and only of the real spooler.
fn a4_auto(st: &AppState, who: &str) -> Result<Option<Settings>> {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    if !matches!(st.sink, state::PrintSink::Spooler) {
        return Ok(None);
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(30)) {
            return Ok(None);
        }
        *last = Some(std::time::Instant::now());
    }
    let (s, off) = {
        let conn = st.conn();
        (settings::load_own(&conn)?, settings::get(&conn, "invoicePrinterOff")?.is_some())
    };
    // "None" was chosen on purpose, or this PC's bills are tickets by choice
    if off || s.invoice_format == "ticket" {
        return Ok(None);
    }
    let name = s.invoice_printer.trim().to_string();
    let entries = printer::list();
    if !name.is_empty() && entries.iter().any(|e| e.name == name) {
        return Ok(None);
    }
    // only one that is there and switched on right now: a queue left behind
    // by a printer unplugged long ago would swallow every bill
    let Some(best) = printer::detect_a4(&entries, &printer::page_wide).filter(|b| *b != name && printer::queue_state(b) == Some("ready")) else {
        return Ok(None);
    };
    let saved = settings::save(&st.conn(), Settings { invoice_printer: best.clone(), ..s })?;
    log::info(format!("A4 printer {best} chosen automatically for {who} (was {name:?})"));
    Ok(Some(saved))
}

// Papel automático for the printer already set up, once a run: an install
// from before it (48 columns on a 58 mm roll), or a driver set up for
// another roll since. When Windows does not answer it is asked again later.
fn paper_check(st: &AppState, user: &str, s: Settings) -> Result<Value> {
    if !s.paper_auto || st.paper_read() {
        return Ok(json!({ "applied": false }));
    }
    let Some(columns) = printer::auto_columns(&st.sink, &s) else {
        return Ok(json!({ "applied": false }));
    };
    st.set_paper_read();
    if columns == s.columns {
        return Ok(json!({ "applied": false }));
    }
    let (name, was) = (s.printer_name.clone(), s.columns);
    let saved = settings::save(&st.conn(), Settings { columns, ..s })?;
    log::info(format!("paper of {name} read for {user}: {columns} columns, was {was}"));
    Ok(json!({ "applied": true, "paper": true, "name": name, "columns": columns, "settings": saved }))
}

fn print_close(st: &AppState, id: i64, user: &str) -> Result<Option<String>> {
    let (lines, s) = {
        let conn = st.conn();
        let s = settings::load(&conn)?;
        let session = cash::get(&conn, id)?;
        let Some(closed_at) = session.closed_at.clone() else {
            return fail("E_CASH_OPEN");
        };
        let sum = reports::between(&conn, &session.opened_at, &closed_at)?;
        let machines = book::machines_between(&conn, &session.opened_at, &closed_at)?;
        let drawer = cash::drawer(&conn, Some(session.clone()))?;
        (layout::cash_close(&s, &session, &drawer, &sum, &machines, user), s)
    };
    let job = Job::doc(&lines, None, &Opts::new(&s, false));
    printer::send_job(&st.sink, &s, "cierre", &job)
}

// the resguardo goes first, then the slip for the phone
fn print_repair(st: &AppState, r: &repairs::Repair, s: &Settings, logo: Option<&Logo>, what: &str) -> Result<Option<String>> {
    let mut job = Job::default();
    if what == "delivery" {
        job.push(&layout::repair_delivery(r, s, logo.is_some()), logo, &Opts::new(s, false));
        return printer::send_job(&st.sink, s, &r.number, &job);
    }
    if what != "slip" {
        job.push(&layout::resguardo(r, s, logo.is_some()), logo, &Opts::new(s, false));
    }
    if what != "resguardo" {
        job.push(&layout::repair_slip(r, s), None, &Opts::new(s, false));
    }
    printer::send_job(&st.sink, s, &r.number, &job)
}

fn repair_get(st: &AppState, id: i64) -> Result<Value> {
    st.user()?;
    let conn = st.conn();
    let r = repairs::load(&conn, id)?;
    let s = settings::load(&conn)?;
    let logo = tickets::shop_logo(&conn, &r.shop)?;
    let (resguardo, slip) = (layout::resguardo(&r, &s, logo.is_some()), layout::repair_slip(&r, &s));
    Ok(json!({ "repair": r, "resguardo": resguardo, "slip": slip, "logo": logo }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepairPreviewIn {
    #[serde(flatten)]
    repair: repairs::RepairIn,
    #[serde(default)]
    deposit_cents: i64,
    // a repair being corrected keeps its own number, date and deposit
    #[serde(default)]
    id: Option<i64>,
    // Ajustes: a made-up repair, with the settings not saved yet
    #[serde(default)]
    sample: bool,
    #[serde(default)]
    settings: Option<Settings>,
}

fn repair_preview(st: &AppState, me: &SessionUser, a: RepairPreviewIn) -> Result<Value> {
    if a.settings.is_some() {
        st.admin()?;
    }
    let conn = st.conn();
    let s = match a.settings {
        Some(s) => s.clean(),
        None => settings::load(&conn)?,
    };
    let r = if a.sample {
        let demo = repairs::RepairIn {
            customer_name: "Cliente de ejemplo".into(),
            customer_phone: "600 000 000".into(),
            brand: "Teléfono".into(),
            model: "de ejemplo".into(),
            fault: "Pantalla rota".into(),
            estimate_cents: Some(8_900),
            ..repairs::RepairIn::default()
        };
        repairs::draft(&conn, me, &s, &demo, 2_000)?
    } else {
        match a.id {
            Some(id) => repairs::revised(&conn, id, &a.repair)?,
            None => repairs::draft(&conn, me, &s, &a.repair, a.deposit_cents)?,
        }
    };
    let logo = tickets::shop_logo(&conn, &r.shop)?.is_some();
    Ok(json!({ "number": r.number, "resguardo": layout::resguardo(&r, &s, logo), "slip": layout::repair_slip(&r, &s) }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepairCreateIn {
    #[serde(flatten)]
    repair: repairs::NewRepair,
    #[serde(default = "yes")]
    print: bool,
}

// The repair and its deposit ticket are saved before anything prints. The
// deposit ticket prints like any sale (the original opens the drawer), then
// the resguardo and the slip.
fn repair_create(st: &AppState, me: &SessionUser, a: RepairCreateIn) -> Result<Value> {
    let (created, s) = {
        let mut conn = st.conn();
        let s = settings::load(&conn)?;
        (repairs::create(&mut conn, me, &s, &a.repair)?, s)
    };
    let repairs::Created { repair, deposit, duplicate } = created;
    if duplicate {
        log::warn(format!("repair {} was already taken in; not made again", repair.number));
        return Ok(json!({ "repair": repair, "deposit": null, "printed": false, "printError": null, "printWarning": null, "duplicate": true }));
    }
    st.mark(&repair.number);
    log::info(format!("repair {} taken in by {}", repair.number, me.name));
    let deposit = match deposit {
        Some(t) => {
            st.note(&t);
            aeat::kick();
            log::info(format!("deposit {} {} {} for {}", t.number, money::fmt(t.total_cents), t.payment.method, repair.number));
            let logo = tickets::logo_for(&st.conn(), &t)?;
            Some(issue(st, t, &s, logo.as_ref(), a.print))
        }
        None => None,
    };
    let (print_error, print_warning) = if a.print {
        let logo = tickets::shop_logo(&st.conn(), &repair.shop)?;
        match print_repair(st, &repair, &s, logo.as_ref(), "both") {
            Ok(w) => (None, w),
            Err(e) => (Some(e.0), None),
        }
    } else {
        (None, None)
    };
    if let Some(e) = print_error.as_ref().or(print_warning.as_ref()) {
        log::warn(format!("print {}: {e}", repair.number));
    }
    backup::auto(&st.conn());
    Ok(json!({
        "repair": repair,
        "deposit": deposit,
        "printed": a.print && print_error.is_none(),
        "printError": print_error,
        "printWarning": print_warning,
    }))
}

fn ticket_get(st: &AppState, id: i64) -> Result<Value> {
    st.user()?;
    let conn = st.conn();
    let rec = tickets::load(&conn, id)?;
    let s = settings::load(&conn)?;
    let logo = tickets::logo_for(&conn, &rec)?;
    let lines = layout::record(&rec, &s, logo.is_some(), false);
    Ok(json!({ "ticket": rec, "lines": lines, "logo": logo }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestIn {
    settings: Settings,
    kind: String,
}

fn printer_test(st: &AppState, t: TestIn) -> Result<Value> {
    let me = st.admin()?;
    let s = t.settings.clean();
    let logo = settings::logo(&st.conn())?;
    // the A4 printer for invoices, with a page that says it is a test
    if t.kind == "a4" {
        let sheets = crate::invoice::invoice(&crate::invoice::sample(&s), logo.as_ref(), &crate::license::effective_invoice_opts(&st.conn(), &s, false));
        let warning = printer::send_sheets(&st.sink, &s, "prueba A4", &sheets)?;
        return Ok(json!({ "warning": warning }));
    }
    let job = match t.kind.as_str() {
        "charset" => Job::raw(escpos::charset_test(&s)),
        "drawer" => Job::raw(escpos::kick(&s)),
        _ => {
            let lines = layout::test_page(&s, &me.name, logo.is_some());
            Job::doc(&lines, logo.as_ref(), &Opts::new(&s, false))
        }
    };
    let warning = printer::send_job(&st.sink, &s, "prueba", &job)?;
    Ok(json!({ "warning": warning }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PrintSink;

    use base64::Engine;

    fn state(sink: impl FnOnce(&std::path::Path) -> PrintSink) -> AppState {
        static DOCS: std::sync::Once = std::sync::Once::new();
        DOCS.call_once(|| std::env::set_var("TIQUET_DOCUMENTS", std::env::temp_dir().join("tiquet-test-documents")));
        // tests run in parallel and the clock can repeat: the counter keeps
        // every test in a folder of its own
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let k = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("tiquet-api-{}-{n}-{k}", std::process::id()));
        AppState::open(&dir, sink(&dir)).unwrap()
    }

    fn setup(st: &AppState) {
        let args = json!({ "shopName": "Tienda", "shopNif": "B12345674", "adminName": "Ana", "password": "123456", "samples": true, "lang": "es" });
        dispatch(st, "setup", args).unwrap();
        // the daily backup taken at login must land in the test's own folder
        let backups = st.data_dir.join("backups");
        let printer = if matches!(st.sink, PrintSink::Dir(_)) { "POS-80" } else { "" };
        dispatch(st, "settings.save", json!({ "backupDir": backups.to_string_lossy(), "printerName": printer })).unwrap();
        // and today's is done, so no sale starts one on a thread of its own
        settings::put(&st.conn(), "lastBackupAt", &tickets::now()).unwrap();
    }

    fn sale() -> Value {
        json!({ "lines": [{ "name": "Cable", "qty": 1, "unitCents": 690, "vatBp": 2100 }], "payment": { "method": "cash" } })
    }

    #[test]
    fn a_failed_print_never_loses_the_sale() {
        let st = state(|_| PrintSink::Spooler);
        setup(&st);
        let r = dispatch(&st, "sale.finalize", sale()).unwrap();
        assert_eq!(r["printed"], false);
        assert_eq!(r["printError"], "E_NO_PRINTER");
        assert_eq!(r["ticket"]["totalCents"], 690);
        let list = dispatch(&st, "tickets.list", json!({})).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
    }

    #[test]
    fn roles_are_enforced_by_the_core() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        assert_eq!(dispatch(&st, "products.list", json!({})).unwrap_err(), "E_SESSION");
        setup(&st);
        let jordi = dispatch(&st, "users.save", json!({ "name": "Jordi", "role": "cashier", "password": "4321" })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();
        // the first sign-in of the day takes the backup
        st.conn().execute("DELETE FROM settings WHERE key = 'lastBackupAt'", []).unwrap();
        dispatch(&st, "login", json!({ "userId": jordi["id"], "password": "4321" })).unwrap();
        assert_eq!(st.data_dir.join("backups").read_dir().unwrap().count(), 1);

        for cmd in ["users.list", "settings.save", "products.save", "reports.summary", "day.delete", "backup.now", "printers.test"] {
            assert_eq!(dispatch(&st, cmd, json!({})).unwrap_err(), "E_FORBIDDEN", "{cmd}");
        }
        let preview = json!({ "sample": true, "settings": { "shopName": "X" } });
        assert_eq!(dispatch(&st, "sale.preview", preview.clone()).unwrap_err(), "E_FORBIDDEN");
        assert_eq!(dispatch(&st, "invoices.preview", preview.clone()).unwrap_err(), "E_FORBIDDEN");
        assert_eq!(dispatch(&st, "repairs.preview", preview).unwrap_err(), "E_FORBIDDEN");

        let t = dispatch(&st, "sale.finalize", sale()).unwrap();
        assert_eq!(t["ticket"]["userName"], "Jordi");
        assert!(dispatch(&st, "tickets.list", json!({})).is_ok());
        assert!(dispatch(&st, "tickets.print", json!({ "id": t["ticket"]["id"], "copy": true })).is_ok());
    }

    #[test]
    fn refunds_are_admin_only_and_preview_matches_the_real_one() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let t = dispatch(&st, "sale.finalize", sale()).unwrap();
        let line = t["ticket"]["lines"][0]["id"].clone();
        let args = json!({ "id": t["ticket"]["id"], "lines": [{ "lineId": line, "qty": 1 }], "method": "cash", "reason": "roto" });

        let mut preview_args = args.clone();
        preview_args["preview"] = json!(true);
        let p = dispatch(&st, "tickets.refund", preview_args).unwrap();
        let r = dispatch(&st, "tickets.refund", args.clone()).unwrap();
        assert_eq!(p["number"], r["ticket"]["number"]);
        assert_eq!(p["totals"]["totalCents"], -690);
        assert_eq!(r["ticket"]["totalCents"], -690);
        assert_eq!(r["printed"], true);
        let got = dispatch(&st, "tickets.get", json!({ "id": r["ticket"]["id"] })).unwrap();
        assert_eq!(got["lines"], p["lines"]);
        assert_eq!(dispatch(&st, "tickets.refund", args.clone()).unwrap_err(), "E_REFUND_QTY");

        let jordi = dispatch(&st, "users.save", json!({ "name": "Jordi", "role": "cashier", "password": "4321" })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();
        dispatch(&st, "login", json!({ "userId": jordi["id"], "password": "4321" })).unwrap();
        assert_eq!(dispatch(&st, "tickets.refund", args).unwrap_err(), "E_FORBIDDEN");
    }

    #[test]
    fn a_forgotten_admin_password_is_reset_with_the_recovery_code() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        let args = json!({ "shopName": "Tienda", "shopNif": "B12345674", "adminName": "Ana", "password": "123456" });
        let code = dispatch(&st, "setup", args).unwrap()["recoveryCode"].as_str().unwrap().to_string();
        assert_eq!(dispatch(&st, "bootstrap", json!({})).unwrap()["canRecover"], true);
        let jordi = dispatch(&st, "users.save", json!({ "name": "Jordi", "role": "cashier", "password": "4321" })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();
        let ana = 1;

        let typed = code.to_lowercase().replace('-', " ");
        let cashier = json!({ "code": typed, "userId": jordi["id"], "password": "9999" });
        assert_eq!(dispatch(&st, "recover", cashier).unwrap_err(), "E_FORBIDDEN");
        let short = json!({ "code": typed, "userId": ana, "password": "1234" });
        assert_eq!(dispatch(&st, "recover", short).unwrap_err(), "E_INVALID:adminPassword");

        let ok = dispatch(&st, "recover", json!({ "code": typed, "userId": ana, "password": "567890" })).unwrap();
        assert_eq!(ok["user"]["name"], "Ana");
        let fresh = ok["recoveryCode"].as_str().unwrap().to_string();
        assert_ne!(fresh, code);
        dispatch(&st, "logout", json!({})).unwrap();
        assert_eq!(dispatch(&st, "login", json!({ "userId": ana, "password": "123456" })).unwrap_err(), "E_AUTH");
        dispatch(&st, "login", json!({ "userId": ana, "password": "567890" })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();

        // the spent code is dead, and guessing is cut off after five tries
        for _ in 0..5 {
            let used = json!({ "code": code, "userId": ana, "password": "000000" });
            assert_eq!(dispatch(&st, "recover", used).unwrap_err(), "E_RECOVERY");
        }
        let right = json!({ "code": fresh, "userId": ana, "password": "000000" });
        assert!(dispatch(&st, "recover", right).unwrap_err().starts_with("E_LOCKED:"));
    }

    #[test]
    fn a_retried_cart_is_not_charged_twice() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let mut cart = sale();
        cart["saleId"] = json!("7f3e2a10-cart");
        let first = dispatch(&st, "sale.finalize", cart.clone()).unwrap();
        assert_eq!(first["printed"], true);
        let again = dispatch(&st, "sale.finalize", cart).unwrap();
        assert_eq!(again["duplicate"], true);
        assert_eq!(again["ticket"]["number"], first["ticket"]["number"]);
        let status = dispatch(&st, "sale.status", json!({ "saleId": "7f3e2a10-cart" })).unwrap();
        assert_eq!(status["ticket"]["number"], first["ticket"]["number"]);
        assert_eq!(status["ticket"]["voided"], false);
        assert_eq!(dispatch(&st, "sale.status", json!({ "saleId": "other" })).unwrap()["ticket"], Value::Null);
        assert_eq!(dispatch(&st, "tickets.list", json!({})).unwrap().as_array().unwrap().len(), 1);
    }

    #[test]
    fn restoring_an_old_backup_never_reuses_a_printed_number() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "sale.finalize", sale()).unwrap();
        let copy = dispatch(&st, "backup.now", json!({})).unwrap()["path"].as_str().unwrap().to_string();
        dispatch(&st, "sale.finalize", sale()).unwrap();
        let third = dispatch(&st, "sale.finalize", sale()).unwrap();
        let n3 = third["ticket"]["number"].as_str().unwrap().to_string();

        let list = dispatch(&st, "backup.list", json!({})).unwrap();
        assert!(list.as_array().unwrap().iter().any(|f| f["path"] == copy.as_str()));
        let outside = json!({ "path": st.data_dir.join("tiquet.db").to_string_lossy() });
        assert_eq!(dispatch(&st, "backup.restore", outside).unwrap_err(), "E_BACKUP_INVALID");

        let r = dispatch(&st, "backup.restore", json!({ "path": copy })).unwrap();
        assert_eq!(r["missing"][0]["last"], n3.as_str());
        assert_eq!(dispatch(&st, "tickets.list", json!({})).unwrap_err(), "E_SESSION");
        dispatch(&st, "login", json!({ "userId": 1, "password": "123456" })).unwrap();
        assert_eq!(dispatch(&st, "tickets.list", json!({})).unwrap().as_array().unwrap().len(), 1);
        let next = dispatch(&st, "sale.finalize", sale()).unwrap();
        let (series, seq) = n3.rsplit_once('-').unwrap();
        assert_eq!(next["ticket"]["number"], format!("{series}-{:06}", seq.parse::<i64>().unwrap() + 1).as_str());
        // the data from before the restore was kept and can itself be restored
        let safety = r["safetyCopy"].as_str().unwrap();
        let list = dispatch(&st, "backup.list", json!({})).unwrap();
        assert!(list.as_array().unwrap().iter().any(|f| f["path"] == safety));
    }

    #[test]
    fn reveal_stays_inside_the_app_folders() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let r = dispatch(&st, "app.reveal", json!({ "what": "data" })).unwrap();
        assert_eq!(r["path"], st.data_dir.to_string_lossy().as_ref());
        let sneaky = dispatch(&st, "app.reveal", json!({ "what": "backups", "name": "..\\..\\Windows" })).unwrap();
        assert!(!sneaky["path"].as_str().unwrap().contains("Windows"));
        assert_eq!(dispatch(&st, "app.reveal", json!({ "what": "C:\\" })).unwrap_err(), "E_ARGS:what");
    }

    #[test]
    fn a_ticket_prints_once_as_original_and_then_only_as_copies() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "settings.save", json!({ "copies": 2, "ticketStyle": "classic" })).unwrap();
        let t = dispatch(&st, "sale.finalize", sale()).unwrap();
        let id = t["ticket"]["id"].clone();
        dispatch(&st, "tickets.print", json!({ "id": id, "copy": false })).unwrap();
        let prints: Vec<String> = {
            let mut files: Vec<_> = std::fs::read_dir(st.data_dir.join("prints")).unwrap().map(|e| e.unwrap().path()).collect();
            files.sort();
            files.iter().map(|f| String::from_utf8_lossy(&std::fs::read(f).unwrap()).into_owned()).collect()
        };
        assert_eq!(prints.len(), 2);
        // the sale: original with the drawer kick, then the shop's copy
        assert_eq!(prints[0].matches("*** COPIA ***").count(), 1);
        assert!(prints[0].contains("\x1bp\0"));
        // asked for again later: a copy, and the drawer stays shut
        assert_eq!(prints[1].matches("*** COPIA ***").count(), 1);
        assert!(!prints[1].contains("\x1bp\0"));
        let got = dispatch(&st, "tickets.get", json!({ "id": id })).unwrap();
        assert_eq!(got["ticket"]["prints"].as_array().unwrap().len(), 2);
        assert_eq!(got["ticket"]["prints"][1]["copy"], true);
        let status = dispatch(&st, "printers.status", json!({})).unwrap();
        assert_eq!(status["last"]["status"], "printed");
    }

    #[test]
    fn a_reprint_shows_the_logo_the_ticket_was_issued_with() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let logo = |n: u8| {
            let bits = base64::engine::general_purpose::STANDARD.encode(vec![n; 8]);
            json!({ "w": 64, "h": 1, "bits": bits, "png": "data:image/png;base64,AAAA" })
        };
        dispatch(&st, "logo.set", logo(0xF0)).unwrap();
        let a = dispatch(&st, "sale.finalize", sale()).unwrap();
        dispatch(&st, "logo.set", logo(0x0F)).unwrap();
        let got = dispatch(&st, "tickets.get", json!({ "id": a["ticket"]["id"] })).unwrap();
        assert_eq!(got["logo"]["bits"], logo(0xF0)["bits"]);
        dispatch(&st, "logo.clear", json!({})).unwrap();
        let b = dispatch(&st, "sale.finalize", sale()).unwrap();
        assert_eq!(dispatch(&st, "tickets.get", json!({ "id": b["ticket"]["id"] })).unwrap()["logo"], Value::Null);
    }

    #[test]
    fn wrong_passwords_lock_even_across_a_restart() {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("tiquet-lock-{}-{n}", std::process::id()));
        let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
        setup(&st);
        dispatch(&st, "logout", json!({})).unwrap();
        for _ in 0..5 {
            assert_eq!(dispatch(&st, "login", json!({ "userId": 1, "password": "nope" })).unwrap_err(), "E_AUTH");
        }
        drop(st);
        let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
        // even the right password waits out the lock
        let err = dispatch(&st, "login", json!({ "userId": 1, "password": "123456" })).unwrap_err();
        assert!(err.starts_with("E_LOCKED:"), "{err}");
    }

    #[test]
    fn an_unused_till_locks_itself_but_screen_polls_do_not_keep_it_open() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        st.set_lock_after(1);
        // pretend the last real action was two minutes ago
        dispatch(&st, "printers.status", json!({})).unwrap();
        *st.active_for_test() = std::time::Instant::now() - std::time::Duration::from_secs(120);
        assert_eq!(dispatch(&st, "printers.status", json!({})).unwrap_err(), "E_SESSION_IDLE");
        assert_eq!(dispatch(&st, "tickets.list", json!({})).unwrap_err(), "E_SESSION");
        dispatch(&st, "login", json!({ "userId": 1, "password": "123456" })).unwrap();
        assert!(dispatch(&st, "tickets.list", json!({})).is_ok());
        assert_eq!(
            dispatch(&st, "users.save", json!({ "name": "Eva", "role": "admin", "password": "1234" })).unwrap_err(),
            "E_INVALID:adminPassword"
        );
    }

    #[test]
    fn closing_the_till_prints_a_z_report() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "settings.save", json!({ "ticketStyle": "classic" })).unwrap();
        dispatch(&st, "cash.open", json!({ "floatCents": 5000 })).unwrap();
        dispatch(&st, "sale.finalize", sale()).unwrap();
        let d = dispatch(&st, "cash.move", json!({ "cents": -1000, "reason": "Compra de bolsas" })).unwrap();
        assert_eq!(d["expectedCents"], 5000 + 690 - 1000);
        let r = dispatch(&st, "cash.close", json!({ "countedCents": 4690 })).unwrap();
        assert_eq!(r["printError"], Value::Null);
        let z: Vec<_> = std::fs::read_dir(st.data_dir.join("prints"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("cierre"))
            .collect();
        let text = String::from_utf8_lossy(&std::fs::read(z[0].path()).unwrap()).into_owned();
        for want in ["CIERRE DE CAJA", "Compra de bolsas", "Cuadra"] {
            assert!(text.contains(want), "{want} in {text}");
        }
        assert_eq!(dispatch(&st, "cash.state", json!({})).unwrap()["session"], Value::Null);
    }

    #[test]
    fn a_cashier_takes_a_phone_in_and_hands_it_back_but_only_an_admin_cancels() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "settings.save", json!({ "ticketStyle": "classic" })).unwrap();
        let jordi = dispatch(&st, "users.save", json!({ "name": "Jordi", "role": "cashier", "password": "4321" })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();
        dispatch(&st, "login", json!({ "userId": jordi["id"], "password": "4321" })).unwrap();
        dispatch(&st, "cash.open", json!({ "floatCents": 5000 })).unwrap();
        let printed = |st: &AppState| -> Vec<String> {
            let mut files: Vec<_> = std::fs::read_dir(st.data_dir.join("prints")).unwrap().map(|e| e.unwrap().path()).collect();
            files.sort();
            files.iter().filter(|f| !f.to_string_lossy().contains("cajon")).map(|f| String::from_utf8_lossy(&std::fs::read(f).unwrap()).into_owned()).collect()
        };

        let phone = json!({
            "customerName": "Joan García", "customerPhone": "600 123 456", "brand": "Apple", "model": "iPhone 12", "colour": "Negro",
            "imei": "356789012345678", "fault": "No carga", "notes": "Código 9090", "estimateCents": 8000,
            "depositCents": 2000, "payment": { "method": "cash", "tenderedCents": 5000 }, "requestId": "form-1"
        });
        let preview = dispatch(&st, "repairs.preview", phone.clone()).unwrap();
        let c = dispatch(&st, "repairs.create", phone.clone()).unwrap();
        let r = c["repair"].clone();
        assert_eq!(preview["number"], r["number"]);
        assert_eq!((c["printed"].clone(), c["printError"].clone()), (json!(true), Value::Null));
        assert_eq!(c["deposit"]["ticket"]["payment"]["changeCents"], 3000);
        assert_eq!(r["createdBy"], "Jordi");
        // the deposit ticket with the drawer kick, then the resguardo and the slip
        let out = printed(&st);
        assert_eq!(out.len(), 2);
        assert!(out[0].contains("Anticipo reparaci") && out[0].contains("\x1bp\0"));
        assert!(out[1].contains("RESGUARDO DE REPARACI") && out[1].matches(r["number"].as_str().unwrap()).count() >= 3);
        assert!(!out[1].contains("9090"));
        // the deposit is money in the till
        assert_eq!(dispatch(&st, "cash.state", json!({})).unwrap()["expectedCents"], 7000);
        assert_eq!(dispatch(&st, "repairs.create", phone).unwrap()["duplicate"], true);

        let id = r["id"].clone();
        dispatch(&st, "repairs.status", json!({ "id": id, "status": "ready" })).unwrap();
        dispatch(&st, "repairs.print", json!({ "id": id, "what": "slip" })).unwrap();
        assert_eq!(printed(&st).len(), 3);
        assert_eq!(dispatch(&st, "repairs.print", json!({ "id": id, "what": "todo" })).unwrap_err(), "E_ARGS:what");
        assert_eq!(dispatch(&st, "repairs.cancel", json!({ "id": id, "reason": "error" })).unwrap_err(), "E_FORBIDDEN");
        let open = dispatch(&st, "repairs.list", json!({ "q": "garcia" })).unwrap();
        assert_eq!(open[0]["status"], "ready");

        // Entregar y cobrar: the line Venta sells hands the phone back
        let got = dispatch(&st, "repairs.get", json!({ "id": id })).unwrap();
        assert_eq!(got["repair"]["dueCents"], 6000);
        assert!(got["resguardo"].as_array().unwrap().iter().any(|l| l["text"].as_str().is_some_and(|t| t.contains("A pagar al recoger"))));
        let line = json!({ "name": got["repair"]["lineName"], "qty": 1, "unitCents": 6000, "vatBp": 2100, "repairId": id });
        let sale = json!({ "lines": [line], "payment": { "method": "card" } });
        let p = dispatch(&st, "sale.preview", sale.clone()).unwrap();
        let t = dispatch(&st, "sale.finalize", sale).unwrap();
        assert_eq!(t["ticket"]["lines"][0]["repairId"], id);
        let shown = dispatch(&st, "tickets.get", json!({ "id": t["ticket"]["id"] })).unwrap();
        assert_eq!(shown["lines"], p["lines"]);
        let after = dispatch(&st, "repairs.get", json!({ "id": id })).unwrap();
        assert_eq!((after["repair"]["status"].clone(), after["repair"]["ticket"]["number"].clone()), (json!("delivered"), t["ticket"]["number"].clone()));
        assert_eq!(dispatch(&st, "repairs.list", json!({})).unwrap().as_array().unwrap().len(), 0);

        // an admin cancels one taken in by mistake
        let mistake = json!({ "customerName": "Marta", "customerPhone": "699 000 000", "model": "Redmi 9", "fault": "Batería" });
        let m = dispatch(&st, "repairs.create", mistake).unwrap()["repair"]["id"].clone();
        dispatch(&st, "logout", json!({})).unwrap();
        dispatch(&st, "login", json!({ "userId": 1, "password": "123456" })).unwrap();
        assert_eq!(dispatch(&st, "repairs.cancel", json!({ "id": m, "reason": " " })).unwrap_err(), "E_REASON");
        let gone = dispatch(&st, "repairs.cancel", json!({ "id": m, "reason": "duplicada" })).unwrap();
        assert_eq!(gone["repair"]["status"], "cancelled");
        assert_eq!(dispatch(&st, "repairs.list", json!({ "status": "cancelled" })).unwrap()[0]["id"], m);
        // REP2026 is the repairs' series, so tickets cannot take it
        for prefix in ["REP", "RE"] {
            assert_eq!(dispatch(&st, "settings.save", json!({ "ticketPrefix": prefix })).unwrap_err(), "E_INVALID:ticketPrefix");
        }
        assert_eq!(dispatch(&st, "settings.save", json!({ "ticketPrefix": "REPA" })).unwrap()["ticketPrefix"], "REPA");
    }

    #[test]
    fn products_never_sold_are_deleted_and_sold_ones_archived() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let line = json!({ "productId": 1, "name": "Cable", "qty": 1, "unitCents": 690, "vatBp": 2100 });
        dispatch(&st, "sale.finalize", json!({ "lines": [line], "payment": { "method": "cash" } })).unwrap();
        dispatch(&st, "sale.finalize", json!({ "lines": [{ "name": "Pegatina", "qty": 2, "unitCents": 150, "vatBp": 2100 }], "payment": { "method": "card" } })).unwrap();
        assert_eq!(dispatch(&st, "products.delete", json!({ "id": 1 })).unwrap()["deleted"], false);
        assert_eq!(dispatch(&st, "products.delete", json!({ "id": 2 })).unwrap()["deleted"], true);
        let all = dispatch(&st, "products.list", json!({ "all": true })).unwrap();
        assert!(all.as_array().unwrap().iter().all(|p| p["id"] != 2));
        assert!(all.as_array().unwrap().iter().any(|p| p["id"] == 1 && p["active"] == false));
    }

    // what a network printer received, one entry per connection
    fn listen(connections: usize) -> (u16, std::thread::JoinHandle<Vec<String>>) {
        use std::io::Read;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let got = std::thread::spawn(move || {
            (0..connections)
                .map(|_| {
                    let (mut c, _) = l.accept().unwrap();
                    c.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                    let mut buf = Vec::new();
                    c.read_to_end(&mut buf).unwrap();
                    String::from_utf8_lossy(&buf).into_owned()
                })
                .collect()
        });
        (port, got)
    }

    #[test]
    fn a_network_printer_prints_the_original_once_and_then_copies() {
        let _one = printer::NET_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let st = state(|_| PrintSink::Spooler);
        setup(&st);
        let off = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        dispatch(&st, "settings.save", json!({ "printerKind": "network", "printerHost": "127.0.0.1", "printerPort": off, "ticketStyle": "classic" })).unwrap();
        let t = dispatch(&st, "sale.finalize", sale()).unwrap();
        assert_eq!((t["printed"].as_bool(), t["printError"].as_str()), (Some(false), Some("E_PRINT:offline")));
        let id = t["ticket"]["id"].clone();

        // the printer is back: nothing reached it before, so this is the original
        let (back, got) = listen(2);
        dispatch(&st, "settings.save", json!({ "printerPort": back })).unwrap();
        dispatch(&st, "tickets.print", json!({ "id": id })).unwrap();
        dispatch(&st, "tickets.print", json!({ "id": id })).unwrap();
        let prints = got.join().unwrap();
        assert!(prints[0].starts_with("\x1b@") && prints[0].contains("Cable"));
        assert!(!prints[0].contains("*** COPIA ***"));
        assert!(prints[1].contains("*** COPIA ***"));
        let got = dispatch(&st, "tickets.get", json!({ "id": id })).unwrap();
        let states: Vec<_> = got["ticket"]["prints"].as_array().unwrap().iter().map(|p| p["status"].clone()).collect();
        assert_eq!(states, ["failed", "printed", "printed"]);

        // Ajustes tests the address typed in, saved or not
        let (port, got) = listen(3);
        let draft = json!({ "printerKind": "network", "printerHost": "127.0.0.1", "printerPort": port, "ticketStyle": "classic" });
        for kind in ["page", "charset", "drawer"] {
            assert_eq!(dispatch(&st, "printers.test", json!({ "settings": draft, "kind": kind })).unwrap()["warning"], Value::Null);
        }
        let tests = got.join().unwrap();
        assert!(tests[0].contains("PRUEBA DE IMPRESI") && tests[0].contains(&format!("127.0.0.1:{port}")));
        assert!(tests[1].contains("PRUEBA DE CARACTERES"));
        assert!(tests[2].ends_with("\x1bp\0\x19\u{fffd}"));
        let status = dispatch(&st, "printers.status", json!({})).unwrap();
        assert_eq!((status["name"].as_str(), status["state"].as_str()), (Some(format!("127.0.0.1:{back}").as_str()), Some("offline")));
    }

    #[test]
    fn the_first_sale_of_a_new_day_takes_the_backup_after_answering() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        // a till left open since another day
        settings::put(&st.conn(), "lastBackupAt", "2001-01-01T21:00:00").unwrap();
        assert!(backup::due(&st.conn()));
        dispatch(&st, "sale.finalize", sale()).unwrap();
        let t = std::time::Instant::now();
        while backup::due(&st.conn()) && t.elapsed() < std::time::Duration::from_secs(20) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!backup::due(&st.conn()));
        let files = backup::list(&[st.data_dir.join("backups")]);
        assert_eq!(files.len(), 1);
        // the copy has the sale in it
        let copy = rusqlite::Connection::open(&files[0].path).unwrap();
        assert_eq!(copy.query_row("SELECT COUNT(*) FROM tickets", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    }

    #[test]
    fn partial_settings_save_keeps_the_rest() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "settings.save", json!({ "printerName": "POS-80", "footer": "Hasta pronto" })).unwrap();
        let s = dispatch(&st, "settings.save", json!({})).unwrap();
        assert_eq!(s["shopName"], "Tienda");
        assert_eq!(s["printerName"], "POS-80");
        assert_eq!(s["footer"], "Hasta pronto");
    }

    #[test]
    fn setup_only_runs_once_and_keeps_one_admin() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let again = json!({ "shopName": "Otra", "shopNif": "B12345674", "adminName": "Eve", "password": "000000" });
        assert_eq!(dispatch(&st, "setup", again).unwrap_err(), "E_SETUP_DONE");
        let me = st.user().unwrap();
        let demote = json!({ "id": me.id, "name": "Ana", "role": "cashier" });
        assert_eq!(dispatch(&st, "users.save", demote).unwrap_err(), "E_SELF");
        let off = json!({ "id": me.id, "name": "Ana", "role": "admin", "active": false });
        assert_eq!(dispatch(&st, "users.save", off).unwrap_err(), "E_SELF");
        assert_eq!(dispatch(&st, "products.list", json!({})).unwrap().as_array().unwrap().len(), 12);
    }
    #[test]
    fn the_till_no_longer_locks_itself_unless_chosen_and_use_keeps_it_open() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        assert_eq!(dispatch(&st, "settings.get", json!({})).unwrap()["autoLockMin"], 0);
        // the old default was 10 minutes; a fresh CI machine may not have been up for much longer
        let ago = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(11 * 60));
        *st.active_for_test() = ago.unwrap_or_else(std::time::Instant::now);
        assert!(dispatch(&st, "tickets.list", json!({})).is_ok());
        // chosen in Ajustes: the screen's pings keep a till in use open
        dispatch(&st, "settings.save", json!({ "autoLockMin": 2 })).unwrap();
        *st.active_for_test() = std::time::Instant::now() - std::time::Duration::from_secs(100);
        dispatch(&st, "session.ping", json!({})).unwrap();
        *st.active_for_test() -= std::time::Duration::from_secs(60);
        assert!(dispatch(&st, "tickets.list", json!({})).is_ok());
    }

    #[test]
    fn an_old_ten_minute_lock_is_switched_off_once_by_the_upgrade() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let conn = st.conn();
        let mut s = settings::load(&conn).unwrap();
        s.auto_lock_min = 10;
        settings::put(&conn, "settings", &serde_json::to_string(&s).unwrap()).unwrap();
        conn.execute("DELETE FROM settings WHERE key = 'lockOff15'", []).unwrap();
        settings::upgrade(&conn).unwrap();
        assert_eq!(settings::load(&conn).unwrap().auto_lock_min, 0);
        // a lock chosen after the upgrade stays
        s.auto_lock_min = 15;
        settings::put(&conn, "settings", &serde_json::to_string(&s).unwrap()).unwrap();
        settings::upgrade(&conn).unwrap();
        assert_eq!(settings::load(&conn).unwrap().auto_lock_min, 15);
        // a till already on 1.5 still gets the 1.6 resguardo text, once
        let mut s = settings::load(&conn).unwrap();
        s.repair_terms = "La reparación tiene 3 meses de garantía. Haga una copia de sus datos antes de dejar el equipo.".into();
        settings::put(&conn, "settings", &serde_json::to_string(&s).unwrap()).unwrap();
        conn.execute("DELETE FROM settings WHERE key = 'terms16'", []).unwrap();
        settings::upgrade(&conn).unwrap();
        assert!(settings::load(&conn).unwrap().repair_terms.contains("no se recoge en 3 meses"));
        assert_eq!(settings::load(&conn).unwrap().auto_lock_min, 15);
    }

    #[test]
    fn auto_sign_in_happens_once_as_tiquet_opens() {
        let dir = {
            let st = state(|d| PrintSink::Dir(d.join("prints")));
            setup(&st);
            dispatch(&st, "settings.save", json!({ "autoLogin": 1 })).unwrap();
            st.data_dir.clone()
        };
        let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
        let b = dispatch(&st, "bootstrap", json!({})).unwrap();
        assert_eq!(b["session"]["name"], "Ana");
        // locking the till asks for the password from then on
        dispatch(&st, "logout", json!({})).unwrap();
        assert!(dispatch(&st, "bootstrap", json!({})).unwrap()["session"].is_null());
    }

    #[test]
    fn a_ticket_goes_out_as_text_pdf_whatsapp_or_email() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let r = dispatch(&st, "sale.finalize", json!({ "lines": [{ "name": "Funda iPhone", "qty": 1, "unitCents": 1250, "vatBp": 2100 }], "payment": { "method": "card" }, "print": false })).unwrap();
        let id = r["ticket"]["id"].as_i64().unwrap();
        let text = dispatch(&st, "tickets.text", json!({ "id": id })).unwrap()["text"].as_str().unwrap().to_string();
        assert!(text.contains("Funda iPhone") && text.contains("12,50"), "{text}");
        assert!(text.lines().all(|l| l.chars().count() <= 32), "{text}");
        // never printed: it goes out as the original
        assert!(!text.contains("COPIA"));
        // the shop's name is centred, as on paper
        assert!(text.lines().next().unwrap().starts_with("  "), "{text}");
        let pdf = dispatch(&st, "tickets.pdf", json!({ "id": id })).unwrap();
        let bytes = std::fs::read(pdf["path"].as_str().unwrap()).unwrap();
        assert!(bytes.starts_with(b"%PDF") && bytes.ends_with(b"%%EOF\n"));
        let w = dispatch(&st, "tickets.whatsapp", json!({ "id": id, "phone": "612 345 678", "web": true })).unwrap();
        assert!(w["url"].as_str().unwrap().starts_with("https://web.whatsapp.com/send?phone=34612345678&text=%60%60%60"));
        assert_eq!(dispatch(&st, "tickets.whatsapp", json!({ "id": id, "phone": "12" })).unwrap_err(), "E_INVALID:phone");
        // no mail account: the mail app, with the PDF ready to attach
        assert_eq!(dispatch(&st, "tickets.email", json!({ "id": id, "to": "no es un email" })).unwrap_err(), "E_INVALID:email");
        let m = dispatch(&st, "tickets.email", json!({ "id": id, "to": "cliente@example.com" })).unwrap();
        assert_eq!(m["sent"], false);
        assert!(m["url"].as_str().unwrap().starts_with("mailto:cliente@example.com?subject=Ticket%20"));
        // an account with a wrong server reports the connection, not a crash
        let cfg = json!({ "config": { "host": "smtp.invalid", "port": 587, "user": "x@example.com" }, "password": "x" });
        dispatch(&st, "email.save", cfg).unwrap();
        let err = dispatch(&st, "tickets.email", json!({ "id": id, "to": "cliente@example.com" })).unwrap_err();
        assert!(err.starts_with("E_MAIL"), "{err}");
        let got = dispatch(&st, "email.get", json!({})).unwrap();
        assert_eq!((got["config"]["host"].as_str(), got["hasPassword"].as_bool()), (Some("smtp.invalid"), Some(true)));
        assert!(got.to_string().find("\"x\"").is_none());
    }

    #[test]
    fn a_printer_switched_off_on_purpose_is_not_picked_again() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        // the test printer is there: nothing to do
        assert_eq!(dispatch(&st, "printers.auto", json!({})).unwrap()["applied"], false);
        dispatch(&st, "settings.save", json!({ "printerName": "" })).unwrap();
        assert!(settings::get(&st.conn(), "printerOff").unwrap().is_some());
        assert_eq!(dispatch(&st, "printers.auto", json!({})).unwrap()["applied"], false);
        dispatch(&st, "settings.save", json!({ "printerName": "POS-80" })).unwrap();
        assert!(settings::get(&st.conn(), "printerOff").unwrap().is_none());
    }

    #[test]
    fn the_paper_follows_the_printer_and_is_58_mm_when_nothing_says() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let cols = |s: &Value| (s["columns"].as_u64().unwrap(), s["paperAuto"].as_bool().unwrap());
        assert_eq!(settings::load(&st.conn()).unwrap().columns, 48);
        // a printer whose name says nothing: 58 mm prints right on any roll
        assert_eq!(cols(&dispatch(&st, "settings.save", json!({ "printerName": "Disashop" })).unwrap()), (32, true));
        assert_eq!(cols(&dispatch(&st, "settings.save", json!({ "printerName": "POS-58", "columns": 48, "paperAuto": true })).unwrap()), (32, true));
        assert_eq!(cols(&dispatch(&st, "settings.save", json!({ "printerName": "POS-80" })).unwrap()), (48, true));
        // Bluetooth and network printers say nothing either
        assert_eq!(cols(&dispatch(&st, "settings.save", json!({ "printerKind": "serial", "printerCom": "COM5" })).unwrap()), (32, true));
        // a width chosen by hand stays, whatever the printer
        let s = dispatch(&st, "settings.save", json!({ "printerKind": "windows", "printerName": "POS-58", "columns": 48 })).unwrap();
        assert_eq!(cols(&s), (48, false));
        // an install from before Papel automático: 48 columns on a 58 mm
        // printer, put right as Tiquet opens, once
        let mut old = settings::load(&st.conn()).unwrap();
        old.paper_auto = true;
        settings::put(&st.conn(), "settings", &serde_json::to_string(&old).unwrap()).unwrap();
        let r = dispatch(&st, "printers.auto", json!({})).unwrap();
        assert_eq!((r["applied"].as_bool(), r["paper"].as_bool(), r["columns"].as_u64()), (Some(true), Some(true), Some(32)));
        assert_eq!(settings::load(&st.conn()).unwrap().columns, 32);
        assert_eq!(dispatch(&st, "printers.auto", json!({})).unwrap()["applied"], false);
        // and a ticket is laid out 32 characters wide, 16 in big letters
        let id = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"]["id"].clone();
        let lines = dispatch(&st, "tickets.get", json!({ "id": id })).unwrap()["lines"].clone();
        for l in lines.as_array().unwrap().iter().filter(|l| l["t"] == "text") {
            let most = if l["size"] == "big" { 16 } else { 32 };
            assert!(layout::len(l["text"].as_str().unwrap()) <= most, "{l}");
        }
    }

    #[test]
    fn every_print_works_as_a_document_too() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "settings.save", json!({ "printerKind": "document", "printerName": "Oficina" })).unwrap();
        let r = dispatch(&st, "sale.finalize", sale()).unwrap();
        assert_eq!(r["printed"], true);
        let s = settings::load(&st.conn()).unwrap();
        assert_eq!(printer::target(&s), Some(printer::Target::Doc("Oficina".into())));
        let serial = Settings { printer_kind: "serial".into(), printer_com: " com7 ".into(), printer_baud: 7, ..s }.clean();
        assert_eq!(printer::target(&serial), Some(printer::Target::Serial("COM7".into(), 9600)));
    }
    #[test]
    fn a_shop_without_nif_prints_simple_tickets_and_cannot_invoice() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        let args = json!({ "shopName": "Fundas Ya", "shopNif": "", "adminName": "Ana", "password": "123456", "lang": "es" });
        dispatch(&st, "setup", args).unwrap();
        dispatch(&st, "settings.save", json!({ "shopAddress": "Calle Mayor 1", "shopPhone": "600000000", "ticketAddress": false, "ticketCashier": false })).unwrap();
        let r = dispatch(&st, "sale.finalize", json!({ "lines": [{ "name": "Funda", "qty": 1, "unitCents": 900, "vatBp": 2100 }], "payment": { "method": "cash" }, "print": false })).unwrap();
        let t = dispatch(&st, "tickets.get", json!({ "id": r["ticket"]["id"] })).unwrap();
        let text: Vec<String> = t["lines"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str().map(|s| s.trim().to_string())).collect();
        assert!(text.contains(&"TICKET".to_string()), "{text:?}");
        assert!(!text.iter().any(|l| l.contains("FACTURA") || l.contains("NIF") || l.contains("Calle Mayor") || l.contains("atendió")), "{text:?}");
        assert!(text.iter().any(|l| l.contains("600000000")));
        // an invoice made out to a customer needs the shop's own NIF
        let inv = json!({ "lines": [{ "name": "Funda", "qty": 1, "unitCents": 900, "vatBp": 2100 }], "payment": { "method": "cash" }, "print": false,
            "customer": { "name": "Cliente SL", "nif": "B12345674", "address": "" } });
        let err = dispatch(&st, "sale.finalize", inv).unwrap_err();
        assert_eq!(err, "E_SHOP_NIF");
    }

    #[test]
    fn a_full_invoice_comes_out_on_a4_by_itself() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let prints = |ext: &str| std::fs::read_dir(st.data_dir.join("prints")).map(|d| d.filter_map(|f| f.ok()).filter(|f| f.file_name().to_string_lossy().ends_with(ext)).count()).unwrap_or(0);
        let inv = |id: &str| {
            json!({ "lines": [{ "name": "iPhone 15 · IMEI 356789012345678", "qty": 1, "unitCents": 79_900, "vatBp": 2100 }], "payment": { "method": "card" },
                    "customer": { "name": "Acme Telecom SL", "nif": "B12345674", "address": "Rambla Nova 5\n17001 Girona" }, "saleId": id })
        };
        // with no A4 printer it is a receipt, as always
        let r = dispatch(&st, "sale.finalize", inv("a")).unwrap();
        assert_eq!((r["printed"].as_bool(), prints("-A4.pdf"), prints(".bin")), (Some(true), 0, 1));
        // with one, the invoice is a page, and the drawer still opens on the receipt printer
        dispatch(&st, "settings.save", json!({ "invoicePrinter": "Oficina A4" })).unwrap();
        let r = dispatch(&st, "sale.finalize", inv("b")).unwrap();
        assert_eq!((r["printed"].as_bool(), prints("-A4.pdf")), (Some(true), 1));
        let id = r["ticket"]["id"].clone();
        let row = &dispatch(&st, "tickets.list", json!({})).unwrap()[0];
        assert_eq!((row["id"].clone(), row["printed"].as_str()), (id.clone(), Some("printed")));
        // a reprint says COPIA; "ticket" asks for the receipt instead
        dispatch(&st, "tickets.print", json!({ "id": id })).unwrap();
        dispatch(&st, "tickets.print", json!({ "id": id, "format": "ticket" })).unwrap();
        assert_eq!((prints("-A4.pdf"), prints(".bin")), (2, 2));
        // its PDF is the A4 page, kept with the invoices
        let path = PathBuf::from(dispatch(&st, "tickets.pdf", json!({ "id": id })).unwrap()["path"].as_str().unwrap());
        assert!(path.parent().unwrap().ends_with("Facturas") && path.file_name().unwrap().to_string_lossy().starts_with("Factura-"));
        let pdf = std::fs::read(&path).unwrap();
        assert!(pdf.starts_with(b"%PDF") && pdf.windows(8).any(|w| w == b"Acme Tel"));
        // Facturas finds it by customer, NIF, number or amount; plain sales are not there
        let list = |q: &str| dispatch(&st, "invoices.list", json!({ "q": q })).unwrap().as_array().unwrap().len();
        assert_eq!((list(""), list("acme"), list("b12345674"), list("799"), list("nadie")), (2, 2, 2, 2, 0));
        dispatch(&st, "sale.finalize", json!({ "lines": [{ "name": "Funda", "qty": 1, "unitCents": 900, "vatBp": 2100 }], "payment": { "method": "cash" }, "print": false })).unwrap();
        assert_eq!(list(""), 2);
        // and Ajustes tries the A4 printer with a page marked as a test
        let draft = dispatch(&st, "settings.get", json!({})).unwrap();
        dispatch(&st, "printers.test", json!({ "settings": draft, "kind": "a4" })).unwrap();
        assert_eq!(prints("-A4.pdf"), 3);
        dispatch(&st, "settings.save", json!({ "invoicePrinter": "" })).unwrap();
        let draft = dispatch(&st, "settings.get", json!({})).unwrap();
        assert_eq!(dispatch(&st, "printers.test", json!({ "settings": draft, "kind": "a4" })).unwrap_err(), "E_NO_A4_PRINTER");
        // a bill asked for on A4 on a PC with no A4 printer still comes out,
        // as a ticket, and the screen says why
        let bill = |id: &str, printer: Value| {
            json!({ "lines": [{ "name": "Funda", "qty": 1, "unitCents": 900, "vatBp": 2100 }], "payment": { "method": "card" },
                    "bill": true, "format": "a4", "printer": printer, "saleId": id })
        };
        let before = prints(".bin");
        let r = dispatch(&st, "sale.finalize", bill("c", Value::Null)).unwrap();
        assert_eq!((r["printed"].as_bool(), r["printWarning"].as_str(), prints(".bin")), (Some(true), Some("W_A4_AS_TICKET"), before + 1));
        // a printer picked for this one print is enough for the page
        let r = dispatch(&st, "sale.finalize", bill("d", json!({ "name": "Otra A4", "kind": "document" }))).unwrap();
        assert_eq!((r["printWarning"].as_str(), prints("-A4.pdf")), (None, 4));
        // Ajustes shows the A4 bill and the repair receipt with the settings being edited
        let draft = dispatch(&st, "settings.get", json!({})).unwrap();
        let sheets = dispatch(&st, "invoices.preview", json!({ "sample": true, "settings": draft })).unwrap();
        assert!(sheets["sheets"].as_array().is_some_and(|s| !s.is_empty()));
        let slip = dispatch(&st, "repairs.preview", json!({ "sample": true, "settings": draft })).unwrap();
        assert!(slip["resguardo"].as_array().is_some_and(|s| !s.is_empty()));
    }

    #[test]
    fn a_repair_handed_back_prints_a_pickup_receipt() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let terms = dispatch(&st, "settings.get", json!({})).unwrap()["repairTerms"].as_str().unwrap().to_string();
        assert!(terms.contains("no se recoge en 3 meses"), "{terms}");
        let rep = json!({ "customerName": "Juan", "customerPhone": "612345678", "brand": "Apple", "model": "iPhone 13", "fault": "Pantalla rota", "estimateCents": 0, "requestId": "r1", "print": false });
        let r = dispatch(&st, "repairs.create", rep).unwrap();
        let id = r["repair"]["id"].as_i64().unwrap();
        dispatch(&st, "repairs.deliver", json!({ "id": id })).unwrap();
        let before = std::fs::read_dir(st.data_dir.join("prints")).map(|d| d.count()).unwrap_or(0);
        dispatch(&st, "repairs.print", json!({ "id": id, "what": "delivery" })).unwrap();
        let after = std::fs::read_dir(st.data_dir.join("prints")).unwrap().count();
        assert_eq!(after, before + 1);
        let rr = crate::repairs::load(&st.conn(), id).unwrap();
        let s = settings::load(&st.conn()).unwrap();
        let text: Vec<String> = layout::repair_delivery(&rr, &s, false).iter().filter_map(|l| match l { layout::Line::Text { text, .. } => Some(text.clone()), _ => None }).collect();
        assert!(text.iter().any(|l| l.contains("JUSTIFICANTE DE ENTREGA")) && text.iter().any(|l| l.contains("iPhone 13")), "{text:?}");
    }
    #[test]
    fn sales_recharges_and_expenses_add_up_and_a_sale_need_not_print() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "cash.open", json!({ "floatCents": 5000 })).unwrap();
        let charge = |method: &str, print: bool| {
            let args = json!({ "lines": sale()["lines"], "payment": { "method": method }, "print": print });
            dispatch(&st, "sale.finalize", args).unwrap()
        };
        charge("cash", true);
        // not printing is the only difference: it is a numbered sale like any other
        let quiet = charge("card", false);
        assert_eq!(quiet["printed"], false);
        assert!(quiet["ticket"]["number"].as_str().unwrap().starts_with('T'));
        let add = |kind: &str, concept: &str, cents: i64, method: &str| {
            dispatch(&st, "book.add", json!({ "kind": kind, "concept": concept, "cents": cents, "method": method })).unwrap()["entry"]["id"].as_i64().unwrap()
        };
        let recarga = add("recharge", "", 1000, "cash");
        add("expense", "Pantalla", 400, "cash");
        let d = dispatch(&st, "cash.state", json!({})).unwrap();
        assert_eq!((d["rechargeCents"].as_i64(), d["expenseCents"].as_i64()), (Some(1000), Some(400)));
        assert_eq!(d["expectedCents"].as_i64(), Some(5000 + 690 + 1000 - 400));
        let today = tickets::now()[..10].to_string();
        let list = dispatch(&st, "day.list", json!({ "from": today, "to": today })).unwrap();
        let sum = &list["summary"];
        assert_eq!((sum["cashCents"].as_i64(), sum["cardCents"].as_i64(), sum["rechargeCents"].as_i64()), (Some(690), Some(690), Some(1000)));
        assert_eq!((sum["totalCents"].as_i64(), sum["expenseCents"].as_i64()), (Some(2380), Some(400)));
        assert_eq!(sum["netCents"].as_i64(), Some(1980));
        assert_eq!(dispatch(&st, "day.totals", json!({})).unwrap()["totalCents"], 2380);
        let rows = list["rows"].as_array().unwrap();
        let printed: Vec<&str> = rows.iter().filter(|r| r["source"] == "ticket").map(|r| r["printed"].as_str().unwrap()).collect();
        assert_eq!(printed, ["none", "printed"]);
        dispatch(&st, "book.print", json!({ "id": recarga })).unwrap();
        dispatch(&st, "book.delete", json!({ "id": recarga })).unwrap();
        let d = dispatch(&st, "cash.state", json!({})).unwrap();
        assert_eq!(d["expectedCents"].as_i64(), Some(5000 + 690 - 400));
        let seen = dispatch(&st, "day.list", json!({ "from": today, "to": today, "deleted": true })).unwrap();
        assert!(seen["rows"].as_array().unwrap().iter().any(|r| r["id"] == recarga && r["gone"] == true && r["source"] == "recharge"));
        let path = dispatch(&st, "book.export", json!({ "from": today, "to": today })).unwrap()["path"].as_str().unwrap().to_string();
        let csv = std::fs::read_to_string(path).unwrap();
        assert!(csv.contains("Pantalla") && !csv.contains("Recarga;") && csv.contains(";Venta;"));
    }

    #[test]
    fn a_sale_charged_the_wrong_way_is_put_right_on_the_same_ticket() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "cash.open", json!({ "floatCents": 1000 })).unwrap();
        let args = json!({ "lines": sale()["lines"], "payment": { "method": "cash", "tenderedCents": 1000 } });
        let t = dispatch(&st, "sale.finalize", args).unwrap()["ticket"].clone();
        assert_eq!(t["payment"]["changeCents"], 310);
        let r = dispatch(&st, "tickets.payment", json!({ "id": t["id"], "method": "card" })).unwrap()["ticket"].clone();
        // the same ticket: number, time and amount as they were, the money where it belongs
        assert_eq!((&r["number"], &r["issuedAt"], &r["totalCents"]), (&t["number"], &t["issuedAt"], &t["totalCents"]));
        assert_eq!((r["payment"]["method"].as_str(), r["payment"]["changeCents"].as_i64()), (Some("card"), Some(0)));
        assert_eq!((r["paymentChanges"][0]["from"].as_str(), r["paymentChanges"][0]["byName"].as_str()), (Some("cash"), Some("Ana")));
        assert_eq!(dispatch(&st, "cash.state", json!({})).unwrap()["expectedCents"], 1000);
        let sum = dispatch(&st, "day.totals", json!({})).unwrap();
        assert_eq!((sum["cashCents"].as_i64(), sum["cardCents"].as_i64()), (Some(0), Some(690)));
        let lines = dispatch(&st, "tickets.get", json!({ "id": t["id"] })).unwrap()["lines"].to_string();
        assert!(lines.contains("Tarjeta") && !lines.contains("Efectivo"));
        // only through here, and not on a sale that was deleted
        assert!(st.conn().execute("UPDATE tickets SET payment_method = 'bizum'", []).is_err());
        assert!(st.conn().execute("UPDATE tickets SET total_cents = 1", []).is_err());
        assert_eq!(dispatch(&st, "tickets.payment", json!({ "id": t["id"], "method": "oro" })).unwrap_err(), "E_INVALID:method");
        dispatch(&st, "tickets.void", json!({ "id": t["id"] })).unwrap();
        assert_eq!(dispatch(&st, "tickets.payment", json!({ "id": t["id"], "method": "cash" })).unwrap_err(), "E_NOT_FOUND");
    }

    #[test]
    fn a_card_goes_through_a_machine_and_is_put_right_on_it() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        // the second one's money is someone else's; the bank keeps 1,5 % of the first's
        let machines = json!([
            { "id": 1, "name": "BBVA", "card": true, "recharge": false, "takingsBp": 150 },
            { "id": 2, "name": "Prestado", "card": true, "recharge": false, "takingsBp": 10000 },
            { "id": 3, "name": "Recargas", "card": false, "recharge": true, "rechargeExpense": true, "commissionBp": 400 },
        ]);
        let s = dispatch(&st, "settings.save", json!({ "machines": machines, "cardMachine": 2 })).unwrap();
        assert_eq!((s["machines"].as_array().unwrap().len(), s["cardMachine"].as_i64()), (3, Some(2)));
        let charge = |payment: Value| dispatch(&st, "sale.finalize", json!({ "lines": sale()["lines"], "payment": payment, "print": false })).unwrap()["ticket"].clone();
        // the machine asked for, the default one, and none for cash
        let a = charge(json!({ "method": "card", "machine": 1 }));
        let b = charge(json!({ "method": "card" }));
        let c = charge(json!({ "method": "cash", "machine": 1 }));
        assert_eq!((a["payment"]["machine"].as_i64(), b["payment"]["machine"].as_i64(), c["payment"]["machine"].as_i64()), (Some(1), Some(2), None));
        // a machine that takes no cards is not asked to
        assert_eq!(charge(json!({ "method": "card", "machine": 3 }))["payment"]["machine"].as_i64(), Some(2));
        let totals = || dispatch(&st, "day.totals", json!({})).unwrap();
        let sum = totals();
        assert_eq!((sum["cardCents"].as_i64(), sum["machineCostCents"].as_i64()), (Some(2070), Some(10 + 690 + 690)));
        assert_eq!((sum["expenseCents"].as_i64(), sum["netCents"].as_i64()), (Some(1390), Some(2760 - 1390)));
        assert_eq!(sum["machines"][0]["salesCents"], 690);
        assert_eq!((sum["machines"][1]["salesCents"].as_i64(), sum["machines"][1]["count"].as_i64()), (Some(1380), Some(2)));
        // the wrong machine is put right like the wrong payment, and leaves a trace
        let r = dispatch(&st, "tickets.payment", json!({ "id": b["id"], "method": "card", "machine": 1 })).unwrap()["ticket"].clone();
        assert_eq!((r["payment"]["machine"].as_i64(), r["paymentChanges"][0]["fromMachine"].as_i64(), r["paymentChanges"][0]["toMachine"].as_i64()), (Some(1), Some(2), Some(1)));
        assert_eq!(totals()["machineCostCents"].as_i64(), Some(10 + 10 + 690));
        let r = dispatch(&st, "tickets.payment", json!({ "id": b["id"], "method": "cash" })).unwrap()["ticket"].clone();
        assert!(r["payment"]["machine"].is_null());
        assert_eq!(totals()["machineCostCents"].as_i64(), Some(10 + 690));
        // a card back goes through the machine that charged it, and undoes what it added
        let line = a["lines"][0]["id"].clone();
        let back = dispatch(&st, "tickets.refund", json!({ "id": a["id"], "lines": [{ "lineId": line, "qty": 1 }], "method": "card", "print": false })).unwrap()["ticket"].clone();
        assert_eq!(back["payment"]["machine"].as_i64(), Some(1));
        assert_eq!(totals()["machineCostCents"].as_i64(), Some(690));
        // only through here
        assert!(st.conn().execute("UPDATE tickets SET machine_id = 2 WHERE id = ?1", [a["id"].as_i64()]).is_err());
        assert!(st.conn().execute("UPDATE tickets SET machine_cost_cents = 0 WHERE id = ?1", [a["id"].as_i64()]).is_err());
        // the printed summary and the file for the gestor tell them apart
        let today = tickets::now()[..10].to_string();
        let path = dispatch(&st, "book.export", json!({ "from": today, "to": today })).unwrap()["path"].as_str().unwrap().to_string();
        let csv = std::fs::read_to_string(path).unwrap();
        assert!(csv.contains(";Máquina;") && csv.contains(";Tarjeta;Prestado;") && csv.contains(";Tarjeta;BBVA;"), "{csv}");
        let conn = st.conn();
        let s = settings::load(&conn).unwrap();
        let range = reports::Range { from: today.clone(), to: today };
        let day = book::summary(&book::rows(&conn, &range, false, false).unwrap());
        let sum = reports::summary(&conn, &range).unwrap();
        let paper = layout::plain(&layout::summary(&sum, &day, &range.from, &range.to, &s, "Ana"), 32);
        assert!(paper.contains("BBVA (2)") && paper.contains("Prestado (1)"), "{paper}");
    }

    #[test]
    fn recharges_print_a_slip_if_the_shop_wants_and_a_failure_loses_nothing() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let jobs = |st: &AppState| st.data_dir.join("prints").read_dir().map_or(0, |d| d.count());
        let add = || dispatch(&st, "book.add", json!({ "kind": "recharge", "cents": 1000, "method": "cash" })).unwrap();
        dispatch(&st, "settings.save", json!({ "drawer": "never" })).unwrap();
        assert!(add()["printError"].is_null());
        assert_eq!(jobs(&st), 0);
        dispatch(&st, "settings.save", json!({ "rechargePrint": true })).unwrap();
        assert!(add()["printError"].is_null());
        assert_eq!(jobs(&st), 1);
        // with no printer the recharge is saved and nobody is bothered
        dispatch(&st, "settings.save", json!({ "printerName": "" })).unwrap();
        assert!(add()["printError"].is_null());
        let today = tickets::now()[..10].to_string();
        let list = dispatch(&st, "day.list", json!({ "from": today, "to": today })).unwrap();
        assert_eq!(list["summary"]["rechargeCount"], 3);
    }

    #[test]
    fn cashiers_give_returns_only_if_the_shop_lets_them() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let jordi = dispatch(&st, "users.save", json!({ "name": "Jordi", "role": "cashier", "password": "4321" })).unwrap();
        let t = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"].clone();
        let args = json!({ "id": t["id"], "lines": [{ "lineId": t["lines"][0]["id"], "qty": 1 }], "method": "cash" });
        dispatch(&st, "logout", json!({})).unwrap();
        dispatch(&st, "login", json!({ "userId": jordi["id"], "password": "4321" })).unwrap();
        assert_eq!(dispatch(&st, "tickets.refund", args.clone()).unwrap_err(), "E_FORBIDDEN");
        dispatch(&st, "logout", json!({})).unwrap();
        dispatch(&st, "login", json!({ "userId": 1, "password": "123456" })).unwrap();
        dispatch(&st, "settings.save", json!({ "staffRefund": true })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();
        dispatch(&st, "login", json!({ "userId": jordi["id"], "password": "4321" })).unwrap();
        let r = dispatch(&st, "tickets.refund", args).unwrap();
        assert_eq!((r["ticket"]["totalCents"].as_i64(), r["ticket"]["userName"].as_str()), (Some(-690), Some("Jordi")));
    }

    #[test]
    fn a_sale_with_the_wrong_items_is_replaced_in_one_step() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let old = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"].clone();
        let new_lines = json!([{ "name": "Cable", "qty": 2, "unitCents": 690, "vatBp": 2100 }]);
        let args = json!({ "lines": new_lines, "payment": { "method": "card" }, "replaces": old["id"], "print": false });
        let new = dispatch(&st, "sale.finalize", args).unwrap()["ticket"].clone();
        assert_ne!(new["number"], old["number"]);
        let gone = dispatch(&st, "tickets.get", json!({ "id": old["id"] })).unwrap()["ticket"].clone();
        assert_eq!(gone["voidReason"].as_str().unwrap(), format!("Corregida en {}", new["number"].as_str().unwrap()));
        let sum = dispatch(&st, "day.totals", json!({})).unwrap();
        assert_eq!((sum["totalCents"].as_i64(), sum["saleCount"].as_i64()), (Some(1380), Some(1)));
        // a sale that cannot be corrected leaves everything as it was
        let args = json!({ "lines": new_lines, "payment": { "method": "cash" }, "replaces": old["id"] });
        assert!(dispatch(&st, "sale.finalize", args).is_err());
        assert_eq!(dispatch(&st, "day.totals", json!({})).unwrap()["totalCents"], 1380);
    }

    #[test]
    fn who_was_signed_in_carries_on_after_an_update() {
        let dir = std::env::temp_dir().join(format!("tiquet-resume-{}-{}", std::process::id(), tickets::now().replace(':', "")));
        let args = json!({ "shopName": "Tienda", "shopNif": "B12345674", "adminName": "Ana", "password": "123456", "samples": false, "lang": "es" });
        {
            let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
            dispatch(&st, "setup", args).unwrap();
            dispatch(&st, "session.keep", json!({})).unwrap();
        }
        let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
        assert_eq!(dispatch(&st, "bootstrap", json!({})).unwrap()["session"]["name"], "Ana");
        assert!(settings::get(&st.conn(), RESUME).unwrap().is_none());
        // once only, and never from long ago
        let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
        assert!(dispatch(&st, "bootstrap", json!({})).unwrap()["session"].is_null());
        settings::put(&st.conn(), RESUME, r#"{"id":1,"at":"2026-01-01T10:00:00"}"#).unwrap();
        let st = AppState::open(&dir, PrintSink::Dir(dir.join("prints"))).unwrap();
        assert!(dispatch(&st, "bootstrap", json!({})).unwrap()["session"].is_null());
    }

    #[test]
    fn a_whole_day_goes_from_every_total_and_stays_on_record() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let first = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"]["id"].as_i64().unwrap();
        dispatch(&st, "sale.finalize", sale()).unwrap();
        dispatch(&st, "book.add", json!({ "kind": "expense", "concept": "Pantalla", "cents": 400 })).unwrap();
        dispatch(&st, "book.add", json!({ "kind": "recharge", "cents": 1000 })).unwrap();
        let today = tickets::now()[..10].to_string();
        // only the expenses first: the sales and the recharge stay
        let gone = dispatch(&st, "day.delete", json!({ "date": today, "what": "expenses" })).unwrap();
        assert_eq!((gone["tickets"].as_i64(), gone["entries"].as_i64()), (Some(0), Some(1)));
        assert_eq!(dispatch(&st, "day.totals", json!({})).unwrap()["totalCents"], 690 * 2 + 1000);
        let gone = dispatch(&st, "day.delete", json!({ "date": today })).unwrap();
        assert_eq!((gone["tickets"].as_i64(), gone["entries"].as_i64(), gone["kept"].as_i64()), (Some(2), Some(1), Some(0)));
        let sum = dispatch(&st, "day.totals", json!({})).unwrap();
        assert_eq!((sum["totalCents"].as_i64(), sum["expenseCents"].as_i64()), (Some(0), Some(0)));
        // everything is still there for the owner, with who deleted it
        let seen = dispatch(&st, "day.list", json!({ "from": today, "to": today, "deleted": true })).unwrap();
        let rows = seen["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r["gone"] == true && r["deletedBy"] == "Ana"));
        assert_eq!(dispatch(&st, "day.list", json!({ "from": today, "to": today })).unwrap()["rows"].as_array().unwrap().len(), 0);
        // and the numbers were never freed: the next sale carries on after them
        let next = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"]["id"].as_i64().unwrap();
        assert!(next > first + 1);
        assert_eq!(dispatch(&st, "tickets.void", json!({ "id": next })).unwrap()["ticket"]["voidReason"], "Borrado por Ana");
        assert_eq!(dispatch(&st, "day.delete", json!({ "date": "no es una fecha" })).unwrap_err(), "E_INVALID:range");
    }

    #[test]
    fn a_cashier_deletes_only_what_they_sold_today_and_never_a_day() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        let admins = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"]["id"].as_i64().unwrap();
        dispatch(&st, "users.save", json!({ "name": "Eva", "role": "cashier", "password": "1234", "active": true })).unwrap();
        dispatch(&st, "logout", json!({})).unwrap();
        let users = dispatch(&st, "bootstrap", json!({})).unwrap()["users"].clone();
        let eva = users.as_array().unwrap().iter().find(|u| u["name"] == "Eva").unwrap()["id"].as_i64().unwrap();
        dispatch(&st, "login", json!({ "userId": eva, "password": "1234" })).unwrap();
        let hers = dispatch(&st, "sale.finalize", sale()).unwrap()["ticket"]["id"].as_i64().unwrap();
        assert_eq!(dispatch(&st, "tickets.void", json!({ "id": admins })).unwrap_err(), "E_FORBIDDEN");
        assert_eq!(dispatch(&st, "tickets.void", json!({ "id": hers })).unwrap()["ticket"]["voidedBy"], "Eva");
        let today = tickets::now()[..10].to_string();
        assert_eq!(dispatch(&st, "day.delete", json!({ "date": today })).unwrap_err(), "E_FORBIDDEN");
    }

    #[test]
    fn optional_customer_separate_bill_company_and_repair_fields() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(
            &st,
            "settings.save",
            json!({
                "shopName": "Tienda Frontal",
                "shopLegalName": "Tienda Frontal SL",
                "shopNif": "B12345674",
                "billCompanyName": "Facturacion Central",
                "billLegalName": "Facturacion Central SL",
                "billNif": "A12345674",
                "billAddress": "Calle Mayor 2",
                "billPhone": "900111222",
                "billEmail": "facturas@example.com",
                "repairPasscodeOnReceipt": false
            }),
        )
        .unwrap();

        // Optional customer info without NIF keeps T series (simplified) and prints phone/email
        let sold = dispatch(
            &st,
            "sale.finalize",
            json!({
                "saleId": "opt-cust-1",
                "lines": [{ "name": "Funda", "qty": 1, "unitCents": 1200, "vatBp": 2100 }],
                "payment": { "method": "cash", "tenderedCents": 2000 },
                "customer": { "name": "Lucia", "phone": "611222333", "email": "lucia@example.com" },
                "print": false
            }),
        )
        .unwrap();
        let tid = sold["ticket"]["id"].as_i64().unwrap();
        assert!(sold["ticket"]["number"].as_str().unwrap().starts_with("T2"));
        assert_eq!(sold["ticket"]["customer"]["phone"], "611222333");

        // Counter ticket preview keeps shop name; bill preview uses separate billing company
        let got_t = dispatch(&st, "tickets.get", json!({ "id": tid })).unwrap();
        let t_txt: Vec<_> = got_t["lines"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect();
        assert!(t_txt.iter().any(|t| t.contains("Tienda Frontal")));
        assert!(t_txt.iter().any(|t| t.contains("611222333")));
        assert!(!t_txt.iter().any(|t| t.contains("Facturacion Central")));

        let bill_prev = dispatch(
            &st,
            "sale.preview",
            json!({
                "lines": [{ "name": "Funda", "qty": 1, "unitCents": 1200, "vatBp": 2100 }],
                "bill": true
            }),
        )
        .unwrap();
        let bill_txt: Vec<_> = bill_prev["lines"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect();
        assert!(bill_txt.iter().any(|t| t.contains("Facturacion Central")));

        // Repairs store optional DNI, passcode and approxDelivery; passcode visibility follows setting
        let rep = dispatch(
            &st,
            "repairs.create",
            json!({
                "customerName": "Mario",
                "customerPhone": "699000111",
                "customerDni": "12345678Z",
                "brand": "Samsung",
                "model": "S24",
                "fault": "Pantalla",
                "passcode": "9876",
                "approxDelivery": "Mañana 18:00",
                "estimateCents": 6500,
                "print": false
            }),
        )
        .unwrap();
        let rid = rep["repair"]["id"].as_i64().unwrap();
        assert_eq!(rep["repair"]["customerDni"], "12345678Z");
        assert_eq!(rep["repair"]["passcode"], "9876");
        assert_eq!(rep["repair"]["approxDelivery"], "Mañana 18:00");

        let got_r = dispatch(&st, "repairs.get", json!({ "id": rid })).unwrap();
        let slip_txt: String = got_r["slip"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect::<Vec<_>>().join("\n");
        assert!(slip_txt.contains("9876") && slip_txt.contains("Mañana 18:00"));
        let hide_txt: String = got_r["resguardo"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect::<Vec<_>>().join("\n");
        assert!(hide_txt.contains("12345678Z") && hide_txt.contains("IVA incluido") && !hide_txt.contains("9876"));

        dispatch(&st, "settings.save", json!({ "repairPasscodeOnReceipt": true })).unwrap();
        let got_r2 = dispatch(&st, "repairs.get", json!({ "id": rid })).unwrap();
        let show_txt: String = got_r2["resguardo"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect::<Vec<_>>().join("\n");
        assert!(show_txt.contains("9876"));

        // Bill identity "both" shows billing company AND shop name + tagline + header note + legalBottom
        dispatch(
            &st,
            "settings.save",
            json!({
                "shopTagline": "Telefonía e informática",
                "ticketHeaderNote": "Horario L-S 10 a 20h",
                "ticketLegalBottom": true,
                "billIdentityMode": "both"
            }),
        )
        .unwrap();
        let both_prev = dispatch(
            &st,
            "sale.preview",
            json!({
                "lines": [{ "name": "Funda", "qty": 1, "unitCents": 1200, "vatBp": 2100 }],
                "bill": true
            }),
        )
        .unwrap();
        let both_txt: String = both_prev["lines"].as_array().unwrap().iter().filter_map(|l| l["text"].as_str()).collect::<Vec<_>>().join("\n");
        assert!(both_txt.contains("Facturacion Central"));
        assert!(both_txt.contains("Tienda Frontal"));
        assert!(both_txt.contains("Telefonía e informática"));
        assert!(both_txt.contains("Horario L-S 10 a 20h"));

        // Optional customer info without NIF must stay a counter ticket: not in invoices.list,
        // not marked invoice in day.list, and not routed to A4 printer when printing!
        dispatch(&st, "settings.save", json!({ "invoicePrinter": "HP Oficina", "invoiceFormat": "a4" })).unwrap();
        let inv_list = dispatch(&st, "invoices.list", json!({})).unwrap();
        assert!(!inv_list.as_array().unwrap().iter().any(|r| r["id"] == tid));
        let today = tickets::now()[..10].to_string();
        let day_list = dispatch(&st, "day.list", json!({ "from": today, "to": today })).unwrap();
        let opt_row = day_list["rows"].as_array().unwrap().iter().find(|r| r["id"] == tid).unwrap();
        assert_eq!(opt_row["invoice"], false);
        // Printing the optional-customer counter ticket writes a thermal .bin, NOT an A4 .pdf
        dispatch(&st, "tickets.print", json!({ "id": tid })).unwrap();
        let prints_dir = match &st.sink {
            PrintSink::Dir(d) => d.clone(),
            PrintSink::Spooler => unreachable!(),
        };
        let files: Vec<String> = std::fs::read_dir(&prints_dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(files.iter().any(|f| f.ends_with(".bin")) && !files.iter().any(|f| f.ends_with("-A4.pdf")), "{files:?}");

        // A4 invoice preview includes headerNote and respects ticketLegalBottom
        let a4_prev = dispatch(&st, "invoices.preview", json!({ "sample": true })).unwrap();
        let a4_json = a4_prev["sheets"].to_string();
        assert!(a4_json.contains("Horario L-S 10 a 20h"));
    }

    #[test]
    fn reports_preview_print_and_pdf_adapt_automatically() {
        let st = state(|d| PrintSink::Dir(d.join("prints")));
        setup(&st);
        dispatch(&st, "sale.finalize", sale()).unwrap();
        let today = tickets::now()[..10].to_string();
        // With a receipt printer configured, auto picks ticket
        let p_auto_tk = dispatch(&st, "reports.preview", json!({ "from": today, "to": today, "format": "auto", "detail": true })).unwrap();
        assert_eq!(p_auto_tk["format"], "ticket");
        assert!(p_auto_tk["lines"].as_array().unwrap().len() > 5);
        assert_eq!(p_auto_tk["count"], 1);
        // With no printer configured, auto picks A4 for preview/pdf
        dispatch(&st, "settings.save", json!({ "printerName": "", "invoicePrinter": "" })).unwrap();
        let p_auto = dispatch(&st, "reports.preview", json!({ "from": today, "to": today, "format": "auto", "detail": true })).unwrap();
        assert_eq!(p_auto["format"], "a4");
        assert!(!p_auto["sheets"].as_array().unwrap().is_empty());
        assert_eq!(p_auto["count"], 1);
        // With an A4 printer configured, auto picks A4
        dispatch(&st, "settings.save", json!({ "printerName": "POS-80", "invoicePrinter": "HP LaserJet" })).unwrap();
        let p_auto_a4 = dispatch(&st, "reports.preview", json!({ "from": today, "to": today, "format": "auto", "detail": true })).unwrap();
        assert_eq!(p_auto_a4["format"], "a4");
        // Print A4 writes an A4 pdf; print ticket writes a .bin
        let pr_a4 = dispatch(&st, "reports.print", json!({ "from": today, "to": today, "format": "a4", "detail": true })).unwrap();
        assert_eq!(pr_a4["format"], "a4");
        let pr_tk = dispatch(&st, "reports.print", json!({ "from": today, "to": today, "format": "ticket", "detail": true })).unwrap();
        assert_eq!(pr_tk["format"], "ticket");
        // PDF export writes a valid PDF file
        let pdf_a4 = dispatch(&st, "reports.pdf", json!({ "from": today, "to": today, "format": "a4", "detail": true })).unwrap();
        let path_a4 = PathBuf::from(pdf_a4["path"].as_str().unwrap());
        assert!(std::fs::read(&path_a4).unwrap().starts_with(b"%PDF-"));
        let _ = std::fs::remove_file(&path_a4);
        let pdf_tk = dispatch(&st, "reports.pdf", json!({ "from": today, "to": today, "format": "ticket", "detail": true })).unwrap();
        let path_tk = PathBuf::from(pdf_tk["path"].as_str().unwrap());
        assert!(std::fs::read(&path_tk).unwrap().starts_with(b"%PDF-"));
        let _ = std::fs::remove_file(&path_tk);
    }
}
