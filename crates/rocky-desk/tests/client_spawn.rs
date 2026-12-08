use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[cfg(windows)]
use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
#[cfg(windows)]
use interprocess::os::windows::named_pipe::{PipeListenerOptions, PipeStream};
#[cfg(windows)]
use rocky_proto::paths::pipe_name;
use rocky_proto::pipe::{Health, PROTOCOL_VERSION, ServerMsg, Status};
use rocky_proto::settings::Settings;
use rockyd::server::{Hub, serve};
use tempfile::TempDir;

#[cfg(windows)]
use rocky_desk::client::verify_server;
use rocky_desk::client::{ConnectError, connect_and_subscribe, request_stop_older_daemon};
use rocky_desk::conn::ConnectOutcome;
use rocky_desk::connect::{CONNECT_BUDGET, connect_attempt, connect_attempt_with};
use rocky_desk::spawn::SpawnInfo;
#[cfg(windows)]
use rocky_desk::spawn::spawn_daemon;

const GUARD: Duration = Duration::from_secs(10);
const HELLO: Duration = Duration::from_secs(5);

fn empty_snapshot() -> ServerMsg {
    ServerMsg::Snapshot {
        agents: Vec::new(),
        aggregate: Status::Idle,
        health: Health::default(),
        settings: Settings::default(),
        repo_pending: Vec::new(),
        translate: rocky_proto::translate::TranslateStatus::default(),
        syntax: Default::default(),
        inbox: Default::default(),
        knowledge_revision: 0,
    }
}

/// `serve` sets the process umask for the bind, and Rust runs the tests in one
/// binary on parallel threads: a `TempDir` created inside that window would
/// lose its owner execute bit. Serialize the tests so nothing creates files
/// while another test binds.
#[cfg(unix)]
static SERVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(unix)]
fn serialize() -> std::sync::MutexGuard<'static, ()> {
    SERVE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn temp_home() -> TempDir {
    #[cfg(unix)]
    let _serial = serialize();
    TempDir::new().unwrap()
}

fn start_server() -> (TempDir, std::thread::JoinHandle<()>) {
    #[cfg(unix)]
    let _serial = serialize();
    let home = TempDir::new().unwrap();
    let hub = Arc::new(Hub::new());
    let (control_tx, _control_rx) = mpsc::channel();
    let handle = serve(home.path(), hub, Arc::new(empty_snapshot), control_tx).unwrap();
    (home, handle)
}

/// A same-user pipe server that accepts every connection and never writes.
/// Held streams stay open, so a client read blocks instead of seeing EOF.
#[cfg(windows)]
struct SilentServer {
    name: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl SilentServer {
    fn start(name: String) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let listen_name = name.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let Ok(listener) = PipeListenerOptions::new()
                .path(listen_name.as_str())
                .create_duplex::<Bytes>()
            else {
                return;
            };
            let _ = ready_tx.send(());
            let mut held = Vec::new();
            while !thread_stop.load(Ordering::SeqCst) {
                let Ok(stream) = listener.accept() else {
                    break;
                };
                held.push(stream);
            }
        });
        // The listener exists once the ready signal arrives — no probe client
        // that could steal the single accept.
        ready_rx.recv_timeout(GUARD).expect("listener ready");
        Self {
            name,
            stop,
            handle: Some(handle),
        }
    }
}

#[cfg(windows)]
impl Drop for SilentServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // One connect releases a pending accept so the loop can see the stop
        // and exit; the listener is gone already if the loop left first.
        if let Ok(stream) = PipeStream::<Bytes, Bytes>::connect_by_path(self.name.as_str()) {
            drop(stream);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// A same-user socket server that accepts every connection and never writes.
/// Held streams stay open, so a client read blocks instead of seeing EOF.
#[cfg(unix)]
struct SilentServer {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl SilentServer {
    fn start(path: std::path::PathBuf) -> Self {
        use std::os::unix::net::UnixListener;

        let listener = UnixListener::bind(&path).expect("silent listener binds");
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let mut held = Vec::new();
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => held.push(stream),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

#[cfg(unix)]
impl Drop for SilentServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn start_silent_server() -> (TempDir, SilentServer) {
    let home = temp_home();
    #[cfg(windows)]
    let server = SilentServer::start(pipe_name(home.path()));
    #[cfg(unix)]
    let server = {
        // The dir and the socket are created while another thread's `serve`
        // may hold the process umask at 0o177; keep that window out.
        let _serial = serialize();
        let sock = rocky_proto::paths::socket_path(home.path());
        std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
        SilentServer::start(sock)
    };
    (home, server)
}

#[test]
fn silent_server_is_unresponsive_within_six_seconds() {
    let (home, _server) = start_silent_server();
    // A spawn would turn into SpawnFailed, so this path must not spawn.
    let missing = home.path().join("missing.exe");
    let t = Instant::now();
    let done = connect_attempt(home.path(), Some(&missing), CONNECT_BUDGET);
    assert_eq!(done.outcome, ConnectOutcome::Unresponsive);
    assert!(
        t.elapsed() <= Duration::from_secs(6),
        "took {:?}",
        t.elapsed()
    );
}

#[test]
fn absent_daemon_gives_up_within_six_seconds() {
    let home = temp_home();
    let t = Instant::now();
    let done = connect_attempt(home.path(), None, CONNECT_BUDGET);
    assert_eq!(done.outcome, ConnectOutcome::NoDaemon);
    assert!(
        t.elapsed() <= Duration::from_secs(6),
        "took {:?}",
        t.elapsed()
    );
}

#[test]
fn verify_server_accepts_own_daemon() {
    let (home, _server) = start_server();
    let (tx, _rx0) = mpsc::channel();
    let start = Instant::now();
    let _cmd = loop {
        match connect_and_subscribe(home.path(), tx.clone(), HELLO) {
            Ok(cmd) => break cmd,
            Err(_) => {
                assert!(start.elapsed() < GUARD, "connect timed out");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    // Verification and the hello handshake passed inside connect; the
    // snapshot arrives on the inbox (the daemon hello was consumed by the
    // handshake).
    let first = _rx0.recv_timeout(GUARD).expect("snapshot arrives");
    assert!(
        matches!(first, Some(ServerMsg::Snapshot { .. })),
        "got {first:?}"
    );
}

#[cfg(windows)]
#[test]
fn spawn_daemon_runs_exe_that_exits_zero() {
    // Test binary lives in target/debug/deps/; examples in target/debug/examples/.
    let exe = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples")
        .join("exit0.exe");
    let info = spawn_daemon(&exe).unwrap();
    let _ = info.tied_to_job;
}

// Direct verify_server check: a raw client handle against the in-process
// server must verify Ok.
#[cfg(windows)]
#[test]
fn verify_server_raw_handle_ok() {
    use std::os::windows::io::AsRawHandle;

    let (home, _server) = start_server();
    let name = pipe_name(home.path());
    let start = Instant::now();
    let stream = loop {
        match PipeStream::<Bytes, Bytes>::connect_by_path(name.as_str()) {
            Ok(s) => break s,
            Err(e) => {
                assert!(start.elapsed() < GUARD, "connect timed out: {e}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    assert!(verify_server(stream.as_raw_handle()).is_ok());
}

/// A server that accepts the pipe and then stays silent must fail the
/// connect attempt (bounded by the hello timeout) instead of wedging it.
#[test]
fn connect_fails_on_silent_server() {
    let (home, _server) = start_silent_server();
    let (tx, _rx) = mpsc::channel();
    let err = connect_and_subscribe(home.path(), tx, HELLO).expect_err("silent server must fail");
    assert!(
        matches!(err, ConnectError::Unresponsive),
        "expected unresponsive, got: {err}"
    );
}

#[derive(Default)]
struct FakeServerState {
    connections: AtomicUsize,
    stop_received: AtomicBool,
    released: AtomicBool,
    received_lines: Mutex<Vec<String>>,
}

/// Handle one connection to a fake daemon speaking `version`.
/// Rejects other wire versions with `{"v":<version>,"type":"error","code":"version"}`.
/// Returns `true` when the client completed the `hello` -> `subscribe` -> `cmd: stop` sequence.
fn handle_fake_version_conn<S: Read + Write>(
    stream: S,
    version: u32,
    state: &FakeServerState,
) -> bool {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return false;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
        return false;
    };
    let client_v = val.get("v").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    if client_v != version {
        let reply = format!("{{\"v\":{version},\"type\":\"error\",\"code\":\"version\"}}\n");
        let _ = reader.get_mut().write_all(reply.as_bytes());
        let _ = reader.get_mut().flush();
        return false;
    }
    if val.get("type").and_then(|t| t.as_str()) != Some("hello") {
        return false;
    }
    state.received_lines.lock().unwrap().push(line.clone());

    let reply = format!(
        "{{\"v\":{version},\"type\":\"hello\",\"daemon_version\":\"0.0.{version}\",\"pid\":1}}\n"
    );
    if reader.get_mut().write_all(reply.as_bytes()).is_err() || reader.get_mut().flush().is_err() {
        return false;
    }

    line.clear();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return false;
    }
    let Ok(sub) = serde_json::from_str::<serde_json::Value>(&line) else {
        return false;
    };
    if sub.get("v").and_then(|v| v.as_u64()) != Some(u64::from(version))
        || sub.get("type").and_then(|t| t.as_str()) != Some("subscribe")
    {
        return false;
    }
    state.received_lines.lock().unwrap().push(line.clone());

    line.clear();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return false;
    }
    let Ok(cmd) = serde_json::from_str::<serde_json::Value>(&line) else {
        return false;
    };
    if cmd.get("v").and_then(|v| v.as_u64()) == Some(u64::from(version))
        && cmd.get("type").and_then(|t| t.as_str()) == Some("cmd")
        && cmd.get("name").and_then(|n| n.as_str()) == Some("stop")
    {
        state.received_lines.lock().unwrap().push(line);
        state.stop_received.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

/// Fake same-user daemon speaking a chosen protocol version.
#[cfg(windows)]
struct FakeVersionServer {
    name: String,
    stop: Arc<AtomicBool>,
    state: Arc<FakeServerState>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(windows)]
impl FakeVersionServer {
    fn start(home: &Path, version: u32, exit_delay: Duration) -> Self {
        let name = pipe_name(home);
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(FakeServerState::default());
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);
        let listen_name = name.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();

        let handle = std::thread::spawn(move || {
            let listener = PipeListenerOptions::new()
                .path(listen_name.as_str())
                .create_duplex::<Bytes>()
                .expect("fake version listener binds");
            let _ = ready_tx.send(());
            let mut scheduled_exit = false;
            while !thread_stop.load(Ordering::SeqCst) {
                let Ok(stream) = listener.accept() else {
                    break;
                };
                if thread_stop.load(Ordering::SeqCst) {
                    drop(stream);
                    break;
                }
                thread_state.connections.fetch_add(1, Ordering::SeqCst);
                let got_stop = handle_fake_version_conn(stream, version, &thread_state);
                if got_stop && !scheduled_exit {
                    scheduled_exit = true;
                    if exit_delay.is_zero() {
                        break;
                    }
                    let wake_stop = Arc::clone(&thread_stop);
                    let wake_name = listen_name.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(exit_delay);
                        wake_stop.store(true, Ordering::SeqCst);
                        let _ = PipeStream::<Bytes, Bytes>::connect_by_path(wake_name.as_str());
                    });
                }
            }
            drop(listener);
            thread_state.released.store(true, Ordering::SeqCst);
        });

        ready_rx.recv_timeout(GUARD).expect("fake server ready");
        Self {
            name,
            stop,
            state,
            handle: Some(handle),
        }
    }

    fn wait_released(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.state.released.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

#[cfg(windows)]
impl Drop for FakeVersionServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(stream) = PipeStream::<Bytes, Bytes>::connect_by_path(self.name.as_str()) {
            drop(stream);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(unix)]
struct FakeVersionServer {
    stop: Arc<AtomicBool>,
    state: Arc<FakeServerState>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl FakeVersionServer {
    fn start(home: &Path, version: u32, exit_delay: Duration) -> Self {
        use std::os::unix::net::UnixListener;

        let (sock, listener) = {
            let _serial = serialize();
            let sock = rocky_proto::paths::socket_path(home);
            std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
            let _ = std::fs::remove_file(&sock);
            let listener = UnixListener::bind(&sock).expect("fake version listener binds");
            (sock, listener)
        };
        listener.set_nonblocking(true).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(FakeServerState::default());
        let thread_stop = Arc::clone(&stop);
        let thread_state = Arc::clone(&state);

        let handle = std::thread::spawn(move || {
            let mut exit_at: Option<Instant> = None;
            while !thread_stop.load(Ordering::SeqCst) {
                if let Some(at) = exit_at
                    && Instant::now() >= at
                {
                    break;
                }
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        thread_state.connections.fetch_add(1, Ordering::SeqCst);
                        let got_stop = handle_fake_version_conn(stream, version, &thread_state);
                        if got_stop && exit_at.is_none() {
                            if exit_delay.is_zero() {
                                break;
                            }
                            exit_at = Some(Instant::now() + exit_delay);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            drop(listener);
            let _ = std::fs::remove_file(&sock);
            thread_state.released.store(true, Ordering::SeqCst);
        });

        Self {
            stop,
            state,
            handle: Some(handle),
        }
    }

    fn wait_released(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.state.released.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }
}

#[cfg(unix)]
impl Drop for FakeVersionServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn request_stop_older_daemon_stops_v4_server_cleanly() {
    let home = temp_home();
    let old = FakeVersionServer::start(home.path(), 4, Duration::ZERO);

    assert!(request_stop_older_daemon(home.path(), 4, HELLO));
    assert!(
        old.wait_released(GUARD),
        "old v4 daemon did not exit after stop"
    );
    assert!(old.state.stop_received.load(Ordering::SeqCst));

    let lines = old.state.received_lines.lock().unwrap();
    assert_eq!(lines.len(), 3, "expected hello, subscribe, stop: {lines:?}");
    let hello: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(hello["v"], 4);
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["client"], "rocky-desk");
    let sub: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
    assert_eq!(sub["v"], 4);
    assert_eq!(sub["type"], "subscribe");
    let stop: serde_json::Value = serde_json::from_str(&lines[2]).unwrap();
    assert_eq!(stop["v"], 4);
    assert_eq!(stop["type"], "cmd");
    assert_eq!(stop["name"], "stop");
    assert_eq!(stop["id"], 1);
}

#[test]
fn request_stop_older_daemon_times_out_on_silent_server() {
    let (home, _server) = start_silent_server();
    let t = Instant::now();
    assert!(!request_stop_older_daemon(
        home.path(),
        4,
        Duration::from_millis(200),
    ));
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "timed out too slowly: {:?}",
        t.elapsed()
    );
}

#[test]
fn connect_attempt_stops_older_daemon_waits_for_release_and_spawns_new() {
    let home = temp_home();
    // Hold the endpoint open briefly after `stop` so `connect_attempt` must
    // wait for socket/pipe release rather than spawning immediately.
    let old = FakeVersionServer::start(home.path(), 4, Duration::from_millis(200));
    let old_state = Arc::clone(&old.state);

    let mut spawn_calls = 0usize;
    let mut new_server_handle = None;
    let home_path = home.path().to_path_buf();
    let done = connect_attempt_with(
        home.path(),
        Some(Path::new("rockyd")),
        CONNECT_BUDGET,
        |_exe| {
            spawn_calls += 1;
            assert!(
                old_state.stop_received.load(Ordering::SeqCst),
                "spawn called before older daemon received stop"
            );
            assert!(
                old_state.released.load(Ordering::SeqCst),
                "spawn called before older daemon released its endpoint"
            );
            #[cfg(unix)]
            let _serial = serialize();
            let hub = Arc::new(Hub::new());
            let (control_tx, _control_rx) = mpsc::channel();
            let handle = serve(&home_path, hub, Arc::new(empty_snapshot), control_tx)
                .expect("upgraded daemon must bind cleanly after old daemon releases endpoint");
            new_server_handle = Some(handle);
            Ok(SpawnInfo { tied_to_job: false })
        },
    );

    assert_eq!(done.outcome, ConnectOutcome::Connected);
    assert_eq!(spawn_calls, 1);
    let (_outbox, rx) = done
        .live
        .expect("connected attempt must return live stream");
    let first = rx.recv_timeout(GUARD).expect("snapshot arrives");
    assert!(
        matches!(first, Some(ServerMsg::Snapshot { .. })),
        "got {first:?}"
    );
    drop(new_server_handle);
}

#[test]
fn connect_attempt_never_stops_newer_daemon() {
    let home = temp_home();
    let newer = FakeVersionServer::start(home.path(), PROTOCOL_VERSION + 1, Duration::ZERO);
    let missing = home.path().join("missing-rockyd");

    let t = Instant::now();
    let done = connect_attempt(home.path(), Some(&missing), CONNECT_BUDGET);

    assert_eq!(done.outcome, ConnectOutcome::VersionMismatch);
    assert!(
        !newer.state.stop_received.load(Ordering::SeqCst),
        "must never stop a newer daemon"
    );
    assert_eq!(
        newer.state.connections.load(Ordering::SeqCst),
        1,
        "must not open a second connection to stop a newer daemon"
    );
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "expected immediate failure, took {:?}",
        t.elapsed()
    );
}

#[test]
fn connect_attempt_does_not_stop_older_daemon_without_daemon_exe() {
    let home = temp_home();
    let old = FakeVersionServer::start(home.path(), 4, Duration::ZERO);

    let done = connect_attempt(home.path(), None, CONNECT_BUDGET);

    assert_eq!(done.outcome, ConnectOutcome::VersionMismatch);
    assert!(
        !old.state.stop_received.load(Ordering::SeqCst),
        "must not stop older daemon when daemon_exe is None"
    );
    assert_eq!(old.state.connections.load(Ordering::SeqCst), 1);
}

#[test]
fn connect_attempt_does_not_loop_if_spawned_daemon_is_still_older() {
    let home = temp_home();
    let old1 = FakeVersionServer::start(home.path(), 4, Duration::ZERO);
    let old1_state = Arc::clone(&old1.state);

    let mut spawn_calls = 0usize;
    let mut old2: Option<FakeVersionServer> = None;
    let home_path = home.path().to_path_buf();
    let done = connect_attempt_with(
        home.path(),
        Some(Path::new("stale-rockyd")),
        CONNECT_BUDGET,
        |_exe| {
            spawn_calls += 1;
            old2 = Some(FakeVersionServer::start(&home_path, 4, Duration::ZERO));
            Ok(SpawnInfo { tied_to_job: false })
        },
    );

    assert_eq!(done.outcome, ConnectOutcome::VersionMismatch);
    assert_eq!(spawn_calls, 1);
    assert!(old1_state.stop_received.load(Ordering::SeqCst));
    let old2 = old2.expect("second fake server was spawned");
    assert!(
        !old2.state.stop_received.load(Ordering::SeqCst),
        "must not attempt a second stop in an infinite loop"
    );
    assert_eq!(old2.state.connections.load(Ordering::SeqCst), 1);
}
