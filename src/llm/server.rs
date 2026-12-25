//! The managed llama.cpp server and the planner model on top of it.

use super::{
    catalog::{ModelSpec, QWEN3_5_4B},
    error::LocalModelError,
    install::{Installed, LocalInstall, hide_console_window},
    memory::{Memory, check_memory, system_memory},
};
use crate::planner::{Model, ModelError, Prompt, prompt};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    net::Ipv4Addr,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard, TryLockError, Weak},
    thread::{self, JoinHandle},
    time::{Duration, Instant, UNIX_EPOCH},
};
use ureq::Agent;

/// The only address the server listens on and the client talks to.
pub const HOST: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// llama-server reads its API key from this variable, which keeps the key
/// out of the process list.
pub const API_KEY_ENV: &str = "LLAMA_API_KEY";
const START_POLL: Duration = Duration::from_millis(10);
const LISTENING_PREFIX: &str = "listening on http://";
const LISTENING_ADDRESS: &str = "127.0.0.1:";
/// llama.cpp reads its log settings from these variables; they must not
/// change the server's output away from the line Howl reads the port from.
const LOG_ENV_PREFIX: &str = "LLAMA_ARG_LOG_";
const LOCK_POLL: Duration = Duration::from_millis(50);
const EXIT_GRACE: Duration = Duration::from_secs(1);
/// How long stopping or a crash waits for the server's output readers.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);
const LOG_FILE: &str = "llama-server.log";
/// How long the model, and the tray's voice recogniser, stay loaded after
/// their last use.
pub const IDLE_UNLOAD: Duration = Duration::from_secs(300);
/// Where the server keeps the system prompt's state between starts, under
/// the install root.
const PROMPT_STATE_DIR: &str = "prompt-state";
const PROMPT_STATE_EXT: &str = "bin";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalModelConfig {
    pub install: LocalInstall,
    pub model: ModelSpec,
    pub threads: usize,
    /// Context in tokens. The trial measured memory at 4096.
    pub context: u32,
    pub max_reply_tokens: u32,
    /// How long the server may take to load the model and report its address.
    pub start_timeout: Duration,
    /// How long one reply may take, prompt reading included. On an old
    /// laptop CPU the first reply of a task can take over a minute.
    pub reply_timeout: Duration,
    /// How long the server keeps the model loaded without requests.
    pub idle_unload: Duration,
}

impl LocalModelConfig {
    pub fn new(install: LocalInstall, model: ModelSpec) -> Self {
        let cores = thread::available_parallelism().map_or(2, usize::from);
        Self {
            install,
            model,
            threads: cores.clamp(1, 4),
            context: 4096,
            max_reply_tokens: 600,
            start_timeout: Duration::from_secs(180),
            reply_timeout: Duration::from_secs(240),
            idle_unload: IDLE_UNLOAD,
        }
    }
}

impl Default for LocalModelConfig {
    fn default() -> Self {
        let root = LocalInstall::default_root().unwrap_or_else(|| PathBuf::from("llm"));
        Self::new(LocalInstall::new(root), QWEN3_5_4B)
    }
}

/// Builds the server command from an install. Tests swap in a fake server.
pub type Launch = Box<dyn Fn(&Installed, &LocalModelConfig) -> Command + Send>;
pub type MemoryProbe = Box<dyn Fn() -> Option<Memory> + Send>;

/// The llama-server command line: loopback only, offline, one slot, no web
/// UI, no thinking, and weights left unrepacked to save memory. The server
/// binds its own free port and reports it on its output. It skips
/// llama-server's empty warm-up run: Howl's first request, the system prompt's
/// state or the prompt itself, follows at once. The model unloads after
/// `idle_unload` without requests and reloads on the next.
pub fn llama_command(installed: &Installed, config: &LocalModelConfig) -> Command {
    let mut command = Command::new(&installed.server);
    command
        .arg("--model")
        .arg(&installed.model)
        .args(["--host", &HOST.to_string()])
        .args(["--port", "0"])
        .args(["--log-verbosity", "3"])
        .args(["--ctx-size", &config.context.to_string()])
        .args(["--threads", &config.threads.to_string()])
        .args(["--parallel", "1"])
        .args(["--cache-ram", "0"])
        .args(["--reasoning", "off"])
        .args(["--fit", "off"])
        .args([
            "--sleep-idle-seconds",
            &config.idle_unload.as_secs().to_string(),
        ])
        .arg("--slot-save-path")
        .arg(prompt_state_dir(config))
        .args(["--no-repack", "--no-webui", "--no-warmup", "--offline"]);
    if let Some(draft) = &installed.draft {
        command
            .arg("--spec-draft-model")
            .arg(draft)
            .args(["--spec-type", "draft-dflash2"])
            .args(["--spec-draft-n-max", "15"])
            .args(["--flash-attn", "on"])
            .arg("--jinja");
    }
    if let Some(dir) = installed.server.parent() {
        command.current_dir(dir);
    }
    command
}

struct ServerOutput {
    port: Option<u16>,
    refused: Option<String>,
    /// Closed once the readers are left behind, so they cannot write into the
    /// log of a later start.
    log: Option<File>,
}

struct Server {
    child: Child,
    /// Kills the server when Howl exits in any way, even without unwinding.
    _job: job::KillOnClose,
    base: String,
    api_key: String,
    log: PathBuf,
    output: Arc<Mutex<ServerOutput>>,
    readers: Vec<JoinHandle<()>>,
    agent: Agent,
    installed: Installed,
    /// The saved state the slot holds, if it holds the system prompt's.
    prompt_state: Option<String>,
    /// When the last task it took was sent, or the server started.
    last_task: Instant,
}

impl Server {
    /// Whether the server unloaded the model after its idle time, if it says.
    /// The question itself does not wake it.
    fn sleeping(&self) -> Option<bool> {
        self.get("/props")?.get("is_sleeping")?.as_bool()
    }

    /// Whether the model that was checked is still the one loaded. A sleeping
    /// server loads its files again by itself, unchecked, on the next request,
    /// so a pair must say it is awake. It may fall asleep right after that, but
    /// not before `idle` has passed since its last task, so a fifth of `idle` is
    /// left for the next one to reach it.
    fn holds_model(&self, idle: Duration) -> bool {
        match self.installed.draft {
            None => self.sleeping() != Some(true),
            Some(_) => self.last_task.elapsed() < idle * 4 / 5 && self.sleeping() == Some(false),
        }
    }

    /// The JSON the server answers a GET of `path` with, if it does.
    fn get(&self, path: &str) -> Option<Value> {
        self.agent
            .get(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .config()
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .call()
            .ok()
            .filter(|response| response.status().as_u16() == 200)
            .and_then(|response| response.into_body().read_to_string().ok())
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    }

    /// Whether every slot drafts. A server that cannot use its drafter only
    /// logs that and runs the model alone.
    fn drafts(&self) -> bool {
        self.get("/slots").is_some_and(|slots| {
            slots.as_array().is_some_and(|slots| {
                !slots.is_empty() && slots.iter().all(|slot| slot["speculative"] == true)
            })
        })
    }

    fn post_ok(&self, path: &str, body: &Value) -> bool {
        self.agent
            .post(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .is_ok_and(|response| response.status().as_u16() == 200)
    }

    /// Put the system prompt's state in the slot, so the first reply after a
    /// start or an idle unload reads only the new part of its prompt. The
    /// state is restored from disk when saved before; otherwise the system
    /// prompt is read once on its own and its state saved. Any failure only
    /// costs time: the reply then reads the whole prompt.
    fn load_prompt_state(&mut self, dir: &Path, spec: &ModelSpec, system: &str) {
        let file = prompt_state_file(&self.installed, spec, system);
        let path = dir.join(&file);
        let action = |name: &str| format!("/slots/0?action={name}");
        let restored =
            path.is_file() && self.post_ok(&action("restore"), &json!({ "filename": file }));
        if !restored {
            let _ = fs::remove_file(&path);
            let system_only = Prompt {
                system: system.to_owned(),
                user: String::new(),
                image: None,
                grammar: String::new(),
            };
            let mut body = request_body(1, &system_only);
            body["stream"] = Value::Bool(false);
            if self.post_ok("/v1/chat/completions", &body)
                && self.post_ok(&action("save"), &json!({ "filename": file }))
            {
                remove_other_states(dir, &file);
            }
        }
        self.prompt_state = Some(file);
    }

    fn finish_output(&mut self) {
        let deadline = Instant::now() + OUTPUT_GRACE;
        loop {
            if self.readers.iter().all(JoinHandle::is_finished) {
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                let mut output = self
                    .output
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                output.log = None;
                break;
            }
            thread::sleep((deadline - now).min(Duration::from_millis(5)));
        }
        for reader in self.readers.drain(..) {
            if reader.is_finished() {
                let _ = reader.join();
            }
        }
    }

    /// Why the process is gone, if it is.
    fn exited(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => {
                self.finish_output();
                Some(crash_detail(&status.to_string(), &self.log))
            }
            Err(err) => Some(err.to_string()),
        }
    }

    /// Like [\`Server::exited\`], but gives a dying process a moment: its
    /// socket can close before the operating system reports it gone.
    fn exited_soon(&mut self) -> Option<String> {
        let started = Instant::now();
        loop {
            let exited = self.exited();
            if exited.is_some() || started.elapsed() >= EXIT_GRACE {
                return exited;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finish_output();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn prompt_state_dir(config: &LocalModelConfig) -> PathBuf {
    config.install.root.join(PROMPT_STATE_DIR)
}

/// The file name of the system prompt's saved state. It changes when the
/// runtime, the model file or the system prompt does, so a stale state is
/// never restored.
fn prompt_state_file(installed: &Installed, spec: &ModelSpec, system: &str) -> String {
    let (size, modified) = fs::metadata(&installed.model).map_or((0, 0), |meta| {
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos());
        (meta.len(), modified)
    });
    let identity = format!(
        "{}\n{}\n{size}\n{modified}\n{}\n{system}",
        installed.server.display(),
        installed.model.display(),
        spec.sha256,
    );
    let hash: String = digest(&SHA256, identity.as_bytes()).as_ref()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{hash}.{PROMPT_STATE_EXT}")
}

/// Delete every saved prompt state in `dir` except `keep`.
fn remove_other_states(dir: &Path, keep: &str) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        let stale = path.extension().is_some_and(|ext| ext == PROMPT_STATE_EXT)
            && path.file_name().is_some_and(|name| name != keep);
        if stale {
            let _ = fs::remove_file(path);
        }
    }
}

fn crash_detail(status: &str, log: &PathBuf) -> String {
    let text = fs::read_to_string(log).unwrap_or_default();
    let tail: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let tail = tail[tail.len().saturating_sub(3)..].join(" | ");
    let tail: String = tail.chars().take(300).collect();
    if tail.is_empty() {
        format!("the server {status}")
    } else {
        format!("the server {status}; last log lines: {tail}")
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Listening {
    None,
    Port(u16),
    Refused,
}

fn parse_listening(line: &str) -> Listening {
    let Some((_, address)) = line.trim().split_once(LISTENING_PREFIX) else {
        return Listening::None;
    };
    let Some(port) = address.strip_prefix(LISTENING_ADDRESS) else {
        return Listening::Refused;
    };
    if port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Listening::Refused;
    }
    match port.parse::<u16>() {
        Ok(port) if port != 0 => Listening::Port(port),
        _ => Listening::Refused,
    }
}

fn drain_output(pipe: impl Read, output: Arc<Mutex<ServerOutput>>) {
    let mut reader = BufReader::new(pipe);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let text = String::from_utf8_lossy(&line);
        let listening = parse_listening(&text);
        let mut state = output
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(log) = &mut state.log else {
            continue;
        };
        let _ = log.write_all(&line);
        match listening {
            Listening::None => {}
            Listening::Port(port) => {
                if state.port.is_none() && state.refused.is_none() {
                    state.port = Some(port);
                }
            }
            Listening::Refused => {
                if state.refused.is_none() {
                    state.refused = Some(text.trim().chars().take(300).collect());
                }
            }
        }
    }
}

/// A local model run by llama-server. It starts on the first reply (or on
/// [`LocalModel::start`]), checks the install and free memory first, and
/// stops when dropped. A crashed server is reported once and started again
/// on the next reply.
pub struct LocalModel {
    config: LocalModelConfig,
    launch: Launch,
    memory: MemoryProbe,
    server: Option<Server>,
}

impl LocalModel {
    pub fn new(config: LocalModelConfig) -> Self {
        Self::with_hooks(config, Box::new(llama_command), Box::new(system_memory))
    }

    pub fn with_hooks(config: LocalModelConfig, launch: Launch, memory: MemoryProbe) -> Self {
        Self {
            config,
            launch,
            memory,
            server: None,
        }
    }

    pub fn config(&self) -> &LocalModelConfig {
        &self.config
    }

    pub fn is_running(&mut self) -> bool {
        match &mut self.server {
            Some(server) => server.exited().is_none(),
            None => false,
        }
    }

    /// Whether the next reply can start without loading the model first: the
    /// server runs and has not unloaded the model after its idle time.
    pub fn is_loaded(&mut self) -> bool {
        match &mut self.server {
            Some(server) => {
                server.exited().is_none() && server.holds_model(self.config.idle_unload)
            }
            None => false,
        }
    }

    /// The server's process id while it runs.
    pub fn process_id(&self) -> Option<u32> {
        self.server.as_ref().map(|server| server.child.id())
    }

    /// Start the server and wait until it reports its listening address. Does
    /// nothing if it already runs, except that a pair whose server may have
    /// unloaded it is started anew, so every load of a pair is checked.
    pub fn start(&mut self) -> Result<(), LocalModelError> {
        self.start_if(&mut || true).map(drop)
    }

    /// [`LocalModel::start`], asking `may_start` before a new server's checks
    /// and again right before it starts, as reading a pair's files or opening
    /// the log can take a while. A no starts nothing and gives `false`.
    fn start_if(&mut self, may_start: &mut dyn FnMut() -> bool) -> Result<bool, LocalModelError> {
        if let Some(server) = &mut self.server {
            match server.exited() {
                None if server.installed.draft.is_none()
                    || server.holds_model(self.config.idle_unload) =>
                {
                    return Ok(true);
                }
                _ => self.server = None,
            }
        }
        if !may_start() {
            return Ok(false);
        }
        let installed = self.config.install.check(&self.config.model)?;
        check_memory(&self.config.model, (self.memory)())?;
        self.config.install.verify_pair(&self.config.model)?;

        fs::create_dir_all(prompt_state_dir(&self.config))
            .map_err(|err| LocalModelError::Disk(err.to_string()))?;
        let log = self.config.install.root.join(LOG_FILE);
        let api_key = new_api_key()?;
        let mut server = match self.start_server(&installed, api_key, &log, may_start)? {
            Some(server) => server,
            None => return Ok(false),
        };
        wait_listening(&mut server, self.config.start_timeout)?;
        if server.installed.draft.is_some() && !server.drafts() {
            return Err(LocalModelError::StartFailed(format!(
                "the llama.cpp runtime did not take the drafter of {}",
                self.config.model.name
            )));
        }
        self.server = Some(server);
        Ok(true)
    }

    fn start_server(
        &self,
        installed: &Installed,
        api_key: String,
        log: &Path,
        may_start: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Server>, LocalModelError> {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(log)
            .map_err(|err| LocalModelError::Disk(err.to_string()))?;
        let log_file = OpenOptions::new()
            .append(true)
            .open(log)
            .map_err(|err| LocalModelError::Disk(err.to_string()))?;
        if !may_start() {
            return Ok(None);
        }
        let mut command = (self.launch)(installed, &self.config);
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with(LOG_ENV_PREFIX)
            {
                command.env_remove(&name);
            }
        }
        command
            .env(API_KEY_ENV, &api_key)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console_window(&mut command);
        let mut child = command
            .spawn()
            .map_err(|err| LocalModelError::StartFailed(err.to_string()))?;
        let job = match job::KillOnClose::assign(&child) {
            Ok(job) => job,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(LocalModelError::StartFailed(format!(
                    "could not tie the server to Howl: {err}"
                )));
            }
        };
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(LocalModelError::StartFailed(
                "the server's output was not captured".into(),
            ));
        };
        let output = Arc::new(Mutex::new(ServerOutput {
            port: None,
            refused: None,
            log: Some(log_file),
        }));
        let stdout_output = Arc::clone(&output);
        let stdout_reader = thread::spawn(move || drain_output(stdout, stdout_output));
        let stderr_output = Arc::clone(&output);
        let stderr_reader = thread::spawn(move || drain_output(stderr, stderr_output));
        let agent: Agent = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(2)))
            .timeout_global(Some(self.config.reply_timeout))
            .build()
            .into();
        Ok(Some(Server {
            child,
            _job: job,
            base: String::new(),
            api_key,
            log: log.to_path_buf(),
            output,
            readers: vec![stdout_reader, stderr_reader],
            agent,
            installed: installed.clone(),
            prompt_state: None,
            last_task: Instant::now(),
        }))
    }

    /// Stop the server if it runs.
    pub fn stop(&mut self) {
        self.server = None;
    }

    /// Start the server and put the planner's system prompt in its slot, so
    /// a task started afterwards reads only its own part of the prompt. The
    /// planner gives a model that follows the grammar and sees no images the
    /// system prompt [`prompt::system`] without lookahead. `may_send` is asked
    /// as in [`LocalModel::complete`]; a no gives `false`.
    pub fn warm(&mut self, may_send: &mut dyn FnMut() -> bool) -> Result<bool, LocalModelError> {
        self.prepare(&prompt::system(false), may_send)
    }

    fn prepare(
        &mut self,
        system: &str,
        may_send: &mut dyn FnMut() -> bool,
    ) -> Result<bool, LocalModelError> {
        if !self.start_if(may_send)? {
            return Ok(false);
        }
        let dir = prompt_state_dir(&self.config);
        let server = self.server.as_mut().expect("started");
        if server.sleeping() == Some(true) {
            server.prompt_state = None;
        }
        if server.prompt_state.is_none() {
            if !may_send() {
                return Ok(false);
            }
            server.load_prompt_state(&dir, &self.config.model, system);
        }
        Ok(true)
    }

    /// Send `prompt` with its grammar and stream the reply text. A start and
    /// the system prompt's warm-up can take seconds, so `may_send` is asked
    /// before a server is started, immediately before the warm-up and again
    /// immediately before the request; a no does nothing more and gives
    /// `None`.
    pub fn complete(
        &mut self,
        prompt: &Prompt,
        may_send: &mut dyn FnMut() -> bool,
    ) -> Result<Option<ReplyStream<'_>>, LocalModelError> {
        if !self.prepare(&prompt.system, may_send)? || !may_send() {
            return Ok(None);
        }
        let body = request_body(self.config.max_reply_tokens, prompt);
        let timeout = self.config.reply_timeout;
        let server = self.server.as_mut().expect("started");
        let sent_at = Instant::now();
        let sent = server
            .agent
            .post(format!("{}/v1/chat/completions", server.base))
            .header("Authorization", format!("Bearer {}", server.api_key))
            .header("Content-Type", "application/json")
            .send(body.to_string());
        let response = match sent {
            Ok(response) => response,
            Err(err) => {
                let error = classify(server, &err.to_string(), is_timeout(&err), timeout);
                if matches!(error, LocalModelError::Crashed(_)) {
                    self.server = None;
                }
                return Err(error);
            }
        };
        let status = response.status().as_u16();
        if status != 200 {
            let mut text = String::new();
            let _ = response
                .into_body()
                .into_reader()
                .take(2000)
                .read_to_string(&mut text);
            return Err(LocalModelError::Server(format!(
                "HTTP {status}: {}",
                server_message(&text)
            )));
        }
        server.last_task = sent_at;
        let reader = BufReader::new(response.into_body().into_reader());
        Ok(Some(ReplyStream {
            reader: Box::new(reader),
            server: &mut self.server,
            timeout,
            finished: false,
        }))
    }
}

impl Drop for LocalModel {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Model for LocalModel {
    fn follows_grammar(&self) -> bool {
        true
    }

    fn reply<'a>(
        &'a mut self,
        prompt: &Prompt,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        self.reply_if(prompt, &mut || true)
    }

    fn reply_if<'a>(
        &'a mut self,
        prompt: &Prompt,
        may_send: &mut dyn FnMut() -> bool,
    ) -> Box<dyn Iterator<Item = Result<String, ModelError>> + 'a> {
        match self.complete(prompt, may_send) {
            Ok(Some(stream)) => Box::new(stream),
            Ok(None) => Box::new(std::iter::once(Err(ModelError::not_sent()))),
            Err(error) => Box::new(std::iter::once(Err(error.into()))),
        }
    }
}

/// The one local model a process keeps, shared by a warm-up in the
/// background and the tasks that use the model. Its server is stopped once
/// nobody has used it for [`LocalModelConfig::idle_unload`]: llama-server
/// unloads the model by itself then, but keeps hundreds of megabytes.
#[derive(Clone, Default)]
pub struct SharedModel(Arc<Mutex<Shared>>);

#[derive(Default)]
struct Shared {
    model: Option<LocalModel>,
    /// When the last user let go of the model.
    released: Option<Instant>,
    /// Whether a thread waits to stop the idle server.
    watched: bool,
}

/// The shared local model, held by one user at a time.
pub struct LocalGuard<'a> {
    held: MutexGuard<'a, Shared>,
    shared: &'a SharedModel,
}

impl SharedModel {
    /// Start `model` and read the system prompt on a thread of its own, so a
    /// first task does not wait for either unless it comes before they end.
    pub fn warm_in_background(
        &self,
        model: LocalModel,
    ) -> JoinHandle<Result<bool, LocalModelError>> {
        let shared = self.clone();
        thread::spawn(move || {
            let held = shared
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            shared.holding(held, model).warm(&mut || true)
        })
    }

    /// The shared model, once a warm-up or another user is done with it, as
    /// `model` configures it: a model with another configuration is stopped
    /// and replaced. `waiting` is called once if it must wait; a stop ends
    /// the wait with `None`.
    pub fn lock(
        &self,
        model: LocalModel,
        stopped: &dyn Fn() -> bool,
        waiting: &dyn Fn(),
    ) -> Option<LocalGuard<'_>> {
        let mut said = false;
        loop {
            match self.0.try_lock() {
                Ok(held) => return Some(self.holding(held, model)),
                Err(TryLockError::Poisoned(poisoned)) => {
                    return Some(self.holding(poisoned.into_inner(), model));
                }
                Err(TryLockError::WouldBlock) => {}
            }
            if !said {
                waiting();
                said = true;
            }
            if stopped() {
                return None;
            }
            thread::sleep(LOCK_POLL);
        }
    }

    fn holding<'a>(
        &'a self,
        mut held: MutexGuard<'a, Shared>,
        model: LocalModel,
    ) -> LocalGuard<'a> {
        if held
            .model
            .as_ref()
            .is_none_or(|kept| kept.config != model.config)
        {
            held.model = Some(model);
        }
        LocalGuard { held, shared: self }
    }
}

/// Stop the server of `shared` once it has been idle for as long as its model
/// allows. A user holding the model is waited for and starts the time again.
fn stop_when_idle(shared: &Weak<Mutex<Shared>>, mut wait: Duration) {
    loop {
        thread::sleep(wait);
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let mut held = shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let idle = held.released.map_or(Duration::ZERO, |at| at.elapsed());
        let left = held
            .model
            .as_ref()
            .map_or(Duration::ZERO, |model| model.config.idle_unload)
            .saturating_sub(idle);
        if left.is_zero() {
            if let Some(model) = &mut held.model {
                model.stop();
            }
            held.watched = false;
            return;
        }
        wait = left;
    }
}

impl Drop for LocalGuard<'_> {
    fn drop(&mut self) {
        self.held.released = Some(Instant::now());
        let Some(model) = &self.held.model else {
            return;
        };
        if model.server.is_none() || self.held.watched {
            return;
        }
        let idle = model.config.idle_unload;
        let shared = Arc::downgrade(&self.shared.0);
        self.held.watched = thread::Builder::new()
            .spawn(move || stop_when_idle(&shared, idle))
            .is_ok();
    }
}

impl Deref for LocalGuard<'_> {
    type Target = LocalModel;

    fn deref(&self) -> &LocalModel {
        self.held.model.as_ref().expect("held with a model")
    }
}

impl DerefMut for LocalGuard<'_> {
    fn deref_mut(&mut self) -> &mut LocalModel {
        self.held.model.as_mut().expect("held with a model")
    }
}

/// The streamed text of one reply. Dropping it closes the connection, which
/// makes llama-server stop generating.
pub struct ReplyStream<'a> {
    reader: Box<dyn BufRead + 'a>,
    server: &'a mut Option<Server>,
    timeout: Duration,
    finished: bool,
}

impl ReplyStream<'_> {
    fn fail(&mut self, error: LocalModelError) -> Option<Result<String, ModelError>> {
        self.finished = true;
        if matches!(error, LocalModelError::Crashed(_)) {
            *self.server = None;
        }
        Some(Err(error.into()))
    }
}

impl Iterator for ReplyStream<'_> {
    type Item = Result<String, ModelError>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.finished {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line);
            let error = match read {
                Ok(0) => {
                    let error = match self.server.as_mut().and_then(Server::exited_soon) {
                        Some(detail) => LocalModelError::Crashed(detail),
                        None => LocalModelError::Server("the reply ended without [DONE]".into()),
                    };
                    return self.fail(error);
                }
                Ok(_) => match parse_event(&line) {
                    Event::Skip => continue,
                    Event::Text(text) => return Some(Ok(text)),
                    Event::Done => {
                        self.finished = true;
                        return None;
                    }
                    Event::Error(message) => LocalModelError::Server(message),
                },
                Err(err) => {
                    let timed_out = err.kind() == io::ErrorKind::TimedOut
                        || err.to_string().to_lowercase().contains("timeout");
                    match self.server.as_mut() {
                        Some(server) => classify(server, &err.to_string(), timed_out, self.timeout),
                        None => LocalModelError::Server(err.to_string()),
                    }
                }
            };
            return self.fail(error);
        }
        None
    }
}

enum Event {
    Skip,
    Text(String),
    Done,
    Error(String),
}

/// One line of the server-sent event stream.
fn parse_event(line: &str) -> Event {
    let Some(data) = line.trim_end().strip_prefix("data:") else {
        return Event::Skip;
    };
    let data = data.trim();
    if data == "[DONE]" {
        return Event::Done;
    }
    let Ok(value) = serde_json::from_str::<Value>(data) else {
        return Event::Error(format!(
            "unreadable stream event: {}",
            data.chars().take(120).collect::<String>()
        ));
    };
    if let Some(error) = value.get("error") {
        return Event::Error(server_message(&error.to_string()));
    }
    match value
        .pointer("/choices/0/delta/content")
        .and_then(Value::as_str)
    {
        Some(text) if !text.is_empty() => Event::Text(text.to_owned()),
        _ => Event::Skip,
    }
}

fn server_message(text: &str) -> String {
    let message = serde_json::from_str::<Value>(text).ok().and_then(|value| {
        value
            .pointer("/error/message")
            .or_else(|| value.get("message"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    message
        .unwrap_or_else(|| text.trim().to_owned())
        .chars()
        .take(300)
        .collect()
}

fn request_body(max_tokens: u32, prompt: &Prompt) -> Value {
    let mut body = json!({
        "messages": [
            {"role": "system", "content": prompt.system},
            {"role": "user", "content": prompt.user},
        ],
        "stream": true,
        "temperature": 0,
        "top_k": 1,
        "max_tokens": max_tokens,
        "cache_prompt": true,
        "chat_template_kwargs": {"enable_thinking": false},
    });
    if !prompt.grammar.is_empty() {
        body["grammar"] = Value::String(prompt.grammar.clone());
    }
    body
}

fn classify(
    server: &mut Server,
    detail: &str,
    timed_out: bool,
    limit: Duration,
) -> LocalModelError {
    if timed_out {
        return match server.exited() {
            Some(exit) => LocalModelError::Crashed(exit),
            None => LocalModelError::ReplyTimeout(limit),
        };
    }
    match server.exited_soon() {
        Some(exit) => LocalModelError::Crashed(exit),
        None => LocalModelError::Server(detail.to_owned()),
    }
}

fn is_timeout(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Timeout(_) => true,
        ureq::Error::Io(err) => err.kind() == io::ErrorKind::TimedOut,
        _ => false,
    }
}

fn wait_listening(server: &mut Server, limit: Duration) -> Result<(), LocalModelError> {
    let started = Instant::now();
    loop {
        if let Some(detail) = server.exited() {
            return Err(LocalModelError::Crashed(detail));
        }
        let (port, refused) = {
            let output = server
                .output
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (output.port, output.refused.clone())
        };
        if let Some(line) = refused {
            server.stop();
            return Err(LocalModelError::StartFailed(format!(
                "the server reported an unusable listening address: {line}"
            )));
        }
        if let Some(port) = port {
            server.base = format!("http://{HOST}:{port}");
            return Ok(());
        }
        if started.elapsed() >= limit {
            server.stop();
            return Err(LocalModelError::StartTimeout(limit));
        }
        thread::sleep(START_POLL);
    }
}

#[cfg(windows)]
mod job {
    use std::{ffi::c_void, io, os::windows::io::AsRawHandle, process::Child};
    use windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE},
            System::JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
        },
        core::PCWSTR,
    };

    /// A job object that kills its processes when its last handle closes,
    /// which Windows does when Howl exits, crashes or is killed.
    pub struct KillOnClose(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread, and only
    // `Drop` uses this one.
    #[allow(unsafe_code)]
    unsafe impl Send for KillOnClose {}

    impl KillOnClose {
        #[allow(unsafe_code)]
        pub fn assign(child: &Child) -> io::Result<Self> {
            // SAFETY: no security attributes and no name; the handle is owned
            // by the returned value and closed on drop.
            let job = Self(unsafe { CreateJobObjectW(None, PCWSTR::null()) }?);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `limits` is a valid JOBOBJECT_EXTENDED_LIMIT_INFORMATION of
            // the given size, and `job.0` is a valid job handle.
            unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            }?;
            // SAFETY: both handles are valid; the child's handle is owned by
            // `child`, which outlives this call.
            unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) }?;
            Ok(job)
        }
    }

    impl Drop for KillOnClose {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateJobObjectW and is closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Elsewhere the server is stopped only by [`LocalModel::stop`] and drop.
#[cfg(not(windows))]
mod job {
    use std::{io, process::Child};

    pub struct KillOnClose;

    impl KillOnClose {
        pub fn assign(_: &Child) -> io::Result<Self> {
            Ok(Self)
        }
    }
}

fn new_api_key() -> Result<String, LocalModelError> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| LocalModelError::StartFailed("could not create an API key".into()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::catalog::QWEN3_5_4B;

    fn config() -> LocalModelConfig {
        LocalModelConfig::new(LocalInstall::new("/llm"), QWEN3_5_4B)
    }

    #[test]
    fn the_server_listens_on_loopback_only_and_stays_offline() {
        let installed = Installed {
            server: PathBuf::from("/llm/llama-b13335/llama-server"),
            model: PathBuf::from("/llm/models/Qwen3.5-4B-Q3_K_M.gguf"),
            draft: None,
        };
        let command = llama_command(&installed, &config());
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let after = |flag: &str| {
            let index = args.iter().position(|arg| arg == flag).unwrap();
            args[index + 1].clone()
        };
        assert_eq!(after("--host"), "127.0.0.1");
        assert_eq!(after("--port"), "0");
        assert_eq!(after("--log-verbosity"), "3");
        assert_eq!(after("--ctx-size"), "4096");
        assert_eq!(after("--model"), "/llm/models/Qwen3.5-4B-Q3_K_M.gguf");
        assert_eq!(after("--sleep-idle-seconds"), "300");
        assert_eq!(
            PathBuf::from(after("--slot-save-path")),
            PathBuf::from("/llm").join("prompt-state")
        );
        for flag in ["--offline", "--no-repack", "--no-webui", "--no-warmup"] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}");
        }
        for flag in ["-hf", "--hf-repo", "--model-url", "-mu", "--api-key"] {
            assert!(!args.iter().any(|arg| arg == flag), "{flag}");
        }
    }

    #[test]
    fn the_request_carries_the_grammar_and_no_thinking() {
        let prompt = Prompt {
            system: "sys".into(),
            user: "user".into(),
            image: None,
            grammar: "root ::= \"x\"".into(),
        };
        let body = request_body(config().max_reply_tokens, &prompt);
        assert_eq!(body["grammar"], "root ::= \"x\"");
        assert_eq!(body["stream"], true);
        assert_eq!(body["temperature"], 0);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["messages"][0]["content"], "sys");
        assert_eq!(body["messages"][1]["content"], "user");
        assert!(LocalModel::new(config()).follows_grammar());
    }

    #[test]
    fn reads_the_listening_address_from_the_servers_output() {
        assert_eq!(
            parse_listening("listening on http://127.0.0.1:50031"),
            Listening::Port(50031)
        );
        assert_eq!(
            parse_listening(
                "0.01.150.340 I srv  server_on_li: listening on http://127.0.0.1:50031\r"
            ),
            Listening::Port(50031)
        );
        assert_eq!(
            parse_listening("listening on http://0.0.0.0:50031"),
            Listening::Refused
        );
        assert_eq!(
            parse_listening("listening on http://localhost:50031"),
            Listening::Refused
        );
        assert_eq!(
            parse_listening("listening on http://127.0.0.1:0"),
            Listening::Refused
        );
        assert_eq!(
            parse_listening("listening on http://127.0.0.1:50031 extra"),
            Listening::Refused
        );
        assert_eq!(parse_listening("model loaded"), Listening::None);
    }

    #[test]
    fn reads_the_event_stream() {
        assert!(matches!(
            parse_event("data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"st\"}}]}\n"),
            Event::Text(text) if text == "{\"st"
        ));
        assert!(matches!(parse_event("data: [DONE]\n"), Event::Done));
        assert!(matches!(parse_event("\n"), Event::Skip));
        assert!(matches!(
            parse_event("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}"),
            Event::Skip
        ));
        assert!(matches!(
            parse_event("data: {\"error\":{\"message\":\"bad grammar\"}}"),
            Event::Error(message) if message == "bad grammar"
        ));
    }
}
