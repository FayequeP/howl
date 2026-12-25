//! The local model against a fake llama-server: this test binary started
//! again as a child process that runs only `fake_llama_server`.

use howlpc::{
    llm::{
        LocalInstall, LocalModel, LocalModelConfig, LocalModelError, LocalSettings,
        LocalSettingsFile, Memory, ModelSpec,
        catalog::{DraftSpec, GIB, LFM3_1_7B_DFLASH2, RUNTIME_FILES},
        server::{
            API_KEY_ENV, Endpoint, Launch, MemoryProbe, PortPicker, SharedModel, llama_command,
        },
    },
    planner::{
        Boundaries, Clock, Limits, Model, ModelError, Outcome, Prompt, Stuck, Task,
        fakes::{FakeClock, FakeScreen, ScriptedApprover, trace},
    },
};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TINY: ModelSpec = ModelSpec {
    name: "Tiny",
    file: "tiny.gguf",
    url: "https://huggingface.co/x/y/resolve/0000000000000000000000000000000000000000/tiny.gguf",
    bytes: 4,
    sha256: "0000000000000000000000000000000000000000000000000000000000000000",
    license: "Apache-2.0",
    min_available: 3 * GIB,
    draft: None,
};

/// [`TINY`] with a drafter, both pinned by their real checksums.
const PAIR: ModelSpec = ModelSpec {
    name: "Tiny pair",
    sha256: "1cb1b7e0f8b96cee3445e317b8064d8805bf35c7dc7de82cddcb9f78d4c95e0e",
    draft: Some(DraftSpec {
        file: "tiny-draft.gguf",
        bytes: 5,
        sha256: "7743ce348d9284d677a185f33295b92266cc435a5b5f775029b300066d26693a",
    }),
    ..TINY
};

const REPLY: [&str; 3] = [
    r#"{"step":1,"goal":"First name is Priya"}"#,
    r#"{"act":1,"step":1,"do":"type","control":14,"text":"Priya"}"#,
    r#"{"done":"Typed Priya into First name."}"#,
];

/// How soon the server may unload the model in mode "late_sleep", where
/// `/props` still says it is awake: it slept just after it was asked.
const LATE_SLEEP: Duration = Duration::from_secs(5);

struct Rig {
    root: PathBuf,
}

impl Rig {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "howlpc-llm-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        Self { root }
    }

    fn installed(self) -> Self {
        let runtime = LocalInstall::new(&self.root).runtime_dir();
        fs::create_dir_all(&runtime).unwrap();
        for name in RUNTIME_FILES {
            fs::write(runtime.join(name), b"stub").unwrap();
        }
        let model = LocalInstall::new(&self.root).model_path(&TINY);
        fs::create_dir_all(model.parent().unwrap()).unwrap();
        fs::write(model, b"gguf").unwrap();
        self
    }

    /// Put `bytes` where the pair's drafter goes.
    fn draft(self, bytes: &[u8]) -> Self {
        fs::write(self.root.join("models").join("tiny-draft.gguf"), bytes).unwrap();
        self
    }

    fn record(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn model_with(&self, mode: &str, free: u64, reply_timeout: Duration) -> LocalModel {
        self.spec_with(TINY, mode, free, reply_timeout)
    }

    fn spec_with(
        &self,
        spec: ModelSpec,
        mode: &str,
        free: u64,
        reply_timeout: Duration,
    ) -> LocalModel {
        let mut config = LocalModelConfig::new(LocalInstall::new(&self.root), spec);
        config.start_timeout = Duration::from_secs(5);
        config.reply_timeout = reply_timeout;
        if mode == "late_sleep" {
            config.idle_unload = LATE_SLEEP;
        }
        self.configured(config, mode, free)
    }

    fn configured(&self, config: LocalModelConfig, mode: &str, free: u64) -> LocalModel {
        self.configured_on(config, mode, free, None)
    }

    fn configured_on(
        &self,
        config: LocalModelConfig,
        mode: &str,
        free: u64,
        port: Option<PortPicker>,
    ) -> LocalModel {
        let mode = mode.to_owned();
        let requests = self.record("requests.jsonl");
        let starts = self.record("starts.txt");
        let slots = self.record("slots.txt");
        let arguments = self.record("arguments.txt");
        let low_memory = self.record("low-memory");
        let launch: Launch = Box::new(move |installed, config, endpoint: Endpoint| {
            let real = llama_command(installed, config, endpoint);
            let args: Vec<_> = real.get_args().collect();
            let line = args
                .iter()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\t");
            append(&arguments, &line);
            let state_dir = args
                .iter()
                .position(|arg| *arg == "--slot-save-path")
                .map(|index| args[index + 1].to_owned())
                .unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "fake_llama_server",
                    "--exact",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("FAKE_LLAMA_PORT", endpoint.port.to_string())
                .env("FAKE_LLAMA_MODE", &mode)
                .env("FAKE_LLAMA_ARGUMENTS", &line)
                .env("FAKE_LLAMA_REQUESTS", &requests)
                .env("FAKE_LLAMA_STARTS", &starts)
                .env("FAKE_LLAMA_SLOTS", &slots)
                .env("FAKE_LLAMA_STATE_DIR", state_dir);
            command
        });
        let memory: MemoryProbe = Box::new(move || {
            Some(Memory {
                total: 8 * GIB,
                available: if low_memory.is_file() { GIB } else { free },
            })
        });
        match port {
            Some(port) => LocalModel::with_port_picker(config, launch, memory, port),
            None => LocalModel::with_hooks(config, launch, memory),
        }
    }

    fn model(&self, mode: &str) -> LocalModel {
        self.model_with(mode, 6 * GIB, Duration::from_secs(10))
    }

    fn pair(&self, mode: &str) -> LocalModel {
        self.spec_with(PAIR, mode, 6 * GIB, Duration::from_secs(10))
    }

    /// The arguments of the last server started.
    fn arguments(&self) -> Vec<String> {
        let last = self.lines("arguments.txt").pop().expect("a server started");
        last.split('\t').map(str::to_owned).collect()
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.record("requests.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn lines(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.record(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The saved prompt states on disk.
    fn states(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.root.join("prompt-state"))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn ports(&self) -> Vec<u16> {
        fs::read_to_string(self.record("starts.txt"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn prompt() -> Prompt {
    Prompt {
        system: "You are the planner.".into(),
        user: "Instruction 1: Type Priya into First name".into(),
        image: None,
        grammar: "root ::= \"x\"".into(),
    }
}

fn reply(model: &mut LocalModel) -> Result<String, String> {
    let mut text = String::new();
    for chunk in model.reply(&prompt()) {
        text.push_str(&chunk.map_err(|error| error.text)?);
    }
    Ok(text)
}

fn listening(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

fn wait_until(mut condition: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Tests in this binary start real local model server processes. The product picks a
/// free port by binding and releasing it before the child starts, so two tests starting
/// a server at the same time can receive the same port and one child then fails to bind
/// (or a health check reaches the other test's server). Keep one server test running
/// at a time.
static ONE_SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_server() -> std::sync::MutexGuard<'static, ()> {
    ONE_SERVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn starts_the_server_streams_a_constrained_reply_and_stops() {
    let _serial = one_server();
    let rig = Rig::new("ok").installed();
    let mut model = rig.model("loading");
    model.start().unwrap();
    assert!(model.is_running());

    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    let requests = rig.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["grammar"], "root ::= \"x\"");
    assert_eq!(requests[0]["stream"], true);
    assert_eq!(
        requests[0]["messages"][0]["content"],
        "You are the planner."
    );
    assert_eq!(
        requests[0]["messages"][1]["content"],
        "Instruction 1: Type Priya into First name"
    );
    assert_eq!(rig.ports().len(), 1, "one server for both replies");

    let port = rig.ports()[0];
    assert!(listening(port));
    model.stop();
    assert!(!model.is_running());
    assert!(
        wait_until(|| !listening(port)),
        "the server process is gone"
    );
}

fn prompt_with(system: &str) -> Prompt {
    Prompt {
        system: system.into(),
        ..prompt()
    }
}

fn reply_to(model: &mut LocalModel, prompt: &Prompt) -> String {
    model
        .reply(prompt)
        .collect::<Result<String, _>>()
        .map_err(|error| error.text)
        .unwrap()
}

#[test]
fn the_system_prompt_state_is_saved_once_and_restored_after_a_restart() {
    let _serial = one_server();
    let rig = Rig::new("state").installed();
    let mut model = rig.model("ok");
    reply(&mut model).unwrap();
    reply(&mut model).unwrap();
    let states = rig.states();
    assert_eq!(states.len(), 1, "{states:?}");
    let state = &states[0];
    assert_eq!(
        rig.lines("slots.txt"),
        ["prime".to_owned(), format!("save {state}")],
        "the system prompt is read alone once, and only on the first reply"
    );

    model.stop();
    reply(&mut model).unwrap();
    assert_eq!(rig.ports().len(), 2);
    assert_eq!(
        rig.lines("slots.txt")[2..],
        [format!("restore {state}")],
        "a new server restores the saved state instead of reading the prompt"
    );
    assert_eq!(rig.requests().len(), 3);
}

#[test]
fn a_changed_system_prompt_or_model_file_replaces_the_saved_state() {
    let _serial = one_server();
    let rig = Rig::new("state-key").installed();
    let mut model = rig.model("ok");
    reply_to(&mut model, &prompt_with("Rules, first version."));
    let first = rig.states();
    assert_eq!(first.len(), 1);

    model.stop();
    reply_to(&mut model, &prompt_with("Rules, second version."));
    let second = rig.states();
    assert_eq!(second.len(), 1, "the old state is deleted");
    assert_ne!(first, second);

    model.stop();
    let file = fs::File::options()
        .write(true)
        .open(LocalInstall::new(&rig.root).model_path(&TINY))
        .unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(file);
    reply_to(&mut model, &prompt_with("Rules, second version."));
    let third = rig.states();
    assert_eq!(third.len(), 1);
    assert_ne!(
        second, third,
        "a replaced model file is not given the old state"
    );
    assert!(
        !rig.lines("slots.txt")
            .iter()
            .any(|line| line.starts_with("restore")),
        "{:?}",
        rig.lines("slots.txt")
    );
}

#[test]
fn a_damaged_saved_state_is_read_again_from_the_prompt() {
    let _serial = one_server();
    let rig = Rig::new("state-damaged").installed();
    let mut model = rig.model("ok");
    reply(&mut model).unwrap();
    let state = rig.states().remove(0);
    fs::write(rig.root.join("prompt-state").join(&state), b"damaged").unwrap();

    model.stop();
    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    assert_eq!(
        rig.lines("slots.txt")[2..],
        [
            format!("restore {state}"),
            "prime".to_owned(),
            format!("save {state}")
        ]
    );
}

#[test]
fn after_an_idle_unload_the_model_reports_loading_and_gets_its_state_back() {
    let _serial = one_server();
    let rig = Rig::new("idle").installed();
    let mut model = rig.model("idle");
    assert!(!model.is_loaded(), "not started yet");
    model.start().unwrap();
    assert!(model.is_loaded());

    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    assert!(model.is_running());
    assert!(
        !model.is_loaded(),
        "the server unloaded the model while idle"
    );

    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    let state = rig.states().remove(0);
    assert_eq!(
        rig.lines("slots.txt"),
        [
            "prime".to_owned(),
            format!("save {state}"),
            format!("restore {state}")
        ],
        "the reply after the unload restores the system prompt's state"
    );
    assert_eq!(rig.ports().len(), 1, "the same server woke up");
}

#[test]
fn a_no_after_a_cold_start_and_the_warm_up_sends_nothing() {
    let _serial = one_server();
    let rig = Rig::new("cold-no").installed();
    let mut model = rig.model("loading");
    let mut when_asked = Vec::new();

    let reply: Vec<_> = model
        .reply_if(&prompt(), &mut || {
            when_asked.push((rig.ports().len(), rig.lines("slots.txt")));
            rig.lines("slots.txt").is_empty()
        })
        .collect();

    assert_eq!(reply, [Err(ModelError::not_sent())]);
    assert_eq!(when_asked[0].0, 0, "asked before the server starts");
    assert!(
        when_asked.contains(&(1, Vec::new())),
        "asked after the start, before the warm-up: {when_asked:?}"
    );
    let (servers, warm_up) = when_asked.last().unwrap();
    assert_eq!(*servers, 1, "asked after the server started");
    assert_eq!(warm_up[0], "prime", "asked after the warm-up: {warm_up:?}");
    assert!(model.is_running());
    assert!(rig.requests().is_empty(), "the server got no request");
}

#[test]
fn a_stop_before_the_model_is_asked_sends_no_warm_up() {
    let _serial = one_server();
    let rig = Rig::new("stop-early").installed();
    let mut model = rig.model("loading");

    let reply: Vec<_> = model.reply_if(&prompt(), &mut || false).collect();

    assert_eq!(reply, [Err(ModelError::not_sent())]);
    assert!(
        rig.lines("slots.txt").is_empty(),
        "no warm-up was sent: {:?}",
        rig.lines("slots.txt")
    );
    assert!(rig.requests().is_empty(), "the server got no request");
}

#[test]
fn proxy_variables_never_route_the_local_model_through_a_proxy() {
    let _serial = one_server();
    let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
    proxy.set_nonblocking(true).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "starts_the_server_streams_a_constrained_reply_and_stops",
        "--exact",
        "--test-threads=1",
    ]);
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(name, &proxy_url);
    }
    for name in ["NO_PROXY", "no_proxy"] {
        command.env_remove(name);
    }
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
    assert!(proxy.accept().is_err(), "nothing may connect to the proxy");
}

#[test]
fn dropping_the_model_stops_the_server() {
    let _serial = one_server();
    let rig = Rig::new("drop").installed();
    let mut model = rig.model("ok");
    model.start().unwrap();
    let port = rig.ports()[0];
    drop(model);
    assert!(wait_until(|| !listening(port)));
}

/// Howl killed or exiting without unwinding must not leave the server
/// holding gigabytes of memory. The job object closes with the process.
#[cfg(windows)]
#[test]
fn the_server_dies_with_a_howl_that_exits_without_unwinding() {
    let _serial = one_server();
    let rig = Rig::new("orphan").installed();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "exiting_parent",
            "--exact",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("HOWLPC_EXITING_PARENT_ROOT", &rig.root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let ports = rig.ports();
    assert_eq!(ports.len(), 1, "the parent started one server");
    assert!(
        wait_until(|| !listening(ports[0])),
        "the server outlived its parent"
    );
}

/// The parent for the test above: starts the local model, then exits the
/// process without running any destructor.
#[test]
fn exiting_parent() {
    let Some(root) = std::env::var_os("HOWLPC_EXITING_PARENT_ROOT") else {
        return;
    };
    let rig = Rig {
        root: PathBuf::from(root),
    };
    let mut model = rig.model("ok");
    model.start().unwrap();
    let port = rig.ports()[0];
    assert!(listening(port));
    std::process::exit(0);
}

#[test]
fn a_missing_download_is_an_error_and_starts_nothing() {
    let _serial = one_server();
    let rig = Rig::new("missing");
    let mut model = rig.model("ok");
    assert_eq!(
        model.start(),
        Err(LocalModelError::NotDownloaded {
            item: "the llama.cpp runtime".into()
        })
    );
    let error = reply(&mut model).unwrap_err();
    assert!(error.contains("not downloaded"), "{error}");
    assert!(rig.ports().is_empty());
}

#[test]
fn too_little_free_memory_refuses_to_start() {
    let _serial = one_server();
    let rig = Rig::new("memory").installed();
    let mut model = rig.model_with("ok", 2 * GIB, Duration::from_secs(10));
    assert_eq!(
        model.start(),
        Err(LocalModelError::NotEnoughMemory {
            model: "Tiny".into(),
            needed: 3 * GIB,
            available: 2 * GIB,
        })
    );
    let error = reply(&mut model).unwrap_err();
    assert!(
        error.contains("3072 MB") && error.contains("2048 MB"),
        "{error}"
    );
    assert!(rig.ports().is_empty(), "nothing was started");
}

#[test]
fn a_server_that_exits_while_loading_is_reported_with_its_log() {
    let _serial = one_server();
    let rig = Rig::new("crash-start").installed();
    let mut model = rig.model("crash_on_start");
    match model.start() {
        Err(LocalModelError::Crashed(detail)) => {
            assert!(detail.contains("failed to load model"), "{detail}")
        }
        other => panic!("{other:?}"),
    }
    assert!(!model.is_running());
    assert_eq!(rig.ports().len(), 1, "the crash is not retried");
}

#[test]
fn a_server_that_never_gets_healthy_times_out_and_is_stopped() {
    let _serial = one_server();
    let rig = Rig::new("unhealthy").installed();
    let mut model = rig.model("never_healthy");
    assert_eq!(
        model.start(),
        Err(LocalModelError::StartTimeout(Duration::from_secs(5)))
    );
    let port = rig.ports()[0];
    assert!(wait_until(|| !listening(port)));
}

/// A different program already listening on a port, answering as a
/// llama-server would to a launch that does not hold its key: `/health` is
/// public, everything else gets 401. With `props` it answers `/props` without
/// checking a key, as a llama-server started without one does. It records
/// request lines only, never headers or keys.
struct StolenPort {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl StolenPort {
    fn hold() -> Self {
        Self::with_props(None)
    }

    fn answering_props(props: serde_json::Value) -> Self {
        Self::with_props(Some(props.to_string()))
    }

    fn with_props(props: Option<String>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&requests);
        let done = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => serve_stolen(stream, &seen, props.as_deref()),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for StolenPort {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_stolen(mut stream: TcpStream, seen: &Arc<Mutex<Vec<String>>>, props: Option<&str>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request_line = request_line.trim_end().to_owned();
    seen.lock().unwrap().push(request_line.clone());
    let (status, body) = if request_line.starts_with("GET /health ") {
        ("200 OK", r#"{"status":"ok"}"#)
    } else if request_line.starts_with("GET /props ") {
        match props {
            Some(props) => ("200 OK", props),
            None => (
                "401 Unauthorized",
                r#"{"error":{"message":"Invalid API Key","type":"authentication_error","code":401}}"#,
            ),
        }
    } else {
        (
            "401 Unauthorized",
            r#"{"error":{"message":"Invalid API Key","type":"authentication_error","code":401}}"#,
        )
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn model_picking_ports(rig: &Rig, mode: &str, ports: Vec<u16>) -> LocalModel {
    let config = rig.model(mode).config().clone();
    let queue = Arc::new(Mutex::new(ports));
    let pick = move || -> std::io::Result<u16> { Ok(queue.lock().unwrap().remove(0)) };
    rig.configured_on(config, mode, 6 * GIB, Some(Box::new(pick)))
}

#[test]
fn a_port_that_is_taken_is_retried_without_sending_a_model_request_to_the_other_listener() {
    let _serial = one_server();
    let rig = Rig::new("port-taken").installed();
    let stolen = StolenPort::hold();
    let occupied = stolen.port;
    let free = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut model = model_picking_ports(&rig, "ok", vec![occupied, occupied, free]);

    assert_eq!(model.warm(&mut || true), Ok(true));

    let seen = stolen.requests();
    let sent: Vec<_> = seen
        .iter()
        .filter(|line| !line.starts_with("GET /props "))
        .collect();
    assert!(
        sent.is_empty(),
        "the other listener got requests besides readiness probes: {seen:?}"
    );
    assert_eq!(rig.ports(), [occupied, occupied, free]);
    assert!(model.is_running());
    let states = rig.states();
    assert_eq!(states.len(), 1, "{states:?}");
    assert_eq!(
        rig.lines("slots.txt"),
        ["prime".to_owned(), format!("save {}", states[0])]
    );
}

#[test]
fn a_listener_that_does_not_require_a_key_is_not_trusted() {
    let _serial = one_server();
    let rig = Rig::new("port-open").installed();
    let stolen = StolenPort::answering_props(serde_json::json!({
        "model_path": LocalInstall::new(&rig.root).model_path(&TINY).to_string_lossy(),
        "build_info": "b13335",
        "is_sleeping": false,
    }));
    let occupied = stolen.port;
    let free = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let mut model = model_picking_ports(&rig, "ok", vec![occupied, free]);

    assert_eq!(model.warm(&mut || true), Ok(true));

    let seen = stolen.requests();
    let sent: Vec<_> = seen
        .iter()
        .filter(|line| !line.starts_with("GET /props "))
        .collect();
    assert!(
        sent.is_empty(),
        "the other listener got requests besides readiness probes: {seen:?}"
    );
    assert_eq!(rig.ports(), [occupied, free]);
}

#[test]
fn a_port_that_stays_taken_fails_after_three_attempts_without_a_model_request() {
    let _serial = one_server();
    let rig = Rig::new("port-given-up").installed();
    let stolen = StolenPort::hold();
    let occupied = stolen.port;
    let mut model = model_picking_ports(&rig, "ok", vec![occupied; 3]);

    let error = model.start().unwrap_err();

    assert!(
        matches!(&error, LocalModelError::Crashed(detail) if detail.contains("couldn't bind HTTP server socket")),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("the local model stopped unexpectedly")
    );
    let seen = stolen.requests();
    let sent: Vec<_> = seen
        .iter()
        .filter(|line| !line.starts_with("GET /props "))
        .collect();
    assert!(
        sent.is_empty(),
        "the other listener got requests besides readiness probes: {seen:?}"
    );
    assert_eq!(rig.ports(), [occupied; 3]);
    assert!(!model.is_running());
}

#[test]
fn a_crash_mid_reply_is_an_error_and_the_next_reply_restarts() {
    let _serial = one_server();
    let rig = Rig::new("crash-reply").installed();
    let mut model = rig.model("crash_mid_reply");
    let mut chunks = Vec::new();
    for chunk in model.reply(&prompt()) {
        chunks.push(chunk);
    }
    assert!(chunks[0].is_ok());
    let last = chunks.last().unwrap().clone().unwrap_err().text;
    assert!(last.contains("stopped unexpectedly"), "{last}");
    assert!(!model.is_running());

    let _ = reply(&mut model);
    assert_eq!(rig.ports().len(), 2, "started again");
}

#[test]
fn a_slow_reply_times_out() {
    let _serial = one_server();
    let rig = Rig::new("slow").installed();
    let mut model = rig.model_with("slow", 6 * GIB, Duration::from_secs(1));
    let error = reply(&mut model).unwrap_err();
    assert_eq!(
        error,
        LocalModelError::ReplyTimeout(Duration::from_secs(1)).to_string()
    );
}

#[test]
fn a_server_error_is_reported() {
    let _serial = one_server();
    let rig = Rig::new("error").installed();
    let mut model = rig.model("error");
    let error = reply(&mut model).unwrap_err();
    assert_eq!(
        error,
        "the local model failed: HTTP 400: failed to parse grammar"
    );
}

#[test]
fn the_planner_runs_a_task_on_the_local_model() {
    let _serial = one_server();
    let rig = Rig::new("planner").installed();
    let mut model = rig.model("ok");
    let trace = trace();
    let screen = FakeScreen::new(&trace, "Contact us", &[(14, "edit", "First name")]);
    let outcome = run_task(&mut model, &trace, &screen);
    assert_eq!(
        outcome,
        Outcome::Done("Typed Priya into First name.".into())
    );
    assert_eq!(screen.value(14), "Priya");
    let grammar = rig.requests()[0]["grammar"].as_str().unwrap().to_owned();
    assert!(grammar.contains(r#"control ::= "14""#), "{grammar}");
}

#[test]
fn local_model_failures_stop_the_task_without_acting() {
    let _serial = one_server();
    for (label, mode, installed, expected) in [
        ("p-missing", "ok", false, "not downloaded"),
        ("p-crash", "crash_mid_reply", true, "stopped unexpectedly"),
        ("p-error", "error", true, "failed to parse grammar"),
    ] {
        let mut rig = Rig::new(label);
        if installed {
            rig = rig.installed();
        }
        let mut model = rig.model(mode);
        let trace = trace();
        let screen = FakeScreen::new(&trace, "Contact us", &[(14, "edit", "First name")]);
        match run_task(&mut model, &trace, &screen) {
            Outcome::Stuck(Stuck::Model(message)) => {
                assert!(message.text.contains(expected), "{label}: {message}")
            }
            other => panic!("{label}: {other:?}"),
        }
        assert!(
            !trace.borrow().iter().any(|line| line.starts_with("exec ")),
            "{label}: {:?}",
            trace.borrow()
        );
        assert_eq!(screen.value(14), "");
    }
}

#[test]
fn a_warm_up_reads_the_planners_system_prompt_so_the_task_reads_only_its_own_part() {
    let _serial = one_server();
    let rig = Rig::new("warm").installed();
    let shared = SharedModel::default();
    let warmed = shared.warm_in_background(rig.model("ok")).join().unwrap();
    assert_eq!(warmed, Ok(true));
    let state = rig.states().remove(0);
    assert_eq!(
        rig.lines("slots.txt"),
        ["prime".to_owned(), format!("save {state}")]
    );
    assert!(rig.requests().is_empty(), "the warm-up sent no task");

    let mut local = shared.lock(rig.model("ok"), &|| false, &|| {}).unwrap();
    let trace = trace();
    let screen = FakeScreen::new(&trace, "Contact us", &[(14, "edit", "First name")]);
    assert_eq!(
        run_task(&mut local, &trace, &screen),
        Outcome::Done("Typed Priya into First name.".into())
    );
    assert_eq!(rig.ports().len(), 1, "the task used the warmed server");
    assert_eq!(
        rig.lines("slots.txt"),
        ["prime".to_owned(), format!("save {state}")],
        "the task's system prompt is the one the warm-up read"
    );
}

#[test]
fn a_task_waits_for_the_warm_up_and_a_stop_ends_the_wait() {
    let _serial = one_server();
    let rig = Rig::new("warm-wait").installed();
    let shared = SharedModel::default();
    let warming = shared.warm_in_background(rig.model("slow_load"));
    assert!(wait_until(|| rig.ports().len() == 1), "the warm-up started");

    let waited = std::cell::Cell::new(false);
    let stopped = shared.lock(rig.model("slow_load"), &|| true, &|| waited.set(true));
    assert!(stopped.is_none(), "a stop ends the wait");
    assert!(waited.get(), "the task said it waits for the model");
    drop(stopped);

    let local = shared.lock(rig.model("slow_load"), &|| false, &|| {});
    assert!(local.is_some());
    assert_eq!(warming.join().unwrap(), Ok(true));
    assert_eq!(rig.ports().len(), 1, "one server");
}

/// [`Rig::model`] whose shared server is stopped after `idle` without use.
fn stops_after(rig: &Rig, idle: Duration) -> LocalModel {
    let mut config = rig.model("ok").config().clone();
    config.idle_unload = idle;
    rig.configured(config, "ok", 6 * GIB)
}

#[test]
fn a_shared_model_nobody_uses_leaves_no_server_and_starts_checked_again() {
    let _serial = one_server();
    let idle = Duration::from_millis(500);
    let rig = Rig::new("shared-idle").installed();
    let shared = SharedModel::default();
    let lock = || {
        shared
            .lock(stops_after(&rig, idle), &|| false, &|| {})
            .unwrap()
    };
    let warmed = shared.warm_in_background(stops_after(&rig, idle));
    assert_eq!(warmed.join().unwrap(), Ok(true));
    let port = rig.ports()[0];
    assert!(
        wait_until(|| !listening(port)),
        "a server only warmed up is stopped too"
    );

    fs::write(rig.record("low-memory"), b"").unwrap();
    let error = reply(&mut lock()).unwrap_err();
    assert!(error.contains("needs 3072 MB of free memory"), "{error}");
    assert_eq!(rig.ports().len(), 1, "no server starts");

    fs::remove_file(rig.record("low-memory")).unwrap();
    assert_eq!(lock().warm(&mut || true), Ok(true));
    let ports = rig.ports();
    assert_eq!(ports.len(), 2);
    let state = rig.states().remove(0);
    assert_eq!(
        rig.lines("slots.txt"),
        [
            "prime".to_owned(),
            format!("save {state}"),
            format!("restore {state}")
        ],
        "the new server gets the saved state"
    );
    assert!(
        wait_until(|| !listening(ports[1])),
        "each later server is stopped as well"
    );
}

#[test]
fn a_stop_before_a_retired_model_loads_starts_no_server() {
    let _serial = one_server();
    let idle = Duration::from_millis(500);
    let rig = Rig::new("shared-stop").installed();
    let shared = SharedModel::default();
    let lock = || {
        shared
            .lock(stops_after(&rig, idle), &|| false, &|| {})
            .unwrap()
    };
    assert_eq!(reply(&mut lock()).unwrap(), REPLY.join("\n"));
    let port = rig.ports()[0];
    assert!(wait_until(|| !listening(port)), "the idle server is gone");
    let slots = rig.lines("slots.txt");

    fs::write(rig.record("low-memory"), b"").unwrap();
    assert_eq!(
        lock().warm(&mut || false),
        Ok(false),
        "a stopped task reports no problem with the model"
    );
    fs::remove_file(rig.record("low-memory")).unwrap();
    assert_eq!(lock().warm(&mut || false), Ok(false));
    let stopped: Vec<_> = lock().reply_if(&prompt(), &mut || false).collect();
    assert_eq!(stopped, [Err(ModelError::not_sent())]);
    assert_eq!(rig.ports().len(), 1, "no server starts");
    assert_eq!(rig.lines("slots.txt"), slots, "no warm-up");
    assert_eq!(rig.requests().len(), 1, "no task");

    assert_eq!(reply(&mut lock()).unwrap(), REPLY.join("\n"));
    assert_eq!(rig.ports().len(), 2, "the next task starts one again");
}

#[test]
fn a_stop_while_the_files_are_checked_starts_no_server() {
    let _serial = one_server();
    let rig = Rig::new("stop-checks").installed().draft(b"draft");
    let stop = Arc::new(AtomicBool::new(false));
    let launched = Arc::new(AtomicBool::new(false));
    let (checking, launching) = (stop.clone(), launched.clone());
    let mut model = LocalModel::with_hooks(
        rig.pair("ok").config().clone(),
        Box::new(move |installed, config, endpoint| {
            launching.store(true, Ordering::SeqCst);
            llama_command(installed, config, endpoint)
        }),
        Box::new(move || {
            checking.store(true, Ordering::SeqCst);
            Some(Memory {
                total: 8 * GIB,
                available: 6 * GIB,
            })
        }),
    );
    let warmed = model.warm(&mut || !stop.load(Ordering::SeqCst));
    assert_eq!(warmed, Ok(false));
    assert!(
        stop.load(Ordering::SeqCst),
        "the stop came during the checks"
    );
    assert!(!launched.load(Ordering::SeqCst), "no server starts");
}

#[test]
fn a_stop_while_the_log_is_set_up_starts_no_server() {
    let _serial = one_server();
    let idle = Duration::from_millis(500);
    let rig = Rig::new("stop-log").installed();
    let shared = SharedModel::default();
    let lock = || {
        shared
            .lock(stops_after(&rig, idle), &|| false, &|| {})
            .unwrap()
    };
    assert_eq!(reply(&mut lock()).unwrap(), REPLY.join("\n"));
    let port = rig.ports()[0];
    assert!(wait_until(|| !listening(port)), "the idle server is gone");
    let slots = rig.lines("slots.txt");

    let log = rig.record("llama-server.log");
    fs::remove_file(&log).unwrap();
    assert_eq!(lock().warm(&mut || !log.exists()), Ok(false));
    assert!(log.exists(), "the stop came once the log was there");
    assert_eq!(rig.ports().len(), 1, "no server starts");
    fs::remove_file(&log).unwrap();
    let stopped: Vec<_> = lock().reply_if(&prompt(), &mut || !log.exists()).collect();
    assert_eq!(stopped, [Err(ModelError::not_sent())]);
    assert!(log.exists(), "the stop came once the log was there");
    assert_eq!(rig.ports().len(), 1, "no server starts");
    assert_eq!(rig.lines("slots.txt"), slots, "no warm-up");
    assert_eq!(rig.requests().len(), 1, "no task");

    assert_eq!(reply(&mut lock()).unwrap(), REPLY.join("\n"));
    assert_eq!(rig.ports().len(), 2, "the next task starts one again");
}

#[test]
fn a_shared_model_in_use_keeps_its_server() {
    let _serial = one_server();
    let idle = Duration::from_millis(1500);
    let rig = Rig::new("shared-busy").installed();
    let shared = SharedModel::default();
    let lock = || {
        shared
            .lock(stops_after(&rig, idle), &|| false, &|| {})
            .unwrap()
    };
    let mut task = lock();
    reply(&mut task).unwrap();
    drop(task);

    let mut long_task = lock();
    thread::sleep(idle * 2);
    assert!(long_task.is_running(), "a held model is never stopped");
    drop(long_task);

    for _ in 0..3 {
        thread::sleep(idle / 2);
        reply(&mut lock()).unwrap();
    }
    assert_eq!(rig.ports().len(), 1, "one server for every task");
}

#[test]
fn a_stop_before_a_warm_up_sends_nothing() {
    let _serial = one_server();
    let rig = Rig::new("warm-stop").installed();
    let mut model = rig.model("ok");
    assert_eq!(model.warm(&mut || false), Ok(false));
    assert!(rig.lines("slots.txt").is_empty());
    assert!(rig.requests().is_empty());
}

fn run_task(
    model: &mut LocalModel,
    trace: &howlpc::planner::fakes::Trace,
    screen: &FakeScreen,
) -> Outcome {
    let mut task = Task::new("Type Priya into First name", Limits::default());
    let mut executor = screen.clone();
    let mut observer = screen.clone();
    let mut approver = ScriptedApprover::new(trace, &[]);
    let clock = FakeClock::default();
    let clock: &dyn Clock = &clock;
    task.run(&mut Boundaries {
        model,
        executor: &mut executor,
        observer: &mut observer,
        approver: &mut approver,
        inbox: &mut (),
        clock,
    })
}

/// The fake llama-server. Does nothing unless this binary was started by the
/// tests above with FAKE_LLAMA_PORT set.
#[test]
fn fake_llama_server() {
    let Ok(port) = std::env::var("FAKE_LLAMA_PORT") else {
        return;
    };
    let mode = std::env::var("FAKE_LLAMA_MODE").unwrap();
    let key = std::env::var(API_KEY_ENV).expect("the API key is passed in the environment");
    let requests = PathBuf::from(std::env::var("FAKE_LLAMA_REQUESTS").unwrap());
    let starts = PathBuf::from(std::env::var("FAKE_LLAMA_STARTS").unwrap());
    let slots = PathBuf::from(std::env::var("FAKE_LLAMA_SLOTS").unwrap());
    let state_dir = PathBuf::from(std::env::var("FAKE_LLAMA_STATE_DIR").unwrap());
    assert!(
        state_dir.is_dir(),
        "llama-server refuses a missing --slot-save-path"
    );
    append(&starts, &port);
    SLEEPING.store(false, Ordering::SeqCst);
    PROPS_SILENT.store(false, Ordering::SeqCst);
    if mode == "crash_on_start" {
        eprintln!("llama_model_load: error loading model\nmain: error: failed to load model");
        std::process::exit(3);
    }
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    });
    let started = Instant::now();
    let port = port.parse::<u16>().unwrap();
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(_) => {
            eprintln!("couldn't bind HTTP server socket, hostname: 127.0.0.1, port: {port}");
            std::process::exit(1);
        }
    };
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let mode = mode.clone();
        let key = key.clone();
        let requests = requests.clone();
        let slots = slots.clone();
        let state_dir = state_dir.clone();
        thread::spawn(move || {
            serve(
                stream,
                &mode,
                &key,
                Records {
                    requests: &requests,
                    slots: &slots,
                    state_dir: &state_dir,
                },
                started,
            )
        });
    }
}

fn append(path: &Path, line: &str) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

/// Whether the fake has unloaded its model as llama-server does after an idle
/// time. In mode "idle" it does so after every reply.
static SLEEPING: AtomicBool = AtomicBool::new(false);
/// Mode "silent_props": once the first reply has run, the fake stops answering
/// `/props` as a server that has become unwell does.
static PROPS_SILENT: AtomicBool = AtomicBool::new(false);

struct Records<'a> {
    requests: &'a Path,
    slots: &'a Path,
    state_dir: &'a Path,
}

fn serve(mut stream: TcpStream, mode: &str, key: &str, records: Records<'_>, started: Instant) {
    let requests = records.requests;
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    reader.read_line(&mut request_line).unwrap();
    let mut length = 0;
    let mut authorization = String::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => authorization = value.trim().to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();

    let respond = |stream: &mut TcpStream, status: &str, body: &str| {
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    };
    let loading = mode == "never_healthy"
        || (mode == "loading" && started.elapsed() < Duration::from_millis(300))
        || (mode == "slow_load" && started.elapsed() < Duration::from_millis(1500));
    if request_line.starts_with("GET /health ") {
        if loading {
            respond(
                &mut stream,
                "503 Service Unavailable",
                r#"{"error":{"message":"Loading model"}}"#,
            );
        } else {
            respond(&mut stream, "200 OK", r#"{"status":"ok"}"#);
        }
        return;
    }
    if loading {
        respond(
            &mut stream,
            "503 Service Unavailable",
            r#"{"error":{"message":"Loading model"}}"#,
        );
        return;
    }
    if authorization != format!("Bearer {key}") {
        respond(
            &mut stream,
            "401 Unauthorized",
            r#"{"error":{"message":"Invalid API Key"}}"#,
        );
        return;
    }
    if request_line.starts_with("GET /props ") {
        if mode == "silent_props" && PROPS_SILENT.load(Ordering::SeqCst) {
            respond(&mut stream, "500 Internal Server Error", "{}");
            return;
        }
        let arguments: Vec<String> = std::env::var("FAKE_LLAMA_ARGUMENTS")
            .unwrap()
            .split('\t')
            .map(str::to_owned)
            .collect();
        let props = serde_json::json!({
            "is_sleeping": SLEEPING.load(Ordering::SeqCst),
            "model_path": after(&arguments, "--model"),
            "build_info": "b13335",
            "total_slots": 1,
        });
        respond(&mut stream, "200 OK", &props.to_string());
        return;
    }
    // llama-server b13335 starts without speculation when it cannot use the
    // drafter it was given, and only this field says so.
    if request_line.starts_with("GET /slots ") {
        let asked = std::env::var("FAKE_LLAMA_ARGUMENTS")
            .unwrap()
            .contains("--spec-type\tdraft-dflash2");
        let slots = serde_json::json!([{
            "id": 0,
            "n_ctx": 4096,
            "speculative": asked
                && mode != "drafter_refused"
                && !requests.with_file_name("target-only").is_file(),
            "is_processing": false,
        }]);
        respond(&mut stream, "200 OK", &slots.to_string());
        return;
    }
    SLEEPING.store(false, Ordering::SeqCst);
    let body = String::from_utf8(body).unwrap();
    let json: serde_json::Value = serde_json::from_str(&body).unwrap();
    if let Some(action) = request_line
        .strip_prefix("POST /slots/0?action=")
        .and_then(|rest| rest.split_whitespace().next())
    {
        let file = json["filename"].as_str().unwrap();
        append(records.slots, &format!("{action} {file}"));
        let path = records.state_dir.join(file);
        let done = match action {
            "save" => fs::write(&path, b"state").is_ok(),
            "restore" => fs::read(&path).is_ok_and(|state| state == b"state"),
            _ => false,
        };
        if done {
            respond(&mut stream, "200 OK", r#"{"n_saved":1,"n_restored":1}"#);
        } else {
            respond(
                &mut stream,
                "400 Bad Request",
                r#"{"error":{"message":"Unable to restore slot"}}"#,
            );
        }
        return;
    }
    assert!(
        request_line.starts_with("POST /v1/chat/completions "),
        "{request_line}"
    );
    if json["stream"] == false {
        append(records.slots, "prime");
        if mode == "error" {
            respond(
                &mut stream,
                "400 Bad Request",
                r#"{"error":{"message":"bad"}}"#,
            );
        } else {
            respond(
                &mut stream,
                "200 OK",
                r#"{"choices":[{"message":{"content":"{"}}]}"#,
            );
        }
        return;
    }
    append(requests, &body);
    match mode {
        "error" => {
            respond(
                &mut stream,
                "400 Bad Request",
                r#"{"error":{"code":400,"message":"failed to parse grammar","type":"invalid_request_error"}}"#,
            );
            return;
        }
        "slow" => thread::sleep(Duration::from_secs(5)),
        _ => {}
    }
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
    );
    let event = |text: &str| {
        let chunk = serde_json::json!({"choices": [{"index": 0, "delta": {"content": text}}]});
        format!("data: {chunk}\n\n")
    };
    let _ = write!(
        stream,
        "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\"}}}}]}}\n\n"
    );
    let text = REPLY.join("\n");
    let (first, rest) = text.split_at(12);
    let _ = write!(stream, "{}", event(first));
    let _ = stream.flush();
    if mode == "crash_mid_reply" {
        thread::sleep(Duration::from_millis(100));
        std::process::exit(9);
    }
    if mode == "endless" {
        while stream.write_all(event("x").as_bytes()).is_ok() {
            thread::sleep(Duration::from_millis(10));
        }
        append(records.slots, "client gone");
        return;
    }
    for piece in rest.as_bytes().chunks(16) {
        let _ = write!(stream, "{}", event(std::str::from_utf8(piece).unwrap()));
    }
    if mode == "silent_props" {
        PROPS_SILENT.store(true, Ordering::SeqCst);
    }
    let _ = write!(stream, "data: [DONE]\n\n");
    if mode == "idle" {
        SLEEPING.store(true, Ordering::SeqCst);
    }
}

fn after<'a>(arguments: &'a [String], flag: &str) -> &'a str {
    let index = arguments
        .iter()
        .position(|argument| argument == flag)
        .unwrap_or_else(|| panic!("{flag} in {arguments:?}"));
    &arguments[index + 1]
}

#[test]
fn default_local_model_does_not_request_a_drafter() {
    let _serial = one_server();
    let default = LocalSettings::default_for(Some(16 * GIB));
    assert_eq!(default.active().unwrap().draft, None);

    let rig = Rig::new("no-draft").installed();
    let mut model = rig.model("ok");
    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    let arguments = rig.arguments();
    for word in ["draft", "spec", "flash-attn", "jinja"] {
        assert!(
            !arguments
                .iter()
                .any(|argument| argument.starts_with("--") && argument.contains(word)),
            "{word}: {arguments:?}"
        );
    }
}

#[test]
fn explicit_lfm3_pair_enables_dflash2() {
    let _serial = one_server();
    let rig = Rig::new("draft").installed().draft(b"draft");
    let saved = rig.record("local-model.json");
    fs::write(&saved, r#"{"enabled":true,"model":"LFM3-1.7B-DFlash2"}"#).unwrap();
    let settings = LocalSettingsFile::at(&saved).load().unwrap().unwrap();
    assert_eq!(settings.active(), Some(&LFM3_1_7B_DFLASH2));

    let mut model = rig.pair("ok");
    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    let arguments = rig.arguments();
    let models = rig.root.join("models");
    assert_eq!(
        Path::new(after(&arguments, "--model")),
        models.join("tiny.gguf")
    );
    assert_eq!(
        Path::new(after(&arguments, "--spec-draft-model")),
        models.join("tiny-draft.gguf")
    );
    assert_eq!(after(&arguments, "--spec-type"), "draft-dflash2");
    assert_eq!(after(&arguments, "--spec-draft-n-max"), "15");
    assert_eq!(after(&arguments, "--flash-attn"), "on");
    assert_eq!(after(&arguments, "--host"), "127.0.0.1");
    for flag in ["--jinja", "--offline"] {
        assert!(arguments.iter().any(|argument| argument == flag), "{flag}");
    }
}

#[test]
fn a_pair_that_cannot_draft_is_an_error_and_never_runs_the_model_alone() {
    let _serial = one_server();
    let rig = Rig::new("draft-refused").installed().draft(b"draft");
    let mut model = rig.pair("drafter_refused");
    let error = reply(&mut model).unwrap_err();
    assert!(
        error.contains("did not take the drafter of Tiny pair"),
        "{error}"
    );
    assert!(!model.is_running());
    let port = rig.ports()[0];
    assert!(wait_until(|| !listening(port)), "the server is stopped");
    assert!(rig.requests().is_empty(), "nothing was asked");
}

#[test]
fn a_missing_wrong_or_too_large_pair_starts_nothing() {
    let _serial = one_server();
    let missing = Rig::new("draft-missing").installed();
    let resized = Rig::new("draft-size").installed().draft(b"drafts");
    let swapped = Rig::new("draft-swapped").installed().draft(b"other");
    let target = Rig::new("draft-target").installed().draft(b"draft");
    fs::write(target.root.join("models").join("tiny.gguf"), b"ggml").unwrap();
    for (rig, expected) in [
        (&missing, "needs the file tiny-draft.gguf"),
        (&resized, "tiny-draft.gguf: the file is 6 bytes, expected 5"),
        (&swapped, "tiny-draft.gguf: its SHA-256 is not"),
        (&target, "tiny.gguf: its SHA-256 is not"),
    ] {
        let error = reply(&mut rig.pair("ok")).unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(rig.ports().is_empty(), "{expected}: a server started");
    }

    let install = LocalInstall::new(&missing.root);
    let mut progress = 0;
    let fetched = install.download(&PAIR, install.on_disk(&PAIR), |_| progress += 1);
    assert!(
        matches!(fetched, Err(LocalModelError::MissingFile { .. })),
        "{fetched:?}"
    );
    assert_eq!(progress, 0, "a pair is never downloaded");

    let rig = Rig::new("draft-memory").installed().draft(b"draft");
    let mut model = rig.spec_with(PAIR, "ok", 2 * GIB, Duration::from_secs(10));
    assert!(matches!(
        model.start(),
        Err(LocalModelError::NotEnoughMemory { .. })
    ));
    assert!(rig.ports().is_empty());
    let files = LFM3_1_7B_DFLASH2.bytes + LFM3_1_7B_DFLASH2.draft.unwrap().bytes;
    assert!(
        LFM3_1_7B_DFLASH2.min_available > files,
        "the limit covers both files"
    );
}

#[test]
fn lfm3_draft_preserves_planner_grammar_and_stop() {
    let _serial = one_server();
    let task = |rig: &Rig, model: &mut LocalModel| {
        let trace = trace();
        let screen = FakeScreen::new(&trace, "Contact us", &[(14, "edit", "First name")]);
        assert_eq!(
            run_task(model, &trace, &screen),
            Outcome::Done("Typed Priya into First name.".into())
        );
        assert_eq!(screen.value(14), "Priya");
        rig.requests().remove(0)
    };
    let alone = Rig::new("draft-off").installed();
    let paired = Rig::new("draft-on").installed().draft(b"draft");
    let request = task(&paired, &mut paired.pair("ok"));
    assert!(
        request["grammar"]
            .as_str()
            .unwrap()
            .contains(r#"control ::= "14""#)
    );
    assert_eq!(
        request,
        task(&alone, &mut alone.model("ok")),
        "a drafter changes nothing the model is asked"
    );

    let rig = Rig::new("draft-stop").installed().draft(b"draft");
    let mut model = rig.pair("endless");
    let refused: Vec<_> = model.reply_if(&prompt(), &mut || false).collect();
    assert_eq!(refused, [Err(ModelError::not_sent())]);
    assert!(rig.requests().is_empty(), "a stop before the request");

    let mut stream = model.reply(&prompt());
    assert!(stream.next().unwrap().is_ok());
    drop(stream);
    assert!(
        wait_until(|| rig.lines("slots.txt").contains(&"client gone".to_owned())),
        "a stop mid-reply reaches the server"
    );
    assert!(model.is_running());
}

/// A pair that answered one task and was then unloaded by its idle server.
fn idle_pair(label: &str) -> (Rig, LocalModel) {
    let rig = Rig::new(label).installed().draft(b"draft");
    let mut model = rig.pair("idle");
    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    assert!(model.is_running() && !model.is_loaded(), "idle");
    (rig, model)
}

/// The next task is refused with `expected` before the server sees any of it.
fn refuses_the_next_task(rig: &Rig, model: &mut LocalModel, expected: &str) {
    let slots = rig.lines("slots.txt");
    let answer = reply(model);
    assert!(
        answer.as_ref().is_err_and(|error| error.contains(expected)),
        "{expected}: {answer:?}"
    );
    assert_eq!(rig.requests().len(), 1, "{expected}: no second task");
    assert_eq!(rig.lines("slots.txt"), slots, "{expected}: no warm-up");
    assert!(!model.is_running(), "{expected}: nothing stays loaded");
}

#[test]
fn valid_pair_drafts_after_idle() {
    let _serial = one_server();
    let (rig, mut model) = idle_pair("idle-valid");
    let stopped: Vec<_> = model.reply_if(&prompt(), &mut || false).collect();
    assert_eq!(stopped, [Err(ModelError::not_sent())]);
    assert_eq!(
        rig.requests().len(),
        1,
        "a stop while it loads sends nothing"
    );

    assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    assert_eq!(rig.requests().len(), 2);
    let ports = rig.ports();
    assert_eq!(ports.len(), 2, "loaded again by a checked start");
    assert!(!listening(ports[0]), "the idle server is gone");
    assert_eq!(after(&rig.arguments(), "--spec-type"), "draft-dflash2");
    let state = rig.states().remove(0);
    assert_eq!(
        rig.lines("slots.txt"),
        [
            "prime".to_owned(),
            format!("save {state}"),
            format!("restore {state}")
        ]
    );
}

#[test]
fn idle_pair_refuses_changed_files_before_next_task() {
    let _serial = one_server();
    for (file, changed, original, expected) in [
        ("tiny.gguf", "ggml", "gguf", "tiny.gguf: its SHA-256"),
        (
            "tiny-draft.gguf",
            "other",
            "draft",
            "tiny-draft.gguf: its SHA-256",
        ),
        (
            "tiny-draft.gguf",
            "drafts",
            "draft",
            "is 6 bytes, expected 5",
        ),
    ] {
        let (rig, mut model) = idle_pair("idle-changed");
        let path = rig.root.join("models").join(file);
        fs::write(&path, changed).unwrap();
        refuses_the_next_task(&rig, &mut model, expected);
        assert_eq!(rig.ports().len(), 1, "{expected}: no server starts");

        fs::write(&path, original).unwrap();
        assert_eq!(reply(&mut model).unwrap(), REPLY.join("\n"));
    }
}

#[test]
fn idle_pair_refuses_low_memory_before_next_task() {
    let _serial = one_server();
    let (rig, mut model) = idle_pair("idle-memory");
    fs::write(rig.record("low-memory"), b"").unwrap();
    refuses_the_next_task(&rig, &mut model, "needs 3072 MB of free memory");
    assert_eq!(rig.ports().len(), 1, "no server starts");
}

#[test]
fn idle_pair_refuses_target_only_wake_before_next_task() {
    let _serial = one_server();
    let (rig, mut model) = idle_pair("idle-target-only");
    fs::write(rig.record("target-only"), b"").unwrap();
    refuses_the_next_task(&rig, &mut model, "did not take the drafter");
}

/// b13335 may fall asleep between the answer that it is awake and the next
/// request, once it has been idle for as long as it was told to wait.
#[test]
fn a_pair_near_its_idle_limit_is_checked_again_though_it_says_it_is_awake() {
    let _serial = one_server();
    let rig = Rig::new("idle-late").installed().draft(b"draft");
    let mut model = rig.pair("late_sleep");
    for _ in 0..3 {
        reply(&mut model).unwrap();
        thread::sleep(LATE_SLEEP / 2);
    }
    assert_eq!(rig.ports().len(), 1, "a pair in use keeps its server");
    assert_eq!(after(&rig.arguments(), "--sleep-idle-seconds"), "5");

    thread::sleep(LATE_SLEEP / 2);
    fs::write(rig.root.join("models").join("tiny-draft.gguf"), b"other").unwrap();
    let error = reply(&mut model).unwrap_err();
    assert!(error.contains("its SHA-256 is not"), "{error}");
    assert_eq!(rig.requests().len(), 3, "no fourth task");
}

#[test]
fn a_pair_that_does_not_say_it_is_awake_is_checked_again() {
    let _serial = one_server();
    let rig = Rig::new("idle-silent").installed().draft(b"draft");
    let mut model = rig.pair("silent_props");
    reply(&mut model).unwrap();
    fs::write(rig.root.join("models").join("tiny-draft.gguf"), b"other").unwrap();
    refuses_the_next_task(&rig, &mut model, "its SHA-256 is not");

    let ordinary = Rig::new("idle-silent-ordinary").installed();
    let mut model = ordinary.model("silent_props");
    reply(&mut model).unwrap();
    assert!(model.is_loaded());
    reply(&mut model).unwrap();
    assert_eq!(ordinary.ports().len(), 1, "other models keep their server");
}
