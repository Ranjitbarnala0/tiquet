use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_autostart::ManagerExt;

use crate::state::{AppState, PrintSink};
use crate::{aeat, api, backup, lan, log, os, paths, settings, update};

// set once the window is on screen; a failure before that gets a message box
// instead of a till that silently never opens
static UP: AtomicBool = AtomicBool::new(false);

struct Shell {
    // replaced when the failure screen retries or restores a backup
    core: RwLock<Result<AppState, String>>,
    data_dir: Option<PathBuf>,
    // --selftest or --check: where to write the report before exiting
    report: Option<PathBuf>,
    shown: AtomicBool,
    // Ajustes has changes not saved yet: closing the window asks first
    dirty: AtomicBool,
}

impl Shell {
    fn core(&self) -> RwLockReadGuard<'_, Result<AppState, String>> {
        self.core.read().unwrap_or_else(|e| e.into_inner())
    }

    fn reopen(&self) -> Result<(), String> {
        let dir = self.data_dir.as_deref().ok_or("E_DATA_DIR")?;
        let core = open(dir);
        if core.is_ok() && self.report.is_none() {
            aeat::start(dir.join("tiquet.db"));
        }
        let res = core.as_ref().map(|_| ()).map_err(|e| e.clone());
        *self.core.write().unwrap_or_else(|e| e.into_inner()) = core;
        if res.is_ok() && self.report.is_none() {
            if let Ok(c) = &*self.core() {
                lan::resume_sharing(c);
            }
        }
        res
    }
}

// the shop's other PCs reach the data through whatever core is open now
struct Host(AppHandle);

impl lan::Host for Host {
    fn with(&self, f: &mut dyn FnMut(&AppState)) -> bool {
        let Some(shell) = self.0.try_state::<Shell>() else { return false };
        let core = shell.core();
        match &*core {
            Ok(st) => {
                f(st);
                true
            }
            Err(_) => false,
        }
    }
}

fn open(dir: &Path) -> Result<AppState, String> {
    AppState::open(dir, PrintSink::Spooler)
        .map(|mut st| {
            st.desktop = true;
            st
        })
        .map_err(|e| e.0)
}

// The window starts hidden and is shown once the UI has rendered, so there
// is no white flash. `--selftest <file>` and `--check <file>` never show it:
// the UI boots, talks to the core, a report is written to <file> and the
// process exits. --selftest uses a throwaway database; --check opens the real
// one (moving and upgrading it like a normal start) and says what it found.
// Every call runs on a blocking thread: database and printer work must not
// stall the async runtime that drives the window.
#[tauri::command]
async fn call(app: AppHandle, cmd: String, mut args: Value) -> Result<Value, String> {
    match cmd.as_str() {
        // anyone at the till may update, and so may the failure screen
        "app.update.check" => return update::check(&app).await,
        "app.update.pending" => {
            let shell = app.state::<Shell>();
            return Ok(shell.data_dir.as_deref().map(update::pending).unwrap_or(Value::Null));
        }
        "app.update.fetch" => {
            let dir = app.state::<Shell>().data_dir.clone();
            return update::fetch(&app, dir.as_deref()).await;
        }
        "app.update.install" => {
            let dir = app.state::<Shell>().data_dir.clone();
            let out = update::install(&app, dir.as_deref()).await;
            // Still here: nothing was installed. If the shop's other PCs had
            // been asked to wait for it, they are answered again; the port
            // may take a moment to come free.
            let handle = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || {
                let Some(shell) = handle.try_state::<Shell>() else { return };
                for _ in 0..6 {
                    if !lan::paused() {
                        break;
                    }
                    if let Ok(c) = &*shell.core() {
                        lan::resume_sharing(c);
                    }
                    if lan::paused() {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                }
            })
            .await;
            return out;
        }
        "app.ready" if update::testing() => {
            let dir = app.state::<Shell>().data_dir.clone();
            if let Err(e) = update::install(&app, dir.as_deref()).await {
                args["ok"] = json!(false);
                args["update"] = json!(e);
            }
        }
        _ => {}
    }
    tauri::async_runtime::spawn_blocking(move || handle(&app, &cmd, args))
        .await
        .map_err(|e| format!("E_INTERNAL:{e}"))?
}

fn handle(app: &AppHandle, cmd: &str, args: Value) -> Result<Value, String> {
    let shell = app.state::<Shell>();
    match cmd {
        "app.ready" => {
            if let Some(out) = &shell.report {
                let core = shell.core();
                let db = core.as_ref().ok().map(|c| c.health());
                let report = json!({
                    "ok": core.is_ok() && args.get("ok").and_then(Value::as_bool).unwrap_or(false),
                    "ui": args,
                    "core": core.as_ref().err(),
                    // the version the installer and the updater go by
                    "version": app.package_info().version.to_string(),
                    "dataDir": shell.data_dir,
                    "db": db,
                });
                let _ = std::fs::write(out, report.to_string());
                app.exit(0);
            } else {
                show(app, &shell);
            }
            Ok(Value::Null)
        }
        // the UI must be able to report its own crash even when the database
        // could not be opened
        "log.client" => {
            api::client_log(&args);
            Ok(Value::Null)
        }
        // what the failure screen needs when the database will not open
        "app.info" => {
            let dir = shell.data_dir.as_ref().map(|d| d.to_string_lossy().into_owned());
            Ok(json!({
                "dataDir": dir,
                "logPath": log::path().map(|p| p.to_string_lossy().into_owned()),
                "version": env!("CARGO_PKG_VERSION"),
                "backups": backup::list(&[backup::default_dir()]),
            }))
        }
        "app.retry" => shell.reopen().map(|_| Value::Null),
        "app.dirty" => {
            shell.dirty.store(args.get("dirty").and_then(Value::as_bool).unwrap_or(false), Ordering::SeqCst);
            Ok(Value::Null)
        }
        // the cashier chose to close without saving
        "app.exit" => {
            app.exit(0);
            Ok(Value::Null)
        }
        // Pantalla completa and the header button; Esc never leaves it
        "app.fullscreen" => {
            let w = app.get_webview_window("main").ok_or("E_INTERNAL:window")?;
            if let Some(on) = args.get("on").and_then(Value::as_bool) {
                w.set_fullscreen(on).map_err(|e| format!("E_INTERNAL:{e}"))?;
            }
            Ok(json!({ "on": w.is_fullscreen().unwrap_or(false) }))
        }
        "app.restore" if shell.core().is_err() => {
            let dir = shell.data_dir.clone().ok_or("E_DATA_DIR")?;
            let path = PathBuf::from(args.get("path").and_then(Value::as_str).unwrap_or_default());
            let file = backup::allowed(&path, &[backup::default_dir()]).map_err(|e| e.0)?;
            backup::restore_offline(&file, &dir).map_err(|e| e.0)?;
            shell.reopen().map(|_| Value::Null)
        }
        "app.reveal" if shell.core().is_err() => {
            if let Some(dir) = &shell.data_dir {
                os::reveal(dir);
            }
            Ok(Value::Null)
        }
        _ => match &*shell.core() {
            Ok(core) => {
                let out = api::dispatch(core, cmd, args);
                if let (true, Ok(saved)) = (cmd == "settings.save" && shell.report.is_none(), &out) {
                    startup(app, saved.get("autostart").and_then(Value::as_bool).unwrap_or(false));
                }
                out
            }
            Err(e) => Err(if e.starts_with("E_") { e.clone() } else { format!("E_DB:{e}") }),
        },
    }
}

// Abrir Tiquet al encender el ordenador: an entry in Windows' start-up list
// for this user, made or removed to match the setting
fn startup(app: &AppHandle, on: bool) {
    let auto = app.autolaunch();
    if auto.is_enabled().ok() == Some(on) {
        return;
    }
    match if on { auto.enable() } else { auto.disable() } {
        Ok(()) => log::info(format!("start with Windows {}", if on { "on" } else { "off" })),
        Err(e) => log::warn(format!("start with Windows not changed: {e}")),
    }
}

// each start brings the start-up list and the window in line with the
// settings, which a restored backup may have changed
fn prefs(app: &AppHandle, core: &AppState) {
    let Ok(s) = settings::load(&core.conn()) else { return };
    startup(app, s.autostart);
    if s.fullscreen {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_fullscreen(true);
        }
    }
}

fn show(app: &AppHandle, shell: &Shell) {
    if shell.shown.swap(true, Ordering::SeqCst) {
        return;
    }
    UP.store(true, Ordering::SeqCst);
    // --no-window: the whole app runs with its window hidden, so an update
    // can be tried for real on a PC someone is working at
    if !std::env::args().any(|a| a == "--no-window") {
        focus(app);
    }
}

fn focus(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn arg(name: &str) -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).map(PathBuf::from)
}

// F5, Ctrl+P, Ctrl+F, Ctrl+S, Alt+Left and the other browser shortcuts would
// reload, print or save the till's page; WebView2 can switch them all off
#[cfg(windows)]
fn disable_browser_keys(app: &tauri::App) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
    use windows_core::Interface;

    if let Some(w) = app.get_webview_window("main") {
        let _ = w.with_webview(|wv| unsafe {
            let settings = wv.controller().CoreWebView2().and_then(|c| c.Settings());
            if let Ok(s) = settings.and_then(|s| s.cast::<ICoreWebView2Settings3>()) {
                let _ = s.SetAreBrowserAcceleratorKeysEnabled(false);
            }
        });
    }
}

pub fn run() {
    let selftest = arg("--selftest");
    let report = selftest.clone().or_else(|| arg("--check"));
    let testing = report.is_some();
    // the test modes get a browser profile of their own, so they never clash
    // with a Tiquet that is already open on this PC
    if testing {
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", std::env::temp_dir().join("tiquet-test-webview"));
    }
    // --data <folder>: another set of data, to try an update without the real one
    let other_data = arg("--data");
    let data_dir = match (&selftest, &other_data) {
        (Some(_), _) => {
            let dir = std::env::temp_dir().join("tiquet-selftest");
            let _ = std::fs::remove_dir_all(&dir);
            Ok(dir)
        }
        (None, Some(dir)) => Ok(dir.clone()),
        (None, None) => paths::data_dir().map_err(|e| e.0),
    };
    // logging starts before the window, so a window that fails to open is logged
    if let Ok(dir) = &data_dir {
        log::init(dir);
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error(format!("panic: {info}"));
        if !testing && !UP.load(Ordering::SeqCst) {
            let what = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_default();
            let log = log::path().map(|p| p.display().to_string()).unwrap_or_default();
            os::alert(
                "Tiquet",
                &format!(
                    "Tiquet no ha podido abrir su ventana. Las ventas guardadas no se han tocado.\n\n{what}\n\n\
                     Si falta o falla Microsoft Edge WebView2, instálalo desde https://go.microsoft.com/fwlink/p/?LinkId=2124703 \
                     o vuelve a instalar Tiquet.\n\nRegistro: {log}"
                ),
            );
        }
        previous(info);
    }));

    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_updater::Builder::new().build());
    // a second double-click on the shortcut brings the open till to the front
    // instead of starting another copy against the same database (another
    // set of data is a test, which may run beside it)
    if report.is_none() && other_data.is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| focus(app)));
    }
    builder
        .setup(move |app| {
            let core = match &data_dir {
                Ok(dir) => {
                    if selftest.is_none() && other_data.is_none() {
                        if let Ok(old) = app.path().app_local_data_dir() {
                            if let Err(e) = paths::adopt(&old, dir) {
                                log::error(format!("could not move the database from {}: {}", old.display(), e.0));
                            }
                        }
                    }
                    let core = open(dir);
                    // the test modes never talk to the AEAT, and leave
                    // Windows' start-up list and the window alone
                    if let (Ok(c), false) = (&core, testing) {
                        aeat::start(dir.join("tiquet.db"));
                        crate::license::start(dir.join("tiquet.db"));
                        prefs(app.handle(), c);
                    }
                    core
                }
                Err(e) => Err(e.clone()),
            };
            app.manage(Shell {
                core: RwLock::new(core),
                data_dir: data_dir.ok(),
                report: report.clone(),
                shown: AtomicBool::new(false),
                dirty: AtomicBool::new(false),
            });
            #[cfg(windows)]
            disable_browser_keys(app);
            // the shop's other PCs, when this till answers them
            if !testing {
                lan::set_host(Arc::new(Host(app.handle().clone())));
                if let Ok(c) = &*app.state::<Shell>().core() {
                    lan::resume_sharing(c);
                }
            }

            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(if testing { 45 } else { 4 }));
                let shell = handle.state::<Shell>();
                if let Some(out) = &shell.report {
                    let _ = std::fs::write(out, r#"{"ok":false,"error":"ui never reported ready"}"#);
                    handle.exit(3);
                } else {
                    show(&handle, shell.inner());
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.state::<Shell>().dirty.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.emit("tiquet://close-requested", ());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![call])
        .run(tauri::generate_context!())
        .expect("error while running Tiquet");
}
