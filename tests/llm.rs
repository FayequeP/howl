//! The local model against a fake llama-server: this test binary started
//! again as a child process that runs only `fake_llama_server`.

use howlpc::{
    llm::{
        LocalInstall, LocalModel, LocalModelConfig, LocalModelError, Memory, ModelSpec,
        catalog::{GIB, RUNTIME_FILES},
        server::{API_KEY_ENV, Endpoint},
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
};

const REPLY: [&str; 3] = [
    r#"{"step":1,"goal":"First name is Priya"}"#,
    r#"{"act":1,"step":1,"do":"type","control":14,"text":"Priya"}"#,
    r#"{"done":"Typed Priya into First name."}"#,
];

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

    fn record(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn model_with(&self, mode: &str, free: u64, reply_timeout: Duration) -> LocalModel {
        let mut config = LocalModelConfig::new(LocalInstall::new(&self.root), TINY);
        config.start_timeout = Duration::from_secs(5);
        config.reply_timeout = reply_timeout;
        let mode = mode.to_owned();
        let requests = self.record("requests.jsonl");
        let starts = self.record("starts.txt");
        LocalModel::with_hooks(
            config,
            Box::new(move |_, _, endpoint: Endpoint| {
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
                    .env("FAKE_LLAMA_REQUESTS", &requests)
                    .env("FAKE_LLAMA_STARTS", &starts);
                command
            }),
            Box::new(move || {
                Some(Memory {
                    total: 8 * GIB,
                    available: free,
                })
            }),
        )
    }

    fn model(&self, mode: &str) -> LocalModel {
        self.model_with(mode, 6 * GIB, Duration::from_secs(10))
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.record("requests.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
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
        grammar: "root ::= \"x\"".into(),
    }
}

fn reply(model: &mut LocalModel) -> Result<String, String> {
    let mut text = String::new();
    for chunk in model.reply(&prompt()) {
        text.push_str(&chunk.map_err(|error| error.0)?);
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

#[test]
fn starts_the_server_streams_a_constrained_reply_and_stops() {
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

#[test]
fn a_no_after_a_cold_start_sends_nothing() {
    let rig = Rig::new("cold-no").installed();
    let mut model = rig.model("loading");
    let mut started_when_asked = Vec::new();

    let reply: Vec<_> = model
        .reply_if(&prompt(), &mut || {
            started_when_asked.push(rig.ports().len());
            false
        })
        .collect();

    assert_eq!(reply, [Err(ModelError::not_sent())]);
    assert_eq!(
        started_when_asked,
        [1],
        "asked once, after the server started"
    );
    assert!(model.is_running());
    assert!(rig.requests().is_empty(), "the server got no request");
}

#[test]
fn proxy_variables_never_route_the_local_model_through_a_proxy() {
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
    let rig = Rig::new("crash-start").installed();
    let mut model = rig.model("crash_on_start");
    match model.start() {
        Err(LocalModelError::Crashed(detail)) => {
            assert!(detail.contains("failed to load model"), "{detail}")
        }
        other => panic!("{other:?}"),
    }
    assert!(!model.is_running());
}

#[test]
fn a_server_that_never_gets_healthy_times_out_and_is_stopped() {
    let rig = Rig::new("unhealthy").installed();
    let mut model = rig.model("never_healthy");
    assert_eq!(
        model.start(),
        Err(LocalModelError::StartTimeout(Duration::from_secs(5)))
    );
    let port = rig.ports()[0];
    assert!(wait_until(|| !listening(port)));
}

#[test]
fn a_crash_mid_reply_is_an_error_and_the_next_reply_restarts() {
    let rig = Rig::new("crash-reply").installed();
    let mut model = rig.model("crash_mid_reply");
    let mut chunks = Vec::new();
    for chunk in model.reply(&prompt()) {
        chunks.push(chunk);
    }
    assert!(chunks[0].is_ok());
    let last = chunks.last().unwrap().clone().unwrap_err().0;
    assert!(last.contains("stopped unexpectedly"), "{last}");
    assert!(!model.is_running());

    let _ = reply(&mut model);
    assert_eq!(rig.ports().len(), 2, "started again");
}

#[test]
fn a_slow_reply_times_out() {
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
                assert!(message.contains(expected), "{label}: {message}")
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
    append(&starts, &port);
    if mode == "crash_on_start" {
        eprintln!("llama_model_load: error loading model\nmain: error: failed to load model");
        std::process::exit(3);
    }
    thread::spawn(|| {
        thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    });
    let started = Instant::now();
    let listener = TcpListener::bind(("127.0.0.1", port.parse::<u16>().unwrap())).unwrap();
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let mode = mode.clone();
        let key = key.clone();
        let requests = requests.clone();
        thread::spawn(move || serve(stream, &mode, &key, &requests, started));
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

fn serve(mut stream: TcpStream, mode: &str, key: &str, requests: &Path, started: Instant) {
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
    if request_line.starts_with("GET /health ") {
        let loading = mode == "never_healthy"
            || (mode == "loading" && started.elapsed() < Duration::from_millis(300));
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
    assert!(
        request_line.starts_with("POST /v1/chat/completions "),
        "{request_line}"
    );
    if authorization != format!("Bearer {key}") {
        respond(
            &mut stream,
            "401 Unauthorized",
            r#"{"error":{"message":"Invalid API Key"}}"#,
        );
        return;
    }
    append(requests, &String::from_utf8(body).unwrap());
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
    for piece in rest.as_bytes().chunks(16) {
        let _ = write!(stream, "{}", event(std::str::from_utf8(piece).unwrap()));
    }
    let _ = write!(stream, "data: [DONE]\n\n");
}
