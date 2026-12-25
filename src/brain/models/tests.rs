use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

use super::*;
use crate::brain::siwc;
use crate::planner::{
    Boundaries, Clock, Limits, Outcome, Stuck, Task,
    fakes::{FakeClock, FakeScreen, ScriptedApprover, trace},
};

#[derive(Clone, Debug)]
struct Seen {
    line: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

/// A one-thread HTTP server on loopback that answers each connection with
/// the next canned response and records what it was sent.
struct FakeServer {
    url: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl FakeServer {
    fn new(responses: Vec<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for response in responses {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut headers = Vec::new();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    let (key, value) = header.split_once(':').unwrap();
                    headers.push((key.trim().to_owned(), value.trim().to_owned()));
                }
                let length = headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                    .map_or(0, |(_, value)| value.parse().unwrap());
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                log.lock().unwrap().push(Seen {
                    line: line.trim_end().to_owned(),
                    headers,
                    body: String::from_utf8(body).unwrap(),
                });
                let mut stream = reader.into_inner();
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self { url, seen }
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn http(status: &str, content_type: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn sse(events: &[Value]) -> String {
    let body: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    http("200 OK", "text/event-stream", &body)
}

fn error(status: &str, body: Value) -> String {
    http(status, "application/json", &body.to_string())
}

fn closed_port_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    url
}

fn prompt() -> Prompt {
    Prompt {
        system: "SYSTEM RULES".into(),
        user: "Instruction 1: save the note".into(),
        image: None,
        grammar: String::new(),
    }
}

/// Collects a whole reply: the text and the failure that ended it, if any.
fn collect(model: &mut PlannerModel) -> (String, Option<ModelFailure>) {
    let mut text = String::new();
    let mut error = None;
    for item in model.reply(&prompt()) {
        match item {
            Ok(chunk) => text.push_str(&chunk),
            Err(e) => {
                assert!(error.is_none(), "a reply ends at its first error");
                error = Some(e);
            }
        }
    }
    let failure = model.last_failure();
    assert_eq!(
        error.map(|error| error.text),
        failure.map(|f| model_error(f, server_on_this_pc(&model.backend)).text)
    );
    (text, failure)
}

fn chat_chunk(text: &str) -> Value {
    json!({"choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]})
}

fn chat_stop() -> Value {
    json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})
}

fn compatible(url: &str, credentials: &CredentialStore) -> PlannerModel {
    open(
        &ModelSettings::OpenAiCompatible {
            base_url: url.into(),
            model: "test-model".into(),
        },
        credentials.clone(),
    )
    .unwrap()
    .unwrap()
}

fn keyed(url: &str) -> (PlannerModel, CredentialStore) {
    let credentials = CredentialStore::default();
    save_api_key(
        &credentials,
        KeyProvider::OpenAiCompatible,
        url,
        "sk-test-secret",
    )
    .unwrap();
    (compatible(url, &credentials), credentials)
}

#[test]
fn every_failure_has_plain_words_and_reaches_the_planner_without_a_double_stop() {
    use ModelFailure::*;
    for failure in [
        NotSignedIn,
        SignInExpired,
        NoPlanPermission,
        MissingKey,
        WrongKey,
        Quota,
        Network,
        Unreachable,
        Refused,
        ModelNotFound,
        ServiceError,
        BadReply,
        CutOff,
        InvalidSettings,
        CredentialStore,
    ] {
        let text = failure.message();
        assert!(text.ends_with('.') && text.len() < 140, "{text}");
        assert!(!text.contains("HTTP") && !text.contains("40"), "{text}");
        let shown = Stuck::Model(ModelError::from_failure(failure)).to_string();
        assert!(shown.ends_with('.') && !shown.ends_with(".."), "{shown}");
    }
}

fn seen_prompt() -> Prompt {
    Prompt {
        image: Some(crate::planner::Image {
            png: b"\x89PNG fake".to_vec(),
            width: 1280,
            height: 720,
            zoomed: false,
        }),
        ..prompt()
    }
}

const PICTURE: &str = "iVBORyBmYWtl";

#[test]
fn image_capability_is_decided_per_model_and_an_unknown_model_is_text_only() {
    let openai = |model: &str| ModelSettings::OpenAiCompatible {
        base_url: OPENAI_BASE_URL.into(),
        model: model.into(),
    };
    let chatgpt = |model: &str| ModelSettings::ChatGpt {
        account: "account".into(),
        model: model.into(),
    };
    let claude = |model: &str| ModelSettings::Anthropic {
        model: model.into(),
    };
    for (settings, sees) in [
        (openai("gpt-4o"), true),
        (openai("gpt-4o-mini"), true),
        (openai("gpt-4.1-mini"), true),
        (openai("gpt-5.2"), true),
        (openai("o3"), true),
        (openai("o4-mini"), true),
        (openai("o3-mini"), false),
        (openai("o1-mini"), false),
        (openai("gpt-audio"), false),
        (openai("gpt-audio-1.5"), false),
        (openai("gpt-4o-audio-preview"), false),
        (openai("gpt-4o-mini-transcribe"), false),
        (openai("gpt-3.5-turbo"), false),
        (openai("some-new-model"), false),
        (chatgpt("gpt-5-codex"), true),
        (chatgpt("o3-mini"), false),
        (claude("claude-sonnet-4-5"), true),
        (claude("claude-opus-4-1-20250805"), true),
        (claude("claude-3-5-sonnet-latest"), true),
        (claude("claude-fable-5-2"), true),
        (claude("claude-3-5-haiku-latest"), false),
        (claude("claude-2.1"), false),
        (claude("claude-instant-1.2"), false),
    ] {
        let notice = privacy_notice(&settings);
        assert_eq!(
            notice.contains("a screenshot of that window alone"),
            sees,
            "{settings:?}"
        );
        if !matches!(settings, ModelSettings::ChatGpt { .. }) {
            let model = open(&settings, CredentialStore::default())
                .unwrap()
                .unwrap();
            assert_eq!(model.sees_images(), sees, "{settings:?}");
        }
    }
}

#[test]
fn only_cloud_models_known_to_read_images_see_and_are_told_so() {
    let anthropic = ModelSettings::Anthropic {
        model: "claude-sonnet-4-5".into(),
    };
    let openai = ModelSettings::OpenAiCompatible {
        base_url: OPENAI_BASE_URL.into(),
        model: "gpt-4o".into(),
    };
    let other = ModelSettings::OpenAiCompatible {
        base_url: "https://models.example.com/v1".into(),
        model: "text-only".into(),
    };
    let local = ModelSettings::Local {
        url: "http://127.0.0.1:8080".into(),
        model: "llama".into(),
    };
    for (settings, sees) in [
        (&anthropic, true),
        (&openai, true),
        (&other, false),
        (&local, false),
    ] {
        let model = open(settings, CredentialStore::default()).unwrap().unwrap();
        assert_eq!(model.sees_images(), sees, "{settings:?}");
        let notice = privacy_notice(settings);
        assert_eq!(
            notice.contains("a screenshot of that window alone"),
            sees,
            "{notice}"
        );
        assert_eq!(
            notice.contains("It does not send screenshots"),
            !sees,
            "{notice}"
        );
    }
}

#[test]
fn a_screenshot_goes_with_the_user_message_in_each_providers_format() {
    let events = {
        let mut events = vec![anthropic_text("{\"ask\":\"x\"}")];
        events.extend(anthropic_stop("end_turn"));
        events
    };
    let server = FakeServer::new(vec![sse(&events)]);
    let mut model = anthropic(&server);
    model.reply(&seen_prompt()).for_each(drop);
    assert_eq!(
        server.seen()[0].json()["messages"],
        json!([{"role":"user","content":[
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":PICTURE}},
            {"type":"text","text":"Instruction 1: save the note"},
        ]}])
    );

    let _serial = crate::brain::test_serial();
    let credentials = CredentialStore::default();
    let store = ChatGptSignIn::new(credentials.clone());
    let session = siwc::save_test_session(&store, "fresh", now() + 3600).unwrap();
    let server = FakeServer::new(vec![sse(&[
        json!({"type":"response.completed","response":{}}),
    ])]);
    let mut model = chatgpt(
        &credentials,
        &closed_port_url(),
        &server.url,
        session.registration_id(),
    );
    model.reply(&seen_prompt()).for_each(drop);
    assert_eq!(
        server.seen()[0].json()["input"][1],
        json!({"role":"user","content":[
            {"type":"input_text","text":"Instruction 1: save the note"},
            {"type":"input_image","image_url":format!("data:image/png;base64,{PICTURE}")},
        ]})
    );
}

#[test]
fn a_model_that_cannot_see_is_never_sent_a_screenshot() {
    let server = FakeServer::new(vec![sse(&[chat_chunk("hi"), chat_stop()])]);
    let (mut model, _) = keyed(&server.url);
    assert!(!model.sees_images());
    model.reply(&seen_prompt()).for_each(drop);
    let seen = &server.seen()[0];
    assert_eq!(
        seen.json()["messages"][1]["content"],
        "Instruction 1: save the note"
    );
    assert!(!seen.body.contains(PICTURE));
}

#[test]
fn off_builds_nothing_and_the_default_is_off() {
    assert_eq!(ModelSettings::default(), ModelSettings::Off);
    assert!(
        open(&ModelSettings::Off, CredentialStore::default())
            .unwrap()
            .is_none()
    );
    assert!(!ModelSettings::Off.is_remote());
    assert_eq!(
        privacy_notice(&ModelSettings::Off),
        "No model is on. Nothing is sent anywhere."
    );
}

#[test]
fn openai_compatible_streams_text_and_sends_the_key_only_in_its_header() {
    let server = FakeServer::new(vec![sse(&[
        chat_chunk("{\"done\":"),
        chat_chunk("\"Saved.\"}"),
        chat_stop(),
    ])]);
    let (mut model, _) = keyed(&server.url);
    assert!(!model.is_remote());
    assert_eq!(collect(&mut model), ("{\"done\":\"Saved.\"}".into(), None));
    let seen = &server.seen()[0];
    assert_eq!(seen.line, "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(seen.header("authorization"), Some("Bearer sk-test-secret"));
    assert!(!seen.body.contains("sk-test-secret"));
    assert_eq!(
        seen.json(),
        json!({
            "model": "test-model",
            "messages": [
                {"role": "system", "content": "SYSTEM RULES"},
                {"role": "user", "content": "Instruction 1: save the note"},
            ],
            "stream": true,
        })
    );
}

#[test]
fn openai_compatible_done_marker_and_custom_path_are_honoured() {
    let server = FakeServer::new(vec![http(
        "200 OK",
        "text/event-stream",
        &format!("data: {}\n\ndata: [DONE]\n\n", chat_chunk("hi")),
    )]);
    let base = format!("{}/openai/v1/", server.url);
    let (mut model, _) = keyed(&base);
    assert_eq!(collect(&mut model), ("hi".into(), None));
    assert_eq!(
        server.seen()[0].line,
        "POST /openai/v1/chat/completions HTTP/1.1"
    );
}

#[test]
fn openai_compatible_maps_each_error_to_a_typed_failure() {
    let cases = [
        (
            error(
                "401 Unauthorized",
                json!({"error":{"message":"Incorrect API key sk-test-secret","code":"invalid_api_key"}}),
            ),
            ModelFailure::WrongKey,
        ),
        (error("401 Unauthorized", json!({})), ModelFailure::WrongKey),
        (
            error(
                "429 Too Many Requests",
                json!({"error":{"type":"insufficient_quota","code":"insufficient_quota"}}),
            ),
            ModelFailure::Quota,
        ),
        (
            error("429 Too Many Requests", json!({})),
            ModelFailure::Quota,
        ),
        (
            error("402 Payment Required", json!({})),
            ModelFailure::Quota,
        ),
        (
            error("404 Not Found", json!({"error":{"code":"model_not_found"}})),
            ModelFailure::ModelNotFound,
        ),
        (
            error(
                "400 Bad Request",
                json!({"error":{"code":"content_policy_violation"}}),
            ),
            ModelFailure::Refused,
        ),
        (error("403 Forbidden", json!({})), ModelFailure::Refused),
        (
            error("500 Internal Server Error", json!({})),
            ModelFailure::ServiceError,
        ),
        (
            error("503 Service Unavailable", json!({})),
            ModelFailure::ServiceError,
        ),
        (
            sse(&[
                chat_chunk("partial"),
                json!({"error":{"code":"rate_limit_exceeded"}}),
            ]),
            ModelFailure::Quota,
        ),
        (
            sse(&[
                chat_chunk("partial"),
                json!({"choices":[{"delta":{},"finish_reason":"length"}]}),
            ]),
            ModelFailure::CutOff,
        ),
        (
            sse(&[json!({"choices":[{"delta":{},"finish_reason":"content_filter"}]})]),
            ModelFailure::Refused,
        ),
        (sse(&[chat_chunk("never finished")]), ModelFailure::CutOff),
        (
            http("200 OK", "text/event-stream", "data: not json\n\n"),
            ModelFailure::BadReply,
        ),
    ];
    for (response, expected) in cases {
        let server = FakeServer::new(vec![response]);
        let (mut model, _) = keyed(&server.url);
        let (text, failure) = collect(&mut model);
        assert_eq!(failure, Some(expected), "{text}");
        assert!(
            !text.contains("sk-test") && !text.contains("error"),
            "{text}"
        );
    }
}

#[test]
fn a_missing_or_moved_key_fails_before_anything_is_sent() {
    let server = FakeServer::new(vec![sse(&[chat_stop()])]);
    let mut model = compatible(&server.url, &CredentialStore::default());
    assert_eq!(
        collect(&mut model),
        (String::new(), Some(ModelFailure::MissingKey))
    );

    let credentials = CredentialStore::default();
    save_api_key(
        &credentials,
        KeyProvider::OpenAiCompatible,
        OPENAI_BASE_URL,
        "sk-real",
    )
    .unwrap();
    let mut moved = compatible(&server.url, &credentials);
    assert_eq!(collect(&mut moved).1, Some(ModelFailure::MissingKey));
    assert!(server.seen().is_empty());
    assert_eq!(
        has_api_key(
            &credentials,
            KeyProvider::OpenAiCompatible,
            &format!("{OPENAI_BASE_URL}/")
        ),
        Ok(true)
    );
    assert_eq!(
        forget_api_key(&credentials, KeyProvider::OpenAiCompatible, &server.url),
        Ok(false),
        "another server's address forgets nothing"
    );
    assert_eq!(
        forget_api_key(&credentials, KeyProvider::OpenAiCompatible, OPENAI_BASE_URL),
        Ok(true)
    );
    assert_eq!(
        has_api_key(&credentials, KeyProvider::OpenAiCompatible, OPENAI_BASE_URL),
        Ok(false)
    );
}

#[test]
fn unreachable_servers_are_named_by_where_they_are() {
    let (mut local, _) = keyed(&closed_port_url());
    assert_eq!(collect(&mut local).1, Some(ModelFailure::Unreachable));
    let (mut cloud, _) = keyed("https://howlpc-test.invalid/v1");
    assert!(cloud.is_remote());
    assert_eq!(collect(&mut cloud).1, Some(ModelFailure::Network));
}

#[test]
fn local_server_gets_no_key_and_reports_its_own_failures() {
    let server = FakeServer::new(vec![
        sse(&[chat_chunk("ok"), chat_stop()]),
        error(
            "500 Internal Server Error",
            json!({"error":"model failed to load"}),
        ),
        error("404 Not Found", json!({"error":"model 'tiny' not found"})),
    ]);
    let settings = ModelSettings::Local {
        url: server.url.clone(),
        model: "tiny".into(),
    };
    let mut model = open(&settings, CredentialStore::default())
        .unwrap()
        .unwrap();
    assert!(!model.is_remote());
    assert_eq!(collect(&mut model), ("ok".into(), None));
    assert_eq!(collect(&mut model).1, Some(ModelFailure::ServiceError));
    assert_eq!(collect(&mut model).1, Some(ModelFailure::ModelNotFound));
    let seen = server.seen();
    assert_eq!(seen[0].line, "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(seen[0].header("authorization"), None);

    let mut gone = open(
        &ModelSettings::Local {
            url: closed_port_url(),
            model: "tiny".into(),
        },
        CredentialStore::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(collect(&mut gone).1, Some(ModelFailure::Unreachable));
}

#[test]
fn an_unreachable_model_server_on_this_pc_is_named_with_its_address_and_the_way_out() {
    let url = closed_port_url();
    let mut gone = open(
        &ModelSettings::Local {
            url: url.clone(),
            model: "tiny".into(),
        },
        CredentialStore::default(),
    )
    .unwrap()
    .unwrap();
    let error = gone.reply(&prompt()).find_map(Result::err).unwrap();
    assert_eq!(gone.last_failure(), Some(ModelFailure::Unreachable));
    assert_eq!(
        error.text,
        format!(
            "Howl can't reach the model server at {url}. Start it, or turn off \"A model server on this PC\" in Models to use the built-in model"
        )
    );
    let shown = Stuck::Model(error).to_string();
    assert!(
        shown.ends_with("built-in model.") && !shown.ends_with(".."),
        "{shown}"
    );

    let (mut keyed_local, _) = keyed(&closed_port_url());
    let error = keyed_local.reply(&prompt()).find_map(Result::err).unwrap();
    assert_eq!(
        error,
        ModelError::from_failure(ModelFailure::Unreachable),
        "only that switch is named"
    );
}

fn anthropic(server: &FakeServer) -> PlannerModel {
    let credentials = CredentialStore::default();
    save_api_key(
        &credentials,
        KeyProvider::Anthropic,
        ANTHROPIC_BASE_URL,
        "sk-ant-secret",
    )
    .unwrap();
    PlannerModel::new(
        Backend::Anthropic {
            base_url: server.url.clone(),
            model: "claude-sonnet-4-5".into(),
        },
        credentials,
    )
}

fn anthropic_text(text: &str) -> Value {
    json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}})
}

fn anthropic_stop(reason: &str) -> Vec<Value> {
    vec![
        json!({"type":"message_delta","delta":{"stop_reason":reason}}),
        json!({"type":"message_stop"}),
    ]
}

#[test]
fn anthropic_streams_text_with_the_system_message_and_key_header() {
    let mut events = vec![
        json!({"type":"message_start","message":{}}),
        json!({"type":"ping"}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"hidden"}}),
        anthropic_text("{\"ask\":"),
        anthropic_text("\"Which file?\"}"),
    ];
    events.extend(anthropic_stop("end_turn"));
    let server = FakeServer::new(vec![sse(&events)]);
    let mut model = anthropic(&server);
    assert!(model.is_remote());
    assert_eq!(
        collect(&mut model),
        ("{\"ask\":\"Which file?\"}".into(), None)
    );
    let seen = &server.seen()[0];
    assert_eq!(seen.line, "POST /v1/messages HTTP/1.1");
    assert_eq!(seen.header("x-api-key"), Some("sk-ant-secret"));
    assert_eq!(seen.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(seen.header("authorization"), None);
    let body = seen.json();
    assert_eq!(body["system"], "SYSTEM RULES");
    assert_eq!(
        body["messages"],
        json!([{"role":"user","content":"Instruction 1: save the note"}])
    );
    assert_eq!(body["stream"], true);
    assert!(!seen.body.contains("sk-ant-secret"));
}

#[test]
fn anthropic_maps_each_error_to_a_typed_failure() {
    let err = |kind: &str| json!({"type":"error","error":{"type":kind,"message":"details"}});
    let invalid = |message: &str| json!({"type":"error","error":{"type":"invalid_request_error","message":message}});
    let mut refusal = vec![anthropic_text("partial")];
    refusal.extend(anthropic_stop("refusal"));
    let mut cut = vec![anthropic_text("partial")];
    cut.extend(anthropic_stop("max_tokens"));
    let cases = [
        (
            error("401 Unauthorized", err("authentication_error")),
            ModelFailure::WrongKey,
        ),
        (
            error("429 Too Many Requests", err("rate_limit_error")),
            ModelFailure::Quota,
        ),
        (
            error("402 Payment Required", err("billing_error")),
            ModelFailure::Quota,
        ),
        (
            error(
                "400 Bad Request",
                invalid(
                    "Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits.",
                ),
            ),
            ModelFailure::Quota,
        ),
        (
            error(
                "400 Bad Request",
                invalid(
                    "You have reached your specified workspace API usage limits. You will regain access on 2027-01-01 at 00:00 UTC.",
                ),
            ),
            ModelFailure::Quota,
        ),
        (
            error(
                "400 Bad Request",
                invalid("Your organization has reached its monthly spend limit."),
            ),
            ModelFailure::Quota,
        ),
        (
            error(
                "400 Bad Request",
                invalid("messages: text content blocks must be non-empty"),
            ),
            ModelFailure::Refused,
        ),
        (
            error("403 Forbidden", err("permission_error")),
            ModelFailure::Refused,
        ),
        (
            error("404 Not Found", err("not_found_error")),
            ModelFailure::ModelNotFound,
        ),
        (
            error("529 Overloaded", err("overloaded_error")),
            ModelFailure::ServiceError,
        ),
        (
            sse(&[anthropic_text("partial"), err("overloaded_error")]),
            ModelFailure::ServiceError,
        ),
        (sse(&refusal), ModelFailure::Refused),
        (sse(&cut), ModelFailure::CutOff),
        (sse(&[anthropic_text("partial")]), ModelFailure::CutOff),
    ];
    for (response, expected) in cases {
        let server = FakeServer::new(vec![response]);
        assert_eq!(collect(&mut anthropic(&server)).1, Some(expected));
    }
    let credentials = CredentialStore::default();
    let mut keyless = PlannerModel::new(
        Backend::Anthropic {
            base_url: closed_port_url(),
            model: "claude-sonnet-4-5".into(),
        },
        credentials,
    );
    assert_eq!(collect(&mut keyless).1, Some(ModelFailure::MissingKey));
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn chatgpt(
    credentials: &CredentialStore,
    token_url: &str,
    resource: &str,
    account: &str,
) -> PlannerModel {
    PlannerModel::new(
        Backend::ChatGpt {
            sign_in: ChatGptSignIn::with_endpoints(
                credentials.clone(),
                crate::brain::transport::agent(),
                token_url,
                resource,
            ),
            account: account.into(),
            model: "gpt-5".into(),
        },
        credentials.clone(),
    )
}

fn delta(text: &str) -> Value {
    json!({"type":"response.output_text.delta","delta":text})
}

#[test]
fn chatgpt_streams_with_the_plan_token_and_reports_each_failure() {
    let _serial = crate::brain::test_serial();
    let credentials = CredentialStore::default();
    let store = ChatGptSignIn::new(credentials.clone());
    let fresh = siwc::save_test_session(&store, "fresh", now() + 3600).unwrap();
    let id = fresh.registration_id().to_owned();

    let server = FakeServer::new(vec![
        sse(&[
            json!({"type":"response.created"}),
            delta("{\"done\":"),
            delta("\"Done.\"}"),
            json!({"type":"response.completed","response":{}}),
        ]),
        error(
            "429 Too Many Requests",
            json!({"error":{"code":"usage_limit_reached"}}),
        ),
        error(
            "401 Unauthorized",
            json!({"error":{"code":"invalid_api_key"}}),
        ),
        sse(&[
            delta("partial"),
            json!({"type":"response.refusal.delta","delta":"no"}),
        ]),
        sse(&[delta("partial"), json!({"type":"response.incomplete"})]),
        sse(&[json!({"type":"response.failed","response":{"error":{"code":"server_error"}}})]),
    ]);
    let mut model = chatgpt(&credentials, &closed_port_url(), &server.url, &id);
    assert!(model.is_remote());
    assert_eq!(collect(&mut model), ("{\"done\":\"Done.\"}".into(), None));
    let seen = &server.seen()[0];
    assert_eq!(seen.line, "POST /responses HTTP/1.1");
    assert_eq!(seen.header("authorization"), Some("Bearer access-fresh"));
    assert_eq!(
        seen.json(),
        json!({
            "model": "gpt-5",
            "input": [
                {"role": "developer", "content": "SYSTEM RULES"},
                {"role": "user", "content": "Instruction 1: save the note"},
            ],
            "store": false,
            "stream": true,
        })
    );
    for expected in [
        ModelFailure::Quota,
        ModelFailure::SignInExpired,
        ModelFailure::Refused,
        ModelFailure::CutOff,
        ModelFailure::ServiceError,
    ] {
        assert_eq!(collect(&mut model).1, Some(expected));
    }

    let mut offline = chatgpt(&credentials, &closed_port_url(), &closed_port_url(), &id);
    assert_eq!(collect(&mut offline).1, Some(ModelFailure::Network));

    let mut unknown = chatgpt(
        &credentials,
        &closed_port_url(),
        &server.url,
        "client-nobody",
    );
    assert_eq!(collect(&mut unknown).1, Some(ModelFailure::NotSignedIn));

    let stale = siwc::save_test_session(&store, "stale", now() - 10).unwrap();
    let token = FakeServer::new(vec![error(
        "400 Bad Request",
        json!({"error":"invalid_grant"}),
    )]);
    let mut expired = chatgpt(
        &credentials,
        &token.url,
        &closed_port_url(),
        stale.registration_id(),
    );
    assert_eq!(collect(&mut expired).1, Some(ModelFailure::SignInExpired));
    assert_eq!(token.seen()[0].line, "POST / HTTP/1.1");
    assert!(token.seen()[0].body.contains("grant_type=refresh_token"));
    assert_eq!(collect(&mut expired).1, Some(ModelFailure::NotSignedIn));
}

#[test]
fn the_send_check_comes_after_the_sign_in_renewal_and_a_no_sends_nothing() {
    let _serial = crate::brain::test_serial();
    let credentials = CredentialStore::default();
    let store = ChatGptSignIn::new(credentials.clone());
    let reply = || {
        sse(&[
            delta("{\"done\":\"Done.\"}"),
            json!({"type":"response.completed","response":{}}),
        ])
    };
    let renewed = || {
        http(
            "200 OK",
            "application/json",
            &json!({"access_token":"access-renewed","token_type":"Bearer","expires_in":3600})
                .to_string(),
        )
    };
    for allowed in [false, true] {
        let stale = siwc::save_test_session(&store, "renewing", now() - 10).unwrap();
        let token = FakeServer::new(vec![renewed()]);
        let resource = FakeServer::new(vec![reply()]);
        let mut model = chatgpt(
            &credentials,
            &token.url,
            &resource.url,
            stale.registration_id(),
        );
        let mut renewals_when_asked = Vec::new();
        let mut may_send = || {
            renewals_when_asked.push(token.seen().len());
            allowed
        };
        let items: Vec<_> = model.reply_if(&prompt(), &mut may_send).collect();

        assert_eq!(renewals_when_asked, [1], "asked once, after the renewal");
        if allowed {
            assert_eq!(items, [Ok("{\"done\":\"Done.\"}".to_owned())]);
            assert_eq!(
                resource.seen()[0].header("authorization"),
                Some("Bearer access-renewed")
            );
        } else {
            assert_eq!(items, [Err(ModelError::not_sent())]);
            assert!(resource.seen().is_empty(), "the prompt never left");
            assert_eq!(model.last_failure(), None);
        }
    }
}

#[test]
fn settings_validate_addresses_and_keep_local_on_this_pc() {
    let ok = |s: ModelSettings| assert_eq!(s.validate(), Ok(()), "{s:?}");
    let bad =
        |s: ModelSettings| assert_eq!(s.validate(), Err(ModelFailure::InvalidSettings), "{s:?}");
    let compat = |url: &str| ModelSettings::OpenAiCompatible {
        base_url: url.into(),
        model: "m".into(),
    };
    let local = |url: &str| ModelSettings::Local {
        url: url.into(),
        model: "m".into(),
    };
    ok(compat(OPENAI_BASE_URL));
    ok(compat("https://openrouter.ai/api/v1/"));
    ok(compat("http://localhost:8080/v1"));
    bad(compat("http://api.example.com/v1"));
    bad(compat("https://user:sk-secret@api.example.com/v1"));
    bad(compat("https://api.example.com/v1?key=sk"));
    bad(compat("ftp://api.example.com"));
    bad(compat("not a url"));
    ok(local("http://127.0.0.1:11434"));
    ok(local("http://[::1]:1234/v1"));
    ok(local("http://localhost:1234"));
    bad(local("http://192.168.1.20:11434"));
    bad(local("https://api.openai.com/v1"));
    bad(ModelSettings::Anthropic {
        model: String::new(),
    });
    bad(ModelSettings::ChatGpt {
        account: String::new(),
        model: "m".into(),
    });
    assert!(compat(OPENAI_BASE_URL).is_remote());
    assert!(!compat("http://127.0.0.1:1/v1").is_remote());
    assert!(!local("http://127.0.0.1:1").is_remote());
    assert_eq!(
        open(&local("http://10.0.0.2:11434"), CredentialStore::default()).err(),
        Some(ModelFailure::InvalidSettings)
    );
}

#[test]
fn a_loopback_address_padded_past_the_uri_limit_is_refused() {
    let base = "http://127.0.0.1:11434";
    let padded = |len: usize| format!("{base}{}", "/".repeat(len - base.len()));
    let accepted = padded(65_534);
    assert_eq!(accepted.len(), 65_534);
    assert!(is_local_server_url(&accepted));
    assert_eq!(
        ModelSettings::Local {
            url: accepted,
            model: "m".into(),
        }
        .validate(),
        Ok(())
    );
    let refused = padded(65_535);
    assert_eq!(refused.len(), 65_535);
    assert!(!is_local_server_url(&refused));
    assert_eq!(
        ModelSettings::Local {
            url: refused,
            model: "m".into(),
        }
        .validate(),
        Err(ModelFailure::InvalidSettings)
    );
}

#[test]
fn a_failed_reply_stops_the_task_with_its_words_and_runs_nothing() {
    let server = FakeServer::new(vec![sse(&[
        chat_chunk("{\"step\":1,\"goal\":\"Saved\"}\n"),
        json!({"error":{"code":"insufficient_quota"}}),
    ])]);
    let (mut model, _) = keyed(&server.url);
    let trace = trace();
    let screen = FakeScreen::new(&trace, "Notepad", &[(4, "button", "Save")]);
    let (mut executor, mut observer) = (screen.clone(), screen.clone());
    let mut approver = ScriptedApprover::new(&trace, &[]);
    let clock = FakeClock::default();
    let clock: &dyn Clock = &clock;
    let mut task = Task::new("Save the note", Limits::default());
    let outcome = task.run(&mut Boundaries {
        model: &mut model,
        executor: &mut executor,
        observer: &mut observer,
        approver: &mut approver,
        inbox: &mut (),
        clock,
    });
    assert_eq!(
        outcome,
        Outcome::Stuck(Stuck::Model(ModelError::from_failure(ModelFailure::Quota)))
    );
    assert!(screen.invoked().is_empty());
    assert!(!trace.borrow().iter().any(|line| line.starts_with("exec ")));
    assert_eq!(model.last_failure(), Some(ModelFailure::Quota));
}

const OPENCODE_KEY: &str = "oc_sk_test_secret_1234";

/// One answer of the Console's model list: a Go model, a paid model, a free chat
/// model, a non-chat entry and a connected provider.
fn opencode_list() -> String {
    let chat = |price: f64| {
        json!({
            "type": "chat",
            "cost": { "text": { "input": { "price": price }, "output": { "price": price } } },
        })
    };
    http(
        "200 OK",
        "application/json",
        &json!({
            "opencode": {
                "id": "opencode",
                "models": {
                    "claude-sonnet-5-5": chat(2.0),
                    "free-chat": chat(0.0),
                    "qwen3-embedding-8b": { "type": "embedding" },
                },
            },
            "opencode-go": {
                "id": "opencode-go",
                "models": { "kimi-k3": chat(0.0) },
            },
            "console-openai": {
                "id": "console-openai",
                "models": { "gpt-5": chat(1.0) },
            },
        })
        .to_string(),
    )
}

fn opencode_sign_in(
    server: &FakeServer,
    credentials: &CredentialStore,
    key: &str,
) -> Result<Vec<OpenCodeModel>, SignInFailure> {
    opencode::sign_in_at(
        &agent(false),
        &format!("{}/console/api/v1/models", server.url),
        credentials,
        key,
    )
}

/// A server that accepts one connection and never answers, keeping it open.
fn silent_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_secs(3));
    });
    url
}

#[test]
fn opencode_key_that_works_signs_in_and_lists_models() {
    let server = FakeServer::new(vec![opencode_list()]);
    let credentials = CredentialStore::default();

    let models = opencode_sign_in(&server, &credentials, &format!("  {OPENCODE_KEY}\n")).unwrap();

    let model = |id: &str, go: bool| OpenCodeModel { id: id.into(), go };
    assert_eq!(
        models,
        [model("kimi-k3", true), model("claude-sonnet-5-5", false),],
        "paid chat models, Go first; the embedding, the free model and the connected provider left out"
    );
    let seen = server.seen();
    assert_eq!(seen.len(), 1, "one call checks the key");
    assert_eq!(seen[0].line, "GET /console/api/v1/models HTTP/1.1");
    assert_eq!(
        seen[0].header("authorization"),
        Some(format!("Bearer {OPENCODE_KEY}").as_str())
    );
    assert!(seen[0].header("user-agent").unwrap().starts_with("Howl/"));
    assert_eq!(KeyProvider::OpenCode.credential_name(), "models/opencode");
    assert!(has_api_key(&credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL).unwrap());
}

#[test]
fn opencode_key_rejected_says_check_your_console() {
    for status in ["401 Unauthorized", "403 Forbidden"] {
        let echo = json!({ "error": { "message": format!("key {OPENCODE_KEY} rejected") } });
        let server = FakeServer::new(vec![error(status, echo)]);
        let credentials = CredentialStore::default();

        let failure = opencode_sign_in(&server, &credentials, OPENCODE_KEY).unwrap_err();

        assert_eq!(failure, SignInFailure::WrongKey, "{status}");
        assert_eq!(
            failure.message(),
            "That key didn't work. Check it in your OpenCode Console."
        );
        assert!(
            !has_api_key(&credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL).unwrap(),
            "{status}: a refused key is not saved"
        );
    }

    let server = FakeServer::new(vec![opencode_list()]);
    let credentials = CredentialStore::default();
    assert_eq!(
        opencode_sign_in(&server, &credentials, "has a space"),
        Err(SignInFailure::WrongKey)
    );
    assert!(server.seen().is_empty(), "a malformed key is never sent");
}

#[test]
fn opencode_unreachable_says_check_your_connection() {
    let credentials = CredentialStore::default();
    let unreachable = opencode::sign_in_at(
        &agent(false),
        &format!("{}/console/api/v1/models", closed_port_url()),
        &credentials,
        OPENCODE_KEY,
    );
    assert_eq!(unreachable, Err(SignInFailure::Unreachable));
    assert_eq!(
        unreachable.unwrap_err().message(),
        "Couldn't reach OpenCode. Check your connection."
    );

    // A server that accepts the connection and never answers: the call gives up.
    let quick = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_millis(250)))
        .timeout_global(Some(Duration::from_millis(250)))
        .build()
        .into();
    let stalled = opencode::sign_in_at(
        &quick,
        &format!("{}/console/api/v1/models", silent_server()),
        &credentials,
        OPENCODE_KEY,
    );
    assert_eq!(stalled, Err(SignInFailure::Unreachable));
}

#[test]
fn an_opencode_error_body_never_comes_back_with_the_key() {
    const SECRET: &str = "SECRET-7731";
    let echo = json!({ "error": { "message": format!("the key {SECRET} was rejected") } });
    let server = FakeServer::new(vec![error("401 Unauthorized", echo)]);
    let credentials = CredentialStore::default();

    let failure = opencode_sign_in(&server, &credentials, SECRET).unwrap_err();

    for shown in [failure.message().to_owned(), format!("{failure:?}")] {
        assert!(!shown.contains(SECRET), "{shown}");
    }
    let seen = server.seen();
    assert_eq!(
        seen[0].header("authorization"),
        Some(format!("Bearer {SECRET}").as_str()),
        "the key travels only in its header"
    );
    assert!(!seen[0].line.contains(SECRET), "{}", seen[0].line);
    assert!(!seen[0].body.contains(SECRET), "{}", seen[0].body);
    assert!(!has_api_key(&credentials, KeyProvider::OpenCode, OPENCODE_BASE_URL).unwrap());
}

fn opencode_model(url: &str, credentials: &CredentialStore, go: bool) -> PlannerModel {
    PlannerModel::new(
        Backend::OpenCode {
            base_url: format!("{url}/inference{}/openai/v1", if go { "/go" } else { "" }),
            model: "claude-sonnet-5-5".into(),
            session: "session-1".into(),
        },
        credentials.clone(),
    )
}

#[test]
fn opencode_model_requests_go_to_the_openai_compatible_endpoint() {
    let server = FakeServer::new(vec![
        sse(&[chat_chunk("{\"done\":\"Done.\"}"), chat_stop()]),
        sse(&[chat_chunk("{\"done\":\"Again.\"}"), chat_stop()]),
        sse(&[chat_chunk("{\"done\":\"Go.\"}"), chat_stop()]),
    ]);
    let credentials = CredentialStore::default();
    save_api_key(
        &credentials,
        KeyProvider::OpenCode,
        OPENCODE_BASE_URL,
        OPENCODE_KEY,
    )
    .unwrap();
    let mut model = opencode_model(&server.url, &credentials, false);

    assert_eq!(collect(&mut model), ("{\"done\":\"Done.\"}".into(), None));
    assert_eq!(collect(&mut model), ("{\"done\":\"Again.\"}".into(), None));
    let mut go = opencode_model(&server.url, &credentials, true);
    assert_eq!(collect(&mut go), ("{\"done\":\"Go.\"}".into(), None));

    assert_eq!(
        opencode::chat_base(false),
        "https://opencode.ai/inference/openai/v1"
    );
    assert_eq!(
        opencode::chat_base(true),
        "https://opencode.ai/inference/go/openai/v1"
    );
    let seen = server.seen();
    assert_eq!(seen.len(), 3);
    for request in &seen[..2] {
        assert_eq!(
            request.line,
            "POST /inference/openai/v1/chat/completions HTTP/1.1"
        );
    }
    assert_eq!(
        seen[2].line,
        "POST /inference/go/openai/v1/chat/completions HTTP/1.1"
    );
    for request in &seen {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {OPENCODE_KEY}").as_str())
        );
        assert_eq!(request.header("x-opencode-session"), Some("session-1"));
        assert!(request.header("user-agent").unwrap().starts_with("Howl/"));
        let body = request.json();
        assert_eq!(body["model"], "claude-sonnet-5-5");
        assert_eq!(body["stream"], true);
        assert!(!request.body.contains(OPENCODE_KEY));
    }
}

#[test]
fn opencode_sends_nothing_while_the_cloud_model_is_off() {
    let credentials = CredentialStore::default();
    save_api_key(
        &credentials,
        KeyProvider::OpenCode,
        OPENCODE_BASE_URL,
        OPENCODE_KEY,
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("howlpc-opencode-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = SettingsFile::at(dir.join("models.json"));
    switch_off(&file).unwrap();

    let saved = file.load().unwrap();
    assert_eq!(saved, ModelSettings::Off);
    assert!(
        open(&saved, credentials).unwrap().is_none(),
        "a saved OpenCode key alone builds no model: the cloud model must be switched on"
    );
}

#[test]
fn opencode_free_models_are_not_listed() {
    let server = FakeServer::new(vec![opencode_list()]);
    let credentials = CredentialStore::default();
    let models = opencode_sign_in(&server, &credentials, OPENCODE_KEY).unwrap();
    assert!(!models.iter().any(|model| model.id == "free-chat"));
    assert!(
        models.iter().any(|model| model.id == "kimi-k3" && model.go),
        "a Go model is kept even when its price is zero"
    );
}

/// Headers arrive, then the list body stalls past the bound: that is a timeout too.
#[test]
fn opencode_list_that_stalls_mid_body_says_check_your_connection() {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 1000\r\n\r\n{\"opencode\":",
        );
        let _ = stream.flush();
        thread::sleep(Duration::from_secs(3));
    });
    let quick = agent_with_timeout(Duration::from_millis(500));
    let stalled = opencode::sign_in_at(
        &quick,
        &format!("{url}/console/api/v1/models"),
        &CredentialStore::default(),
        OPENCODE_KEY,
    );
    assert_eq!(stalled, Err(SignInFailure::Unreachable));
    assert_eq!(
        stalled.unwrap_err().message(),
        "Couldn't reach OpenCode. Check your connection."
    );
}

#[test]
fn opencode_key_check_gives_up_within_ten_seconds() {
    assert_eq!(
        opencode::CHECK_TIMEOUT,
        Duration::from_secs(10),
        "the brief fixes the key check at ten seconds"
    );
    let quick = agent_with_timeout(opencode::CHECK_TIMEOUT);
    let stalled = opencode::sign_in_at(
        &quick,
        &format!("{}/console/api/v1/models", silent_server()),
        &CredentialStore::default(),
        OPENCODE_KEY,
    );
    assert_eq!(stalled, Err(SignInFailure::Unreachable));
}

#[test]
fn opencode_is_a_remote_text_only_choice_that_needs_a_sign_in() {
    let paid = ModelSettings::OpenCode {
        model: "claude-sonnet-5-5".into(),
        go: false,
    };
    let go = ModelSettings::OpenCode {
        model: "kimi-k3".into(),
        go: true,
    };
    assert!(paid.is_remote() && go.is_remote());
    assert_eq!(paid.label(), "OpenCode · claude-sonnet-5-5");
    assert_eq!(go.label(), "OpenCode Go · kimi-k3");
    let notice = privacy_notice(&paid);
    assert!(
        notice.contains("OpenCode (https://opencode.ai/inference)"),
        "{notice}"
    );
    assert!(
        !notice.contains("a screenshot of that window alone"),
        "{notice}"
    );
    let opened = open(&paid, CredentialStore::default()).unwrap().unwrap();
    assert!(!opened.sees_images() && opened.is_remote());

    let dir = std::env::temp_dir().join(format!("howlpc-opencode-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let file = SettingsFile::at(dir.join("models.json"));
    let credentials = CredentialStore::default();
    assert_eq!(
        switch_on(&file, &credentials, &go, None),
        Err(ModelFailure::MissingKey)
    );
    assert_eq!(file.load(), Ok(ModelSettings::Off));
    save_api_key(
        &credentials,
        KeyProvider::OpenCode,
        OPENCODE_BASE_URL,
        OPENCODE_KEY,
    )
    .unwrap();
    switch_on(&file, &credentials, &go, None).unwrap();
    assert_eq!(file.load(), Ok(go));
    let saved = std::fs::read_to_string(file.path()).unwrap();
    assert!(
        !saved.contains(OPENCODE_KEY),
        "the key is never written to the file"
    );
}
