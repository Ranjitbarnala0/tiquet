// Tiquet updates itself from its GitHub releases. latest.json names the newest
// version and carries the installer's signature, which has to match the
// public key built into this copy. The installer comes down in the background
// and waits here until the till is free; on Windows it then runs silently
// (/S), closes Tiquet and starts the new version with the same arguments.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};

use crate::log;

const UPDATES_DIR: &str = "updates";
const PENDING_EXE: &str = "pending.exe";
const PENDING_META: &str = "pending.json";

fn updates_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(UPDATES_DIR)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn clear_pending(data_dir: &Path) {
    let dir = updates_dir(data_dir);
    let _ = fs::remove_file(dir.join(PENDING_EXE));
    let _ = fs::remove_file(dir.join(PENDING_META));
}

fn save_pending(data_dir: &Path, version: &str, bytes: &[u8]) {
    let dir = updates_dir(data_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let tmp = dir.join("pending.tmp");
    if fs::write(&tmp, bytes).is_err() {
        return;
    }
    if fs::rename(&tmp, dir.join(PENDING_EXE)).is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    let meta = json!({ "version": version, "sha256": sha256_hex(bytes) }).to_string();
    let _ = fs::write(dir.join(PENDING_META), meta);
}

// A verified installer already saved to disk from a previous session so
// restarting Tiquet installs immediately without re-downloading.
pub fn pending(data_dir: &Path) -> Value {
    let dir = updates_dir(data_dir);
    let (exe, meta_path) = (dir.join(PENDING_EXE), dir.join(PENDING_META));
    let Ok(raw) = fs::read_to_string(&meta_path) else {
        return Value::Null;
    };
    let Ok(meta) = serde_json::from_str::<Value>(&raw) else {
        clear_pending(data_dir);
        return Value::Null;
    };
    let Some(version) = meta["version"].as_str().filter(|v| !v.trim().is_empty()) else {
        clear_pending(data_dir);
        return Value::Null;
    };
    if !crate::license::older(env!("CARGO_PKG_VERSION"), version) || !exe.is_file() {
        clear_pending(data_dir);
        return Value::Null;
    }
    json!({ "version": version })
}

#[cfg(windows)]
fn run_cached_installer(exe: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(exe)
        .arg("/S")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(fail)
}

#[cfg(not(windows))]
fn run_cached_installer(_exe: &Path) -> Result<(), String> {
    Err(fail("cached installer requires Windows"))
}

// an installer already downloaded and checked, ready to run
static READY: Mutex<Option<(Update, Vec<u8>)>> = Mutex::new(None);
// why asking GitHub last failed: a till with no internet says so once in its
// log, not every quarter of an hour
static FAILED: Mutex<String> = Mutex::new(String::new());

fn fail(e: impl std::fmt::Display) -> String {
    format!("E_UPDATE:{e}")
}

// TIQUET_UPDATE_URL asks another server instead, for testing; what it offers
// still has to carry this copy's signature
fn updater(app: &AppHandle, wait: Duration) -> Result<Updater, String> {
    let mut b = app.updater_builder().timeout(wait);
    if let Some(url) = std::env::var("TIQUET_UPDATE_URL").ok().filter(|u| !u.is_empty()) {
        b = b.endpoints(vec![url.parse().map_err(fail)?]).map_err(fail)?;
    }
    b.build().map_err(fail)
}

pub async fn check(app: &AppHandle) -> Result<Value, String> {
    let found = updater(app, Duration::from_secs(30))?.check().await.map_err(|e| {
        let e = e.to_string();
        let mut failed = FAILED.lock().unwrap_or_else(|e| e.into_inner());
        if *failed != e {
            log::warn(format!("update check failed: {e}"));
            failed.clone_from(&e);
        }
        fail(e)
    })?;
    FAILED.lock().unwrap_or_else(|e| e.into_inner()).clear();
    Ok(match found {
        Some(u) => json!({ "version": u.version, "notes": u.body }),
        None => Value::Null,
    })
}

async fn download(app: &AppHandle, u: &Update) -> Result<Vec<u8>, String> {
    log::info(format!("downloading Tiquet {}", u.version));
    let (h, mut got) = (app.clone(), 0u64);
    u.download(
        move |n, total| {
            got += n as u64;
            let _ = h.emit("tiquet://update", json!({ "got": got, "total": total }));
        },
        || {},
    )
    .await
    .map_err(|e| {
        log::error(format!("update {} not downloaded: {e}", u.version));
        fail(e)
    })
}

fn ready() -> std::sync::MutexGuard<'static, Option<(Update, Vec<u8>)>> {
    READY.lock().unwrap_or_else(|e| e.into_inner())
}

// Brings the newest version down, signature checked, without touching the
// till: `install` then only has to run it. Null when there is nothing newer.
pub async fn fetch(app: &AppHandle, data_dir: Option<&Path>) -> Result<Value, String> {
    let Some(u) = updater(app, Duration::from_secs(600))?.check().await.map_err(fail)? else {
        if let Some(dir) = data_dir {
            clear_pending(dir);
        }
        return Ok(Value::Null);
    };
    let have = ready().as_ref().is_some_and(|(r, _)| r.version == u.version);
    if !have {
        let bytes = download(app, &u).await?;
        if let Some(dir) = data_dir {
            save_pending(dir, &u.version, &bytes);
        }
        *ready() = Some((u.clone(), bytes));
    }
    Ok(json!({ "version": u.version }))
}

// Null when there is nothing newer. Otherwise it only comes back with an
// error: an update that installs ends this process.
pub async fn install(app: &AppHandle, data_dir: Option<&Path>) -> Result<Value, String> {
    let waiting = ready().take();
    if let Some((u, bytes)) = waiting {
        log::info(format!("installing Tiquet {}", u.version));
        let _ = tauri::async_runtime::spawn_blocking(|| crate::lan::pause(Duration::from_secs(8))).await;
        if let Some(dir) = data_dir {
            clear_pending(dir);
        }
        u.install(bytes).map_err(|e| {
            log::error(format!("update {} not installed: {e}", u.version));
            fail(e)
        })?;
        app.restart()
    }
    if let Some(dir) = data_dir {
        let p = pending(dir);
        if let Some(version) = p["version"].as_str() {
            let exe = updates_dir(dir).join(PENDING_EXE);
            let meta_raw = fs::read_to_string(updates_dir(dir).join(PENDING_META)).unwrap_or_default();
            let expected_hash = serde_json::from_str::<Value>(&meta_raw)
                .ok()
                .and_then(|v| v["sha256"].as_str().map(str::to_string));
            let ok_hash = expected_hash
                .and_then(|h| fs::read(&exe).ok().map(|b| sha256_hex(&b) == h))
                .unwrap_or(false);
            if ok_hash {
                log::info(format!("installing cached Tiquet {version}"));
                let _ = tauri::async_runtime::spawn_blocking(|| crate::lan::pause(Duration::from_secs(8))).await;
                if let Err(e) = run_cached_installer(&exe) {
                    log::error(format!("cached update {version} failed: {e}"));
                    clear_pending(dir);
                    return Err(e);
                }
                std::process::exit(0);
            }
            clear_pending(dir);
        }
    }
    let Some(u) = updater(app, Duration::from_secs(600))?.check().await.map_err(fail)? else {
        return Ok(Value::Null);
    };
    let bytes = download(app, &u).await?;
    log::info(format!("installing Tiquet {}", u.version));
    // The installer is in hand and Tiquet is about to end: the requests of
    // the shop's other PCs that are on their way are answered first, and new
    // ones refused, which a PC retries safely.
    let _ = tauri::async_runtime::spawn_blocking(|| crate::lan::pause(Duration::from_secs(8))).await;
    u.install(bytes).map_err(|e| {
        log::error(format!("update {} not installed: {e}", u.version));
        fail(e)
    })?;
    // Windows never gets here: the installer has closed Tiquet and starts it again
    app.restart()
}

// --selftest with TIQUET_UPDATE_URL installs what that server offers before
// it reports, so the whole update can be tried on a PC without a window
pub fn testing() -> bool {
    std::env::args().any(|a| a == "--selftest") && std::env::var_os("TIQUET_UPDATE_URL").is_some()
}
