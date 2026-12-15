use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    process::Command,
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use zipline::{
    actions::FixtureExecutor,
    commands::{
        contract::{CommandResolver, Resolution},
        ranker::LayaResolver,
    },
    core::contract::{Engine, StepOutcome},
    safety::{FixedPolicy, contract::Impact},
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::EventVerifier,
};

fn snapshot(names: &[&str]) -> Snapshot {
    Snapshot {
        version: 7,
        quality: TreeQuality::Usable,
        elements: names
            .iter()
            .enumerate()
            .map(|(index, name)| Element {
                reference: ElementRef {
                    snapshot: 7,
                    id: index as u64 + 1,
                },
                role: Role::Button,
                name: (*name).into(),
            })
            .collect(),
    }
}

fn reply(body: Value) -> (LayaResolver, thread::JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let resolver =
        LayaResolver::new(listener.local_addr().unwrap(), Duration::from_secs(2)).unwrap();
    (resolver, reply_once(listener, body))
}

fn reply_once(listener: TcpListener, body: Value) -> thread::JoinHandle<Value> {
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "POST /v1/systemone HTTP/1.1");
        let mut length = None;
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (key, value) = line.split_once(':').unwrap();
            if key.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse().unwrap());
            }
        }
        let mut request = vec![0; length.unwrap()];
        reader.read_exact(&mut request).unwrap();
        let body = body.to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
        serde_json::from_slice(&request).unwrap()
    })
}

fn choice(key: &str, first: f64, second: f64, none: f64) -> Value {
    json!({
        "answers": {"target": {
            "type": "choice",
            "choice": key,
            "probabilities": {"target_0": first, "target_1": second, "none": none}
        }}
    })
}

#[test]
fn selects_only_an_existing_role_compatible_candidate_and_keeps_safety() {
    let mut snapshot = snapshot(&["Cancel", "Delete permanently", "Edit only"]);
    snapshot.elements[2].role = Role::Edit;
    let (resolver, server) = reply(choice("target_1", 0.04, 0.91, 0.05));
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut actions = FixtureExecutor::new(snapshot.clone(), events.event_sink());
    let outcome = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &resolver,
        safety: &FixedPolicy,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    }
    .run_step("click delete permanent", Duration::ZERO);
    assert_eq!(outcome, StepOutcome::NeedsConfirmation(Impact::Delete));
    let request = server.join().unwrap();
    let options = request["questions"]["target"]["criteria"]
        .as_object()
        .unwrap();
    assert_eq!(options.len(), 3);
    assert!(options["target_1"].as_str().unwrap().contains("Delete"));
}

#[test]
fn abstains_on_none_low_scores_and_invalid_responses() {
    for body in [
        choice("none", 0.04, 0.05, 0.91),
        choice("target_0", 0.50, 0.47, 0.03),
        choice("target_0", 0.75, 0.24, 0.01),
        choice("target_2", 0.88, 0.06, 0.06),
        choice("target_0", 0.88, 0.06, 0.56),
        json!({"answers": {}}),
    ] {
        let (resolver, server) = reply(body);
        assert_eq!(
            resolver.resolve("click persist", &snapshot(&["Save", "Cancel"])),
            Resolution::Unmatched
        );
        server.join().unwrap();
    }
}

#[test]
fn exact_and_unrankable_requests_do_not_connect_to_the_model() {
    assert!(
        LayaResolver::new("192.0.2.1:11434".parse().unwrap(), Duration::from_secs(1)).is_none()
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address: SocketAddr = listener.local_addr().unwrap();
    let resolver = LayaResolver::new(address, Duration::from_millis(20)).unwrap();
    assert!(matches!(
        resolver.resolve("click save", &snapshot(&["Save"])),
        Resolution::Action(_)
    ));
    assert_eq!(
        resolver.resolve("click save", &snapshot(&["Save", "&Save"])),
        Resolution::Ambiguous
    );
    assert_eq!(
        resolver.resolve("type hello into missing", &snapshot(&["Save"])),
        Resolution::Unmatched
    );
    let mut partial = snapshot(&["Save"]);
    partial.quality = TreeQuality::Partial;
    assert_eq!(
        resolver.resolve("click persist", &partial),
        Resolution::Unmatched
    );
    let large = snapshot(&["A", "B", "C", "D", "E", "F", "G", "H", "I"]);
    assert_eq!(
        resolver.resolve("click absent", &large),
        Resolution::Unmatched
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn model_cannot_break_a_duplicate_name_tie() {
    let (resolver, server) = reply(choice("target_0", 0.9, 0.06, 0.04));
    assert_eq!(
        resolver.resolve("click saved file", &snapshot(&["Save file", "&Save file"])),
        Resolution::Ambiguous
    );
    server.join().unwrap();
}

#[test]
fn fuzzy_matches_to_routine_controls_are_not_auto_approved() {
    let (resolver, server) = reply(choice("target_0", 0.90, 0.05, 0.05));
    let Resolution::Action(proposal) =
        resolver.resolve("click save files", &snapshot(&["Save file", "Cancel"]))
    else {
        panic!("expected a proposal for an existing target");
    };
    assert_eq!(proposal.action.target.id, 1);
    assert_eq!(proposal.impact, Impact::Unknown);
    server.join().unwrap();
}

#[test]
fn high_model_scores_cannot_override_missing_target_words() {
    for (command, labels) in [
        ("click cancel printing", ["Cancel", "Save"]),
        ("click save a copy", ["Save", "Save As"]),
    ] {
        let (resolver, server) = reply(choice("target_0", 0.98, 0.01, 0.01));
        assert_eq!(
            resolver.resolve(command, &snapshot(&labels)),
            Resolution::Unmatched
        );
        server.join().unwrap();
    }
}

#[test]
fn benchmark_aborts_if_the_model_fails_after_a_valid_abstention() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = reply_once(
        listener,
        json!({
            "answers": {"target": {
                "choice": "none",
                "probabilities": {"target_0": 0.03, "target_1": 0.03, "target_2": 0.04, "none": 0.90}
            }}
        }),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_zipline-rank-bench"))
        .args([address.to_string().as_str(), "1"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("First Laya-path call"), "{stdout}");
    assert!(!stdout.contains("grammar + Laya"), "{stdout}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("request to local Ollama failed"),
        "{stderr}"
    );
    server.join().unwrap();
}
