mod startup;

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpStream},
    os::unix::{
        fs::PermissionsExt,
        io::AsRawFd,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

const URL: &str = "http://127.0.0.1:4321";
static TERMINATING: AtomicBool = AtomicBool::new(false);
static BINARY_DIGEST: OnceLock<String> = OnceLock::new();

extern "C" fn terminate_signal(_: libc::c_int) {
    TERMINATING.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    AppOnly,
    #[default]
    OnDemand,
    Always,
}

struct State {
    mode: Mode,
    directory: PathBuf,
    hub_path: PathBuf,
    child: Option<Child>,
    clients: usize,
    ui: usize,
    saw_ui: bool,
    idle_since: Instant,
    stopping: bool,
    streams: Vec<(u64, UnixStream)>,
    next_stream: u64,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("co-canvas runtime: {error}");
        std::process::exit(1);
    }
}

fn run() -> io::Result<()> {
    let digest = format!("{:x}", Sha256::digest(fs::read(std::env::current_exe()?)?));
    BINARY_DIGEST
        .set(digest)
        .map_err(|_| io::Error::other("runtime identity already set"))?;
    unsafe {
        libc::signal(
            libc::SIGTERM,
            terminate_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            terminate_signal as *const () as libc::sighandler_t,
        );
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [directory_flag, directory, hub_flag, hub] = args.as_slice() else {
        return Err(io::Error::other("expected --directory PATH --hub PATH"));
    };
    if directory_flag != "--directory" || hub_flag != "--hub" {
        return Err(io::Error::other("expected --directory PATH --hub PATH"));
    }
    let directory = PathBuf::from(directory);
    let hub = PathBuf::from(hub);
    if !directory.is_absolute() || !hub.is_absolute() {
        return Err(io::Error::other(
            "runtime directory and hub path must be absolute",
        ));
    }
    fs::create_dir_all(&directory)?;
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(directory.join("runtime.lock"))?;
    if lock.try_lock_exclusive().is_err() {
        return Ok(());
    }
    let mode = read_mode(&directory)?;
    startup::reconcile(mode, &directory, &hub)?;
    let socket = directory.join("runtime.sock");
    match fs::remove_file(&socket) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let state = Arc::new(Mutex::new(State {
        mode,
        directory: directory.clone(),
        hub_path: hub,
        child: None,
        clients: 0,
        ui: 0,
        saw_ui: false,
        idle_since: Instant::now(),
        stopping: false,
        streams: Vec::new(),
        next_stream: 0,
    }));
    if mode == Mode::Always {
        let mut state = state.lock().unwrap();
        if let Err(error) = start_hub(&mut state) {
            eprintln!("co-canvas runtime: {error}");
        }
    }
    loop {
        {
            let mut state = state.lock().unwrap();
            if !state.stopping
                && !TERMINATING.load(Ordering::Relaxed)
                && state.mode == Mode::OnDemand
                && should_stop(&state)
                && try_idle_stop(&mut state)
            {
                if let Some(mut child) = state.child.take() {
                    child.wait()?;
                }
                break;
            }
            if state.stopping
                || TERMINATING.load(Ordering::Relaxed)
                || (state.mode == Mode::AppOnly && should_stop(&state))
            {
                state.stopping = true;
                for (_, stream) in &state.streams {
                    let _ = stream.shutdown(Shutdown::Both);
                }
                stop_hub(&mut state)?;
                break;
            }
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let state = Arc::clone(&state);
                thread::spawn(move || {
                    if let Err(error) = serve(stream, state) {
                        eprintln!("co-canvas runtime: connection failed: {error}");
                    }
                });
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25))
            }
            Err(error) => return Err(error),
        }
    }
    fs::remove_file(socket)?;
    drop(lock);
    Ok(())
}

fn should_stop(state: &State) -> bool {
    match state.mode {
        Mode::Always => false,
        Mode::OnDemand => {
            state.clients == 0 && state.idle_since.elapsed() >= Duration::from_secs(60)
        }
        Mode::AppOnly => {
            state.ui == 0 && (state.saw_ui || state.idle_since.elapsed() >= Duration::from_secs(5))
        }
    }
}

fn serve(mut stream: UnixStream, state: Arc<Mutex<State>>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new(stream.try_clone()?)
        .take(65536)
        .read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line).map_err(io::Error::other)?;
    let executable = std::env::current_exe()?.canonicalize()?;
    let compatible = request.get("protocol").and_then(Value::as_u64) == Some(1)
        && request.get("version").and_then(Value::as_str) == Some(env!("CO_CANVAS_VERSION"))
        && request.get("digest").and_then(Value::as_str) == BINARY_DIGEST.get().map(String::as_str)
        && request
            .get("installation")
            .and_then(Value::as_str)
            .and_then(|path| Path::new(path).canonicalize().ok())
            .as_deref()
            == Some(executable.as_path());
    if !compatible {
        return reply(
            &mut stream,
            json!({"ok":false,"error":"incompatible co-canvas runtime; close co-canvas and retry"}),
        );
    }
    let op = request.get("op").and_then(Value::as_str).unwrap_or("");
    let mut guard = state.lock().unwrap();
    if guard.stopping {
        return reply(&mut stream, json!({"ok":false,"error":"runtime stopping"}));
    }
    match op {
        "acquire" => {
            let kind = request.get("kind").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "ui" | "bridge") {
                return reply(
                    &mut stream,
                    json!({"ok":false,"error":"invalid client kind"}),
                );
            }
            if kind == "bridge" && guard.mode == Mode::AppOnly && guard.ui == 0 {
                return reply(
                    &mut stream,
                    json!({"ok":false,"error":"Open co-canvas before connecting in app_only mode"}),
                );
            }
            if let Err(error) = start_hub(&mut guard) {
                return reply(&mut stream, json!({"ok":false,"error":error.to_string()}));
            }
            let owned = stream.try_clone()?;
            reply(&mut stream, json!({"ok":true,"url":URL}))?;
            let id = guard.next_stream;
            guard.next_stream += 1;
            guard.streams.push((id, owned));
            guard.clients += 1;
            if kind == "ui" {
                guard.ui += 1;
                guard.saw_ui = true;
            }
            drop(guard);
            wait_for_disconnect(&mut stream);
            let mut guard = state.lock().unwrap();
            guard.streams.retain(|(stream_id, _)| *stream_id != id);
            guard.clients -= 1;
            if kind == "ui" {
                guard.ui -= 1;
            }
            guard.idle_since = Instant::now();
        }
        "status" => {
            let installed = match startup::installed() {
                Ok(installed) => installed,
                Err(error) => {
                    return reply(&mut stream, json!({"ok":false,"error":error.to_string()}))
                }
            };
            let configured = if installed {
                match startup::configured(&guard.directory, &guard.hub_path) {
                    Ok(configured) => Some(configured),
                    Err(error) => {
                        return reply(&mut stream, json!({"ok":false,"error":error.to_string()}))
                    }
                }
            } else {
                None
            };
            let available = match &mut guard.child {
                Some(child) => child.try_wait()?.is_none() && healthy(),
                None => false,
            };
            reply(
                &mut stream,
                json!({"ok":true,"mode":guard.mode,"available":available,"installed":installed,"login_startup_configured":configured}),
            )?;
        }
        "set_mode" => {
            let mode: Mode =
                match serde_json::from_value(request.get("mode").cloned().unwrap_or(Value::Null)) {
                    Ok(mode) => mode,
                    Err(_) => {
                        return reply(
                            &mut stream,
                            json!({"ok":false,"error":"invalid availability mode"}),
                        )
                    }
                };
            let result = startup::reconcile(mode, &guard.directory, &guard.hub_path)
                .and_then(|_| write_mode(&guard.directory, mode));
            if let Err(error) = result {
                let _ = startup::reconcile(guard.mode, &guard.directory, &guard.hub_path);
                return reply(&mut stream, json!({"ok":false,"error":error.to_string()}));
            }
            guard.mode = mode;
            guard.idle_since = Instant::now();
            reply(&mut stream, json!({"ok":true,"mode":mode}))?;
        }
        "quit" => {
            guard.stopping = true;
            reply(&mut stream, json!({"ok":true}))?;
        }
        _ => reply(&mut stream, json!({"ok":false,"error":"unknown operation"}))?,
    }
    Ok(())
}

fn wait_for_disconnect(stream: &mut UnixStream) {
    let mut buffer = [0; 128];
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
                eprintln!("co-canvas runtime: lease read failed: {error}");
                break;
            }
        }
    }
}

fn reply(stream: &mut UnixStream, mut value: Value) -> io::Result<()> {
    let identity = value
        .as_object_mut()
        .ok_or_else(|| io::Error::other("invalid runtime response"))?;
    identity.insert("app_id".into(), json!("dev.cocanvas.app"));
    identity.insert("protocol".into(), json!(1));
    identity.insert("version".into(), json!(env!("CO_CANVAS_VERSION")));
    identity.insert(
        "digest".into(),
        json!(BINARY_DIGEST
            .get()
            .ok_or_else(|| io::Error::other("runtime identity unavailable"))?),
    );
    identity.insert(
        "installation".into(),
        json!(std::env::current_exe()?.canonicalize()?),
    );
    serde_json::to_writer(&mut *stream, &value)?;
    stream.write_all(b"\n")
}

fn read_mode(directory: &Path) -> io::Result<Mode> {
    match fs::read(directory.join("availability.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Mode::default()),
        Err(error) => Err(error),
    }
}

fn write_mode(directory: &Path, mode: Mode) -> io::Result<()> {
    let temporary = directory.join("availability.json.tmp");
    let mut file = fs::File::create(&temporary)?;
    serde_json::to_writer(&mut file, &mode)?;
    file.sync_all()?;
    fs::rename(temporary, directory.join("availability.json"))
}

fn start_hub(state: &mut State) -> io::Result<()> {
    if let Some(child) = &mut state.child {
        if child.try_wait()?.is_none() {
            return Ok(());
        }
        state.child = None;
        return Err(io::Error::other(
            "managed hub exited; reopen co-canvas to restart",
        ));
    }
    let home =
        std::env::var_os("HOME").ok_or_else(|| io::Error::other("home directory unavailable"))?;
    let data = PathBuf::from(home).join(".co-canvas");
    if let Ok(bytes) = fs::read(data.join("hub.lock")) {
        if let Ok(lock) = serde_json::from_slice::<Value>(&bytes) {
            if let Some(port) = lock
                .get("port")
                .and_then(Value::as_u64)
                .and_then(|port| u16::try_from(port).ok())
            {
                if TcpStream::connect_timeout(
                    &([127, 0, 0, 1], port).into(),
                    Duration::from_millis(200),
                )
                .is_ok()
                {
                    return Err(io::Error::other(
                        "a legacy hub is running; close it and retry",
                    ));
                }
            }
        }
    }
    if TcpStream::connect_timeout(&([127, 0, 0, 1], 4321).into(), Duration::from_millis(200))
        .is_ok()
    {
        return Err(io::Error::other(
            "port 4321 is occupied; close the existing hub or other application and retry",
        ));
    }
    let mut child = Command::new(&state.hub_path)
        .args(["--port", "4321", "--idle-timeout", "0"])
        .arg("--data-dir")
        .arg(&data)
        .env("CO_CANVAS_MANAGED_PARENT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("start hub at {}: {error}", state.hub_path.display()),
            )
        })?;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| io::Error::new(error.kind(), format!("check hub process: {error}")))?
        {
            return Err(io::Error::other(format!(
                "hub exited during startup: {status}"
            )));
        }
        if let Ok(bytes) = fs::read(data.join("hub.lock")) {
            if let Ok(lock) = serde_json::from_slice::<Value>(&bytes) {
                if lock.get("pid").and_then(Value::as_u64) == Some(child.id().into())
                    && lock.get("port").and_then(Value::as_u64) == Some(4321)
                    && lock.get("protocol").and_then(Value::as_u64) == Some(1)
                    && healthy()
                {
                    state.child = Some(child);
                    return Ok(());
                }
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    terminate(&mut child)?;
    Err(io::Error::other("hub did not become healthy"))
}

fn healthy() -> bool {
    let Ok(mut stream) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], 4321).into(), Duration::from_millis(200))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = String::new();
    if stream.read_to_string(&mut response).is_err() {
        return false;
    }
    let Some((headers, body)) = response.split_once("\r\n\r\n") else {
        return false;
    };
    if !headers.starts_with("HTTP/1.1 200") && !headers.starts_with("HTTP/1.0 200") {
        return false;
    }
    serde_json::from_str::<Value>(body).is_ok_and(|health| {
        health.get("service").and_then(Value::as_str) == Some("co-canvas-hub")
            && health.get("protocol").and_then(Value::as_u64) == Some(1)
    })
}

fn stop_hub(state: &mut State) -> io::Result<()> {
    if let Some(mut child) = state.child.take() {
        terminate(&mut child)?;
    }
    Ok(())
}

fn request_idle_stop(state: &mut State) -> io::Result<bool> {
    let Some(child) = state.child.as_mut() else {
        return Ok(true);
    };
    if child.try_wait()?.is_some() {
        return Ok(true);
    }
    let input = child
        .stdin
        .as_mut()
        .ok_or_else(|| io::Error::other("hub control input missing"))?;
    input.write_all(b"idle\n")?;
    input.flush()?;
    let output = child
        .stdout
        .as_mut()
        .ok_or_else(|| io::Error::other("hub control output missing"))?;
    let mut response = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while response.len() < 32 {
        let timeout = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(i32::MAX as u128) as i32;
        let mut poll = libc::pollfd {
            fd: output.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, timeout) } <= 0 {
            return Err(io::Error::other("hub idle check timed out"));
        }
        let mut byte = [0];
        if output.read(&mut byte)? == 0 {
            return Err(io::Error::other("hub closed idle response"));
        }
        if byte[0] == b'\n' {
            break;
        }
        response.push(byte[0]);
    }
    match response.as_slice() {
        b"busy" => Ok(false),
        b"stopping" => Ok(true),
        _ => Err(io::Error::other("invalid hub idle response")),
    }
}

fn try_idle_stop(state: &mut State) -> bool {
    match request_idle_stop(state) {
        Ok(true) => true,
        result => {
            if let Err(error) = result {
                eprintln!("co-canvas runtime: idle check failed; retrying: {error}");
            }
            state.idle_since = Instant::now() - Duration::from_secs(59);
            false
        }
    }
}

fn terminate(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    if unsafe { libc::kill(child.id() as i32, libc::SIGTERM) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "hub did not stop cleanly: {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_survives_read_timeouts_until_peer_disconnects() {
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
    fn mode_policies_follow_client_and_ui_leases() {
        let mut state = State {
            mode: Mode::OnDemand,
            directory: PathBuf::new(),
            hub_path: PathBuf::new(),
            child: None,
            clients: 0,
            ui: 0,
            saw_ui: false,
            idle_since: Instant::now() - Duration::from_secs(61),
            stopping: false,
            streams: Vec::new(),
            next_stream: 0,
        };
        assert!(should_stop(&state));
        state.clients = 1;
        assert!(!should_stop(&state));
        state.mode = Mode::Always;
        state.clients = 0;
        assert!(!should_stop(&state));
        state.mode = Mode::AppOnly;
        state.ui = 1;
        assert!(!should_stop(&state));
        state.ui = 0;
        state.saw_ui = true;
        state.idle_since = Instant::now();
        assert!(should_stop(&state));
    }

    #[test]
    fn idle_shutdown_waits_until_hub_reports_no_work() {
        let child = Command::new("sh")
            .args([
                "-c",
                "read first; printf 'invalid\\n'; read second; printf 'busy\\n'; read third; printf 'stopping\\n'",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut state = State {
            mode: Mode::OnDemand,
            directory: PathBuf::new(),
            hub_path: PathBuf::new(),
            child: Some(child),
            clients: 0,
            ui: 0,
            saw_ui: false,
            idle_since: Instant::now(),
            stopping: false,
            streams: Vec::new(),
            next_stream: 0,
        };
        assert!(!try_idle_stop(&mut state));
        assert!(!should_stop(&state));
        state.idle_since = Instant::now() - Duration::from_secs(61);
        assert!(should_stop(&state));
        assert!(!try_idle_stop(&mut state));
        assert!(!should_stop(&state));
        state.idle_since = Instant::now() - Duration::from_secs(61);
        assert!(should_stop(&state));
        assert!(try_idle_stop(&mut state));
        assert!(state.child.as_mut().unwrap().wait().unwrap().success());
    }
}
