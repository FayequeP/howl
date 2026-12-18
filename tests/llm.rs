//! The local model against a fake llama-server: this test binary started
//! again as a child process that runs only `fake_llama_server`.

use howlpc::{
    llm::{
        LocalInstall, LocalModel, LocalModelConfig, LocalModelError, Memory, ModelSpec,
        catalog::{GIB, RUNTIME_FILES},
        server::{API_KEY_ENV, Endpoint, SharedModel, llama_command},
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
    sync::atomic::{AtomicBool, Ordering},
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
        let slots = self.record("slots.txt");
        LocalModel::with_hooks(
            config,
            Box::new(move |installed, config, endpoint: Endpoint| {
                let real = llama_command(installed, config, endpoint);
                let args: Vec<_> = real.get_args().collect();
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
                    .env("FAKE_LLAMA_REQUESTS", &requests)
                    .env("FAKE_LLAMA_STARTS", &starts)
                    .env("FAKE_LLAMA_SLOTS", &slots)
                    .env("FAKE_LLAMA_STATE_DIR", state_dir);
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
    let rig = Rig::new("cold-no").installed();
    let mut model = rig.model("loading");
    let mut when_asked = Vec::new();

    let reply: Vec<_> = model
        .reply_if(&prompt(), &mut || {
            when_asked.push((rig.ports().len(), rig.lines("slots.txt")));
            when_asked.len() == 1
        })
        .collect();

    assert_eq!(reply, [Err(ModelError::not_sent())]);
    assert_eq!(
        when_asked.len(),
        2,
        "asked before the warm-up and the reply"
    );
    let (servers, warm_up) = &when_asked[1];
    assert_eq!(*servers, 1, "asked after the server started");
    assert_eq!(warm_up[0], "prime", "asked after the warm-up: {warm_up:?}");
    assert!(model.is_running());
    assert!(rig.requests().is_empty(), "the server got no request");
}

#[test]
fn a_stop_before_the_model_is_asked_sends_no_warm_up() {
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
    let last = chunks.last().unwrap().clone().unwrap_err().text;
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

#[test]
fn a_stop_before_a_warm_up_sends_nothing() {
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
    if request_line.starts_with("GET /health ") {
        let loading = mode == "never_healthy"
            || (mode == "loading" && started.elapsed() < Duration::from_millis(300))
            || (mode == "slow_load" && started.elapsed() < Duration::from_millis(1500));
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
    if authorization != format!("Bearer {key}") {
        respond(
            &mut stream,
            "401 Unauthorized",
            r#"{"error":{"message":"Invalid API Key"}}"#,
        );
        return;
    }
    if request_line.starts_with("GET /props ") {
        let props = serde_json::json!({"is_sleeping": SLEEPING.load(Ordering::SeqCst)});
        respond(&mut stream, "200 OK", &props.to_string());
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
    for piece in rest.as_bytes().chunks(16) {
        let _ = write!(stream, "{}", event(std::str::from_utf8(piece).unwrap()));
    }
    let _ = write!(stream, "data: [DONE]\n\n");
    if mode == "idle" {
        SLEEPING.store(true, Ordering::SeqCst);
    }
}
