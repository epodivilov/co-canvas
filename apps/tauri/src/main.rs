mod mcp_clients;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use tauri::{
    Manager, WebviewUrl, WebviewWindowBuilder,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};

struct Runtime {
    directory: PathBuf,
    bridge: PathBuf,
    identity: Identity,
    _lease: Mutex<UnixStream>,
    runtime_stopped: Arc<AtomicBool>,
}

struct Identity {
    installation: String,
    version: String,
    digest: String,
}

impl Identity {
    fn new(bin: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let runtime = bin.join("co-canvas-runtime");
        let installation = fs::canonicalize(&runtime)
            .map_err(|error| {
                io_context(&format!("locate runtime at {}", runtime.display()), error)
            })?
            .into_os_string()
            .into_string()
            .map_err(|_| "runtime path is not valid UTF-8")?;
        let package: Value = serde_json::from_str(include_str!("../../cli/package.json"))?;
        let version = package["version"]
            .as_str()
            .ok_or("product version missing")?
            .to_owned();
        let digest = format!(
            "{:x}",
            Sha256::digest(fs::read(&installation).map_err(|error| {
                io_context(&format!("read runtime at {installation}"), error)
            })?)
        );
        Ok(Self {
            installation,
            version,
            digest,
        })
    }
}

struct StartupError(String);

fn io_context(operation: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{operation}: {error}"))
}

#[tauri::command]
fn startup_error(error: tauri::State<'_, StartupError>) -> String {
    error.0.clone()
}

fn request(stream: &UnixStream, mut value: Value, identity: &Identity) -> Result<Value, String> {
    value["protocol"] = json!(1);
    value["installation"] = json!(identity.installation);
    value["version"] = json!(identity.version);
    value["digest"] = json!(identity.digest);
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|error| format!("set runtime read timeout: {error}"))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(30)))
        .map_err(|error| format!("set runtime write timeout: {error}"))?;
    let mut writer = stream
        .try_clone()
        .map_err(|error| format!("clone runtime stream for writing: {error}"))?;
    writeln!(writer, "{value}")
        .map_err(|error| request_io_error("write runtime request", error))?;
    let mut line = String::new();
    let count = BufReader::new(
        stream
            .try_clone()
            .map_err(|error| format!("clone runtime stream for reading: {error}"))?,
    )
    .read_line(&mut line)
    .map_err(|error| request_io_error("read runtime response", error))?;
    if count == 0 {
        return Err("runtime closed during acquisition".into());
    }
    let response: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    if response["protocol"] != 1
        || response["app_id"] != "dev.cocanvas.app"
        || response["installation"] != identity.installation
        || response["version"] != identity.version
        || response["digest"] != identity.digest
    {
        return Err("incompatible co-canvas runtime; close co-canvas and retry".into());
    }
    if response["ok"] != true {
        return Err(response["error"]
            .as_str()
            .unwrap_or("runtime request failed")
            .into());
    }
    Ok(response)
}

fn request_io_error(operation: &str, error: io::Error) -> String {
    if matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof
    ) {
        "runtime closed during acquisition".into()
    } else {
        format!("{operation}: {error}")
    }
}

fn control(runtime: &Runtime, value: Value) -> Result<Value, String> {
    let stream =
        UnixStream::connect(runtime.directory.join("runtime.sock")).map_err(|e| e.to_string())?;
    request(&stream, value, &runtime.identity)
}

#[tauri::command]
fn availability_status(runtime: tauri::State<'_, Runtime>) -> Result<Value, String> {
    control(&runtime, json!({"op": "status"}))
}

#[tauri::command]
fn set_availability(runtime: tauri::State<'_, Runtime>, mode: String) -> Result<Value, String> {
    control(&runtime, json!({"op": "set_mode", "mode": mode}))
}

#[tauri::command]
fn mcp_client_configs(
    runtime: tauri::State<'_, Runtime>,
) -> Result<Vec<mcp_clients::McpClientConfig>, String> {
    mcp_clients::inspect_user_mcp_clients(&runtime.bridge).map_err(|e| e.to_string())
}

#[tauri::command]
fn install_mcp_client(
    runtime: tauri::State<'_, Runtime>,
    kind: mcp_clients::McpClientKind,
) -> Result<Vec<mcp_clients::McpClientConfig>, String> {
    let config = mcp_clients::inspect_user_mcp_clients(&runtime.bridge)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|c| c.kind == kind)
        .ok_or("unknown MCP client")?;
    mcp_clients::install_mcp_client(&config).map_err(|e| e.to_string())?;
    mcp_client_configs(runtime)
}

fn activate(app: &tauri::AppHandle, destination: &str) {
    let label = activation_label(
        app.get_webview_window("main").is_some(),
        app.get_webview_window("settings").is_some(),
    );
    if let Some(window) = label.and_then(|label| app.get_webview_window(label)) {
        if label == Some("main")
            && let (Ok(target), Ok(current)) = (destination.parse::<tauri::Url>(), window.url())
            && target.origin() == current.origin()
        {
            let _ = window.navigate(target);
        }
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn activation_label(main: bool, settings: bool) -> Option<&'static str> {
    if main {
        Some("main")
    } else if settings {
        Some("settings")
    } else {
        None
    }
}

fn start_activation(app: tauri::AppHandle, directory: &Path) -> io::Result<bool> {
    use fs2::FileExt;
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(directory).map_err(|error| io_context("create runtime directory", error))?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
        .map_err(|error| io_context("set runtime directory permissions", error))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(directory.join("ui.lock"))
        .map_err(|error| io_context("open UI activation lock", error))?;
    let socket = directory.join("ui.sock");
    if lock.try_lock_exclusive().is_err() {
        for _ in 0..50 {
            if let Ok(mut stream) = UnixStream::connect(&socket) {
                stream.write_all(std::env::args().nth(1).unwrap_or_default().as_bytes())?;
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(20));
        }
        return Err(io::Error::other("existing UI did not accept activation"));
    }
    if socket.exists() {
        fs::remove_file(&socket).map_err(|error| io_context("remove stale UI socket", error))?;
    }
    let listener = UnixListener::bind(&socket)
        .map_err(|error| io_context(&format!("bind UI socket at {}", socket.display()), error))?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))
        .map_err(|error| io_context("set UI socket permissions", error))?;
    thread::spawn(move || {
        let _lock = lock;
        for stream in listener.incoming().flatten() {
            let mut destination = String::new();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.take(4096).read_to_string(&mut destination);
            for _ in 0..200 {
                if activation_label(
                    app.get_webview_window("main").is_some(),
                    app.get_webview_window("settings").is_some(),
                )
                .is_some()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            activate(&app, &destination);
        }
    });
    Ok(true)
}

fn acquire(
    directory: &Path,
    bin: &Path,
    identity: &Identity,
) -> Result<(UnixStream, String), Box<dyn std::error::Error>> {
    let socket = directory.join("runtime.sock");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let stream = match UnixStream::connect(&socket) {
            Ok(stream) => stream,
            Err(_) => {
                let log_path = directory.join("runtime.log");
                let log = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log_path)
                    .map_err(|error| io_context("open runtime log", error))?;
                let mut child = Command::new(bin.join("co-canvas-runtime"))
                    .arg("--directory")
                    .arg(directory)
                    .arg("--hub")
                    .arg(bin.join("co-canvas-hub"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::from(log))
                    .spawn()
                    .map_err(|error| io_context("start runtime process", error))?;
                match wait_for_runtime(&socket, &mut child) {
                    Ok(stream) => stream,
                    Err(error)
                        if error.kind() == io::ErrorKind::TimedOut
                            && std::time::Instant::now() < deadline =>
                    {
                        continue;
                    }
                    Err(error) => {
                        return Err(format!(
                            "runtime startup failed: {error}; see {}",
                            log_path.display()
                        )
                        .into());
                    }
                }
            }
        };
        let response = match request(&stream, json!({"op":"acquire", "kind":"ui"}), identity) {
            Ok(response) => response,
            Err(error)
                if (error == "runtime stopping"
                    || error == "runtime closed during acquisition")
                    && std::time::Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let url = response["url"]
            .as_str()
            .ok_or("runtime returned no hub URL")?;
        return Ok((stream, validate_hub_url(url)?.to_string()));
    }
}

fn wait_for_disconnect(stream: &mut UnixStream) {
    let mut buffer = [0; 1];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => {
                eprintln!("co-canvas: runtime lease read failed: {error}");
                break;
            }
        }
    }
}

fn wait_for_runtime(socket: &Path, child: &mut Child) -> io::Result<UnixStream> {
    for _ in 0..200 {
        if let Ok(stream) = UnixStream::connect(socket) {
            return Ok(stream);
        }
        if let Some(status) = child.try_wait()?
            && !status.success()
        {
            return Err(io::Error::other(format!("runtime exited ({status})")));
        }
        thread::sleep(Duration::from_millis(25));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "runtime did not start",
    ))
}

fn validate_hub_url(value: &str) -> Result<tauri::Url, String> {
    let url = value.parse::<tauri::Url>().map_err(|e| e.to_string())?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("runtime returned an invalid hub URL".into());
    }
    Ok(url)
}

fn main() {
    tauri::Builder::default()
        .setup(|app| {
            let startup = || -> Result<_, Box<dyn std::error::Error>> {
                let directory = app
                    .path()
                    .app_data_dir()
                    .map_err(|error| format!("resolve application data directory: {error}"))?
                    .join("runtime");
                if !start_activation(app.handle().clone(), &directory)? {
                    return Ok(None);
                }
                let bin = app
                    .path()
                    .resource_dir()
                    .map_err(|error| format!("resolve application resources: {error}"))?
                    .join("bin");
                let identity = Identity::new(&bin)?;
                let (lease, url) = acquire(&directory, &bin, &identity)?;
                Ok(Some((directory, bin, identity, lease, url)))
            };
            let (directory, bin, identity, lease, url) = match startup() {
                Ok(Some(result)) => result,
                Ok(None) => {
                    eprintln!("co-canvas: activated an existing window; exiting duplicate process");
                    app.handle().exit(0);
                    return Ok(());
                }
                Err(error) => {
                    app.manage(StartupError(error.to_string()));
                    WebviewWindowBuilder::new(
                        app,
                        "settings",
                        WebviewUrl::App("error.html".into()),
                    )
                    .title("Co-canvas could not start")
                    .inner_size(600.0, 250.0)
                    .build()?;
                    return Ok(());
                }
            };
            let hub_url: tauri::Url = url.parse()?;
            let target = std::env::args()
                .nth(1)
                .and_then(|arg| arg.parse::<tauri::Url>().ok())
                .filter(|target| target.origin() == hub_url.origin())
                .unwrap_or(hub_url);
            WebviewWindowBuilder::new(app, "main", WebviewUrl::External(target))
                .title("Co-canvas")
                .inner_size(1200.0, 800.0)
                .min_inner_size(640.0, 520.0)
                .center()
                .build()?;
            let mut lease_observer = lease.try_clone()?;
            let handle = app.handle().clone();
            let runtime_stopped = Arc::new(AtomicBool::new(false));
            let stopped = runtime_stopped.clone();
            thread::spawn(move || {
                wait_for_disconnect(&mut lease_observer);
                eprintln!("co-canvas: runtime lease disconnected; exiting");
                stopped.store(true, Ordering::SeqCst);
                handle.exit(0);
            });
            app.manage(Runtime {
                directory,
                bridge: bin.join("co-canvas-mcp"),
                identity,
                _lease: Mutex::new(lease),
                runtime_stopped,
            });
            let menu = Menu::with_items(
                app,
                &[
                    &MenuItem::with_id(app, "open", "Open", true, None::<&str>)?,
                    &MenuItem::with_id(app, "settings", "Settings", true, None::<&str>)?,
                    &MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?,
                ],
            )?;
            TrayIconBuilder::new()
                .icon(app.default_window_icon().ok_or("missing app icon")?.clone())
                .menu(&menu)
                .icon_as_template(true)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => activate(app, ""),
                    "settings" => {
                        if let Some(window) = app.get_webview_window("settings") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        } else {
                            let _ = WebviewWindowBuilder::new(
                                app,
                                "settings",
                                WebviewUrl::App("index.html".into()),
                            )
                            .title("Co-canvas Settings")
                            .inner_size(700.0, 650.0)
                            .build();
                        }
                    }
                    "quit" => {
                        eprintln!("co-canvas: quit requested from tray");
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            availability_status,
            set_availability,
            mcp_client_configs,
            install_mcp_client,
            startup_error
        ])
        .build(tauri::generate_context!())
        .expect("failed to build Co-canvas")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = &event {
                activate(app, "");
            }
            if let tauri::RunEvent::ExitRequested { api, .. } = &event
                && let Some(runtime) = app.try_state::<Runtime>()
                && !runtime.runtime_stopped.load(Ordering::SeqCst)
                && let Err(error) = control(&runtime, json!({"op":"quit"}))
            {
                eprintln!("quit failed: {error}");
                api.prevent_exit();
            }
            if let tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { api, .. },
                ..
            } = event
                && label == "main"
            {
                api.prevent_close();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_lease_survives_read_timeouts_until_peer_disconnects() {
        let (mut lease, peer) = UnixStream::pair().unwrap();
        lease
            .set_read_timeout(Some(Duration::from_millis(25)))
            .unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let watcher = thread::spawn(move || {
            wait_for_disconnect(&mut lease);
            sender.send(()).unwrap();
        });
        assert!(receiver.recv_timeout(Duration::from_millis(150)).is_err());
        drop(peer);
        receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        watcher.join().unwrap();
    }

    #[test]
    fn missing_runtime_error_identifies_the_failed_operation() {
        let directory = tempfile::tempdir().unwrap();
        let error = Identity::new(directory.path()).err().unwrap().to_string();
        assert!(error.contains("locate runtime at"));
        assert!(error.contains("co-canvas-runtime"));
    }

    #[test]
    fn activation_shows_startup_error_when_main_window_does_not_exist() {
        assert_eq!(activation_label(false, false), None);
        assert_eq!(activation_label(false, true), Some("settings"));
        assert_eq!(activation_label(true, true), Some("main"));
    }

    #[test]
    fn accepts_only_loopback_hub_origin() {
        for (url, expected) in [
            ("http://127.0.0.1:4321", true),
            ("https://127.0.0.1:4321", false),
            ("http://localhost:4321", false),
            ("http://127.0.0.1:4321/room/board", false),
            ("http://attacker@127.0.0.1:4321", false),
            ("http://127.0.0.1:4321/?hub=external", false),
            ("http://example.com:4321", false),
        ] {
            assert_eq!(validate_hub_url(url).is_ok(), expected, "{url}");
        }
    }

    #[test]
    fn waits_for_winning_runtime_when_competing_child_exits_successfully() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("runtime.sock");
        let target = socket.clone();
        let listener = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            UnixListener::bind(target).unwrap().accept().unwrap();
        });
        let mut loser = Command::new("true").spawn().unwrap();
        wait_for_runtime(&socket, &mut loser).unwrap();
        listener.join().unwrap();
    }

    #[test]
    fn rejects_mismatched_runtime_identity() {
        for matches in [true, false] {
            let (client, mut server) = UnixStream::pair().unwrap();
            let worker = thread::spawn(move || {
                let mut line = String::new();
                BufReader::new(server.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let sent: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(sent["protocol"], 1);
                assert_eq!(sent["installation"], "/app/runtime");
                assert_eq!(sent["version"], "1.0.0");
                assert_eq!(sent["digest"], "expected");
                let digest = if matches { "expected" } else { "different" };
                writeln!(server, "{}", json!({"ok": true, "app_id": "dev.cocanvas.app", "protocol": 1, "installation": "/app/runtime", "version": "1.0.0", "digest": digest})).unwrap();
            });
            let identity = Identity {
                installation: "/app/runtime".into(),
                version: "1.0.0".into(),
                digest: "expected".into(),
            };
            assert_eq!(
                request(&client, json!({"op":"status"}), &identity).is_ok(),
                matches
            );
            worker.join().unwrap();
        }
    }

    #[test]
    fn retries_closed_connection_before_obtaining_ui_lease() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("runtime.sock");
        let listener = UnixListener::bind(socket).unwrap();
        let worker = thread::spawn(move || {
            let (first, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(first.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            drop(first);
            let (mut second, _) = listener.accept().unwrap();
            line.clear();
            BufReader::new(second.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            writeln!(second, "{}", json!({"ok": true, "url": "http://127.0.0.1:4321", "app_id": "dev.cocanvas.app", "protocol": 1, "installation": "/app/runtime", "version": "1.0.0", "digest": "expected"})).unwrap();
        });
        let identity = Identity {
            installation: "/app/runtime".into(),
            version: "1.0.0".into(),
            digest: "expected".into(),
        };
        let (_, url) = acquire(directory.path(), Path::new("/unused"), &identity).unwrap();
        assert_eq!(url, "http://127.0.0.1:4321/");
        worker.join().unwrap();
    }
}
