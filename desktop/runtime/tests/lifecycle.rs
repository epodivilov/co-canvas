use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn request(socket: &Path, mut value: Value) -> (UnixStream, Value) {
    value["protocol"] = json!(1);
    value["version"] = json!(env!("CO_CANVAS_VERSION"));
    value["installation"] =
        json!(fs::canonicalize(env!("CARGO_BIN_EXE_co-canvas-runtime")).unwrap());
    value["digest"] = json!(format!(
        "{:x}",
        Sha256::digest(fs::read(env!("CARGO_BIN_EXE_co-canvas-runtime")).unwrap())
    ));
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    writeln!(stream, "{value}").unwrap();
    let mut line = String::new();
    BufReader::new(stream.try_clone().unwrap())
        .read_line(&mut line)
        .unwrap();
    let response = serde_json::from_str(&line).unwrap();
    (stream, response)
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn leases_modes_quit_and_restart_share_one_hub() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("cc-runtime-{}-{nonce}", std::process::id()));
    let directory = root.join("runtime");
    let data = root.join(".co-canvas");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("board.yjs"), b"existing board").unwrap();
    let hub = root.join("fake-hub.mjs");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-hub.mjs"),
        &hub,
    )
    .unwrap();
    fs::set_permissions(&hub, fs::Permissions::from_mode(0o755)).unwrap();
    let spawn = || {
        Command::new(env!("CARGO_BIN_EXE_co-canvas-runtime"))
            .arg("--directory")
            .arg(&directory)
            .arg("--hub")
            .arg(&hub)
            .env("HOME", &root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut runtime = Process(spawn());
    let socket = directory.join("runtime.sock");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        request(&socket, json!({"op":"status"})).1["mode"],
        "on_demand"
    );
    assert_eq!(
        request(&socket, json!({"op":"status"})).1["available"],
        false
    );
    let mut incompatible = UnixStream::connect(&socket).unwrap();
    writeln!(
        incompatible,
        "{}",
        json!({"op":"acquire", "kind":"ui", "protocol":1, "version":env!("CO_CANVAS_VERSION"), "installation":fs::canonicalize(env!("CARGO_BIN_EXE_co-canvas-runtime")).unwrap(), "digest":"wrong"})
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(incompatible).read_line(&mut line).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["ok"], false);
    let legacy = TcpListener::bind("127.0.0.1:4321").unwrap();
    fs::write(
        data.join("hub.lock"),
        br#"{"pid":1,"port":4321,"protocol":1}"#,
    )
    .unwrap();
    let error = request(&socket, json!({"op":"acquire","kind":"ui"})).1;
    assert_eq!(error["ok"], false);
    assert!(error["error"].as_str().unwrap().contains("legacy hub"));
    drop(legacy);
    fs::remove_file(data.join("hub.lock")).unwrap();
    assert_eq!(
        request(&socket, json!({"op":"set_mode","mode":"app_only"})).1["ok"],
        true
    );
    assert_eq!(
        request(&socket, json!({"op":"acquire","kind":"bridge"})).1["ok"],
        false
    );
    let (ui, result) = request(&socket, json!({"op":"acquire","kind":"ui"}));
    assert_eq!(result["url"], "http://127.0.0.1:4321");
    assert_eq!(
        request(&socket, json!({"op":"status"})).1["available"],
        true
    );
    let (bridge, result) = request(&socket, json!({"op":"acquire","kind":"bridge"}));
    assert_eq!(result["ok"], true);
    let mut rival = Process(spawn());
    assert!(rival.0.wait().unwrap().success());
    assert_eq!(request(&socket, json!({"op":"quit"})).1["ok"], true);
    assert!(runtime.0.wait().unwrap().success());
    let mut line = String::new();
    assert_eq!(BufReader::new(ui).read_line(&mut line).unwrap(), 0);
    assert_eq!(BufReader::new(bridge).read_line(&mut line).unwrap(), 0);
    assert_eq!(fs::read(data.join("board.yjs")).unwrap(), b"existing board");
    assert!(!data.join("hub.lock").exists());
    let mut second = Process(spawn());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let (new_ui, result) = request(&socket, json!({"op":"acquire","kind":"ui"}));
    assert_eq!(result["ok"], true);
    second.0.kill().unwrap();
    drop(new_ui);
    second.0.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while data.join("hub.lock").exists() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let mut third = Process(spawn());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(mut stream) = UnixStream::connect(&socket) {
            writeln!(stream, "{}", json!({"op":"status", "protocol":1, "version":env!("CO_CANVAS_VERSION"), "installation":fs::canonicalize(env!("CARGO_BIN_EXE_co-canvas-runtime")).unwrap(), "digest":format!("{:x}", Sha256::digest(fs::read(env!("CARGO_BIN_EXE_co-canvas-runtime")).unwrap()))})).unwrap();
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok() && !line.is_empty() {
                break;
            }
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    let (_ui, result) = request(&socket, json!({"op":"acquire","kind":"ui"}));
    assert_eq!(result["ok"], true);
    let claim: Value = serde_json::from_slice(&fs::read(data.join("hub.lock")).unwrap()).unwrap();
    let pid = claim["pid"].as_i64().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while request(&socket, json!({"op":"status"})).1["available"] != false {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(request(&socket, json!({"op":"quit"})).1["ok"], true);
    assert!(third.0.wait().unwrap().success());
    fs::remove_dir_all(root).unwrap();
}
