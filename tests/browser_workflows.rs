use std::{
    cell::RefCell,
    env, fs,
    io::{self, BufRead, BufReader, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use zipline::{
    actions::contract::Route,
    app::{
        driver::{BrowserTarget, UiDriver},
        session::{AppSession, StepReport, UserIo},
    },
    bench::runner::measure_process_memory,
    brain::{CredentialStore, DisabledBrain},
    browser::{CdpConfig, contract::Browser},
    ocr::NoOcr,
    overlay::NoOverlay,
    safety::AuditedPolicy,
    skills::FileSkills,
    verification::contract::Verification,
};

struct Task {
    page: &'static str,
    id: &'static str,
    outcome: (&'static str, &'static str),
    commands: &'static [&'static str],
}

const TASKS: &[Task] = &[
    Task {
        page: "search",
        id: "bicycle",
        outcome: ("search", "bicycle:1"),
        commands: &[
            "Please enter bicycle in the Search query field",
            "Press Search",
        ],
    },
    Task {
        page: "search",
        id: "weather",
        outcome: ("search", "weather:1"),
        commands: &[
            "Zipline, type weather into Search query",
            "Click the Search button",
        ],
    },
    Task {
        page: "search",
        id: "missing",
        outcome: ("search", "spacecraft:0"),
        commands: &["Set Search query to spacecraft", "Tap Search"],
    },
    Task {
        page: "search",
        id: "wildflowers",
        outcome: ("open-result", "Wildflower guide"),
        commands: &[
            "Type wildflower into Search query",
            "Press Search",
            "Open the Wildflower guide link",
        ],
    },
    Task {
        page: "search",
        id: "timetable",
        outcome: ("open-result", "Train timetable"),
        commands: &[
            "Write train in Search query",
            "Press Search",
            "Open Train timetable",
        ],
    },
    Task {
        page: "forms",
        id: "basic",
        outcome: ("register", "Alex Morgan|alex@example.com|Painting||false"),
        commands: &[
            "Type Alex Morgan into Full name",
            "Enter alex@example.com in Email address",
            "Click Submit registration",
        ],
    },
    Task {
        page: "forms",
        id: "workshop",
        outcome: ("register", "Sam Lee|sam@example.com|Pottery||false"),
        commands: &[
            "Set Full name to Sam Lee",
            "Set Email address to sam@example.com",
            "Select Pottery",
            "Press Submit registration",
        ],
    },
    Task {
        page: "forms",
        id: "notes",
        outcome: (
            "register",
            "Robin Hall|robin@example.com|Painting|Step-free access|false",
        ),
        commands: &[
            "Type Robin Hall into Full name",
            "Type robin@example.com into Email address",
            "Write Step-free access into Notes",
            "Press Submit registration",
        ],
    },
    Task {
        page: "forms",
        id: "newsletter",
        outcome: ("register", "Taylor Park|taylor@example.com|Painting||true"),
        commands: &[
            "Type Taylor Park into Full name",
            "Enter taylor@example.com in Email address",
            "Toggle the Newsletter checkbox",
            "Press Submit registration",
        ],
    },
    Task {
        page: "forms",
        id: "correct",
        outcome: ("register", "Jamie Chen|jamie@example.com|Painting||false"),
        commands: &[
            "Enter Jamie Chen in Full name",
            "Enter typo@example.com in Email address",
            "Clear the Email address field",
            "Enter jamie@example.com in Email address",
            "Press Submit registration",
        ],
    },
    Task {
        page: "mail",
        id: "read",
        outcome: ("read", "true"),
        commands: &["Click Open weekend plans"],
    },
    Task {
        page: "mail",
        id: "unread",
        outcome: ("unread", "true"),
        commands: &["Click Open weekend plans", "Please click Mark as unread"],
    },
    Task {
        page: "mail",
        id: "star",
        outcome: ("star", "true"),
        commands: &["Click Open weekend plans", "Click the Star message button"],
    },
    Task {
        page: "mail",
        id: "archive",
        outcome: ("archive", "true"),
        commands: &["Click Open weekend plans", "Click Archive message"],
    },
    Task {
        page: "mail",
        id: "draft",
        outcome: (
            "draft",
            "{\"recipient\":\"alex@example.com\",\"subject\":\"Picnic\",\"body\":\"Bring a blanket\"}",
        ),
        commands: &[
            "Please press Compose",
            "Type alex@example.com into Recipient",
            "Enter Picnic in Subject",
            "Write Bring a blanket in Message body",
            "Click Save draft",
        ],
    },
    Task {
        page: "shop",
        id: "mug",
        outcome: ("add", "mug:1"),
        commands: &["Please click Add mug to cart"],
    },
    Task {
        page: "shop",
        id: "tea",
        outcome: ("add", "tea:1"),
        commands: &["Tap Add tea to cart"],
    },
    Task {
        page: "shop",
        id: "two",
        outcome: ("view", "mug:1,tea:1"),
        commands: &[
            "Click Add mug to cart",
            "Click Add tea to cart",
            "Open View cart",
        ],
    },
    Task {
        page: "shop",
        id: "quantity",
        outcome: ("view", "mug:2"),
        commands: &[
            "Click Add mug to cart",
            "Click Add mug to cart",
            "Press View cart",
        ],
    },
    Task {
        page: "shop",
        id: "remove",
        outcome: ("remove", "tea:1"),
        commands: &[
            "Click Add mug to cart",
            "Click Add tea to cart",
            "Press View cart",
            "Click Remove mug",
        ],
    },
];

const HTML: &str = include_str!("browser_workflows.html");
const WAIT: Duration = Duration::from_secs(3);
type Outcome = (String, String, String);

struct Site {
    base: String,
    rx: Receiver<Outcome>,
    stop: Sender<()>,
    server: Option<JoinHandle<()>>,
}

impl Site {
    fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = listener.local_addr()?;
        let (tx, rx) = mpsc::channel();
        let (stop, shutdown) = mpsc::channel();
        let server = thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                if shutdown.try_recv().is_ok() {
                    break;
                }
                let _ = serve(stream, &tx);
            }
        });
        Ok(Self {
            base: format!("http://{addr}"),
            rx,
            stop,
            server: Some(server),
        })
    }

    fn wait_for(&self, path: &str, expected: (&str, &str)) -> Result<(), String> {
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        while let Ok((actual_path, action, value)) = self
            .rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if actual_path == path {
                if (action.as_str(), value.as_str()) == expected {
                    return Ok(());
                }
                seen.push((action, value));
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        Err(format!("expected {expected:?}; observed {seen:?}"))
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        let _ = TcpStream::connect(self.base.trim_start_matches("http://"));
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
    }
}

fn serve(mut stream: TcpStream, outcomes: &Sender<Outcome>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut request = line.split_whitespace();
    let method = request.next().unwrap_or_default();
    let target = request.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let task_path = path.strip_suffix("/outcome").unwrap_or(path);
    let known = TASKS
        .iter()
        .any(|task| task_path == format!("/{}/{}", task.page, task.id));
    let (status, body) = match method {
        "GET" if path == "/ready" => ("200 OK", "<!doctype html><title>Ready</title>"),
        "GET" if known && task_path == path => ("200 OK", HTML),
        "POST" if known && task_path != path => {
            let data: std::collections::HashMap<_, _> =
                form_urlencoded::parse(query.as_bytes()).collect();
            if let (Some(action), Some(value)) = (data.get("action"), data.get("value")) {
                let _ = outcomes.send((task_path.into(), action.to_string(), value.to_string()));
                ("204 No Content", "")
            } else {
                ("400 Bad Request", "")
            }
        }
        _ => ("404 Not Found", ""),
    };
    while {
        let mut header = String::new();
        reader.read_line(&mut header)? != 0 && header != "\r\n"
    } {}
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "zipline-browser-workflows-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        for _ in 0..20 {
            match fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return,
                Err(_) => thread::sleep(Duration::from_millis(50)),
            }
        }
        eprintln!(
            "Could not remove browser workflow workspace: {}",
            self.0.display()
        );
    }
}

struct FixtureIo {
    task: &'static str,
    command: &'static str,
}

impl UserIo for FixtureIo {
    fn read_line(&mut self, _: &str) -> io::Result<Option<String>> {
        Ok(None)
    }

    fn confirm(&mut self, prompt: &str) -> io::Result<bool> {
        Ok((self.task == "forms"
            && self.command.ends_with("Submit registration")
            && prompt.starts_with("Safety confirmation required (Send)"))
            || (self.task == "shop"
                && self.command == "Click Remove mug"
                && prompt.starts_with("Safety confirmation required (Delete)")))
    }

    fn println(&mut self, _: &str) {}
    fn eprintln(&mut self, _: &str) {}
}

fn run_task(
    browser: &RefCell<BrowserTarget>,
    session: &mut AppSession,
    site: &Site,
    task: &Task,
) -> Result<(), String> {
    let path = format!("/{}/{}", task.page, task.id);
    let url = format!("{}{path}", site.base);
    let landed = browser.borrow_mut().navigate(&url)?;
    if landed != url {
        return Err(format!("expected to load {url}, landed on {landed}"));
    }
    for &command in task.commands {
        let report = session.run_command(
            command,
            &mut FixtureIo {
                task: task.page,
                command,
            },
        );
        if !matches!(
            report,
            StepReport::Completed {
                verification: Verification::Verified,
                simulated: false,
                used_brain: false,
                ..
            }
        ) {
            return Err(format!("{command}: {report:?}"));
        }
    }
    site.wait_for(&path, task.outcome)
}

struct SharedTarget(&'static str, Rc<RefCell<BrowserTarget>>);

impl UiDriver for SharedTarget {
    fn label(&self) -> &str {
        self.0
    }
    fn snapshot(&mut self) -> zipline::uia::contract::Snapshot {
        self.1.borrow_mut().snapshot()
    }
    fn discard_pending(&mut self) {
        self.1.borrow_mut().discard_pending();
    }
    fn next_event(&mut self, timeout: Duration) -> Option<zipline::uia::contract::UiEvent> {
        self.1.borrow_mut().next_event(timeout)
    }
    fn execute(
        &mut self,
        action: &zipline::actions::contract::Action,
        route: Route,
    ) -> Result<zipline::actions::contract::Receipt, zipline::actions::contract::ActionError> {
        self.1.borrow_mut().execute(action, route)
    }
}

#[test]
fn workflow_matrix_covers_each_task_category() {
    let mut ids = std::collections::HashSet::new();
    assert_eq!(TASKS.len(), 20);
    for category in ["search", "forms", "mail", "shop"] {
        assert_eq!(TASKS.iter().filter(|task| task.page == category).count(), 5);
    }
    for task in TASKS {
        assert!(ids.insert((task.page, task.id)));
        assert!(!task.commands.is_empty());
    }
}

#[test]
#[ignore = "requires locally installed Chrome and Edge"]
fn chrome_and_edge_workflows() {
    let workspace = Workspace::new().unwrap();
    let mut failures = Vec::new();
    println!("browser,category,task,status,elapsed_ms");
    for (name, kind) in [("Chrome", Browser::Chrome), ("Edge", Browser::Edge)] {
        let site = Site::start().unwrap();
        let config = CdpConfig {
            profile_dir: Some(workspace.0.join(name)),
            headless: true,
            startup_timeout: Duration::from_secs(20),
            ..CdpConfig::default()
        };
        let target = BrowserTarget::launch(kind, config, None).and_then(|mut target| {
            let ready_url = format!("{}/ready", site.base);
            let deadline = Instant::now() + WAIT;
            loop {
                let landed = target.navigate(&ready_url);
                if landed.as_deref() == Ok(ready_url.as_str()) {
                    return Ok(target);
                }
                if Instant::now() >= deadline {
                    return Err(format!("local page was not ready after launch: {landed:?}"));
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
        let target = match target {
            Ok(browser) => browser,
            Err(error) => {
                for task in TASKS {
                    println!("{name},{},{},unavailable,", task.page, task.id);
                }
                failures.push(format!("{name}: {error}"));
                continue;
            }
        };
        let browser = Rc::new(RefCell::new(target));
        let mut session = AppSession::new(
            Box::new(SharedTarget(name, browser.clone())),
            Box::new(AuditedPolicy::open(workspace.0.join("audit.log")).unwrap()),
            Box::new(NoOverlay),
            Box::new(NoOcr),
            Box::new(DisabledBrain),
            CredentialStore::default(),
            FileSkills::open(workspace.0.join("skills.txt")).unwrap(),
            Route::BackgroundOnly,
            WAIT,
        );
        for task in TASKS {
            let start = Instant::now();
            let result = run_task(&browser, &mut session, &site, task);
            let elapsed = start.elapsed();
            let status = if let Err(error) = result {
                eprintln!("{name}/{}/{}: {error}", task.page, task.id);
                failures.push(format!("{name}/{}/{}: {error}", task.page, task.id));
                "fail"
            } else {
                "pass"
            };
            println!(
                "{name},{},{},{status},{}",
                task.page,
                task.id,
                elapsed.as_millis()
            );
        }
    }
    if let Some(memory) = measure_process_memory() {
        println!(
            "zipline_test_peak_working_set_bytes={}",
            memory.peak_working_set_bytes
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
