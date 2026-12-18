//! Opt-in planner models through the public API: settings persist, off sends
//! nothing, and a local OpenAI-compatible server drives the planner model.

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use howlpc::{
    brain::{
        CredentialStore,
        models::{self, ModelFailure, ModelSettings, SettingsFile},
    },
    planner::{Model, ModelError, Prompt},
};

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("howlpc-brain-models-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    dir.join("HowlPC").join("models.json")
}

/// Answers one request with `response` and counts connections.
fn serve(response: String) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        count.fetch_add(1, Ordering::SeqCst);
        let mut reader = BufReader::new(stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        reader.into_inner().write_all(response.as_bytes()).unwrap();
    });
    (url, hits)
}

fn stream(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn prompt() -> Prompt {
    Prompt {
        system: "rules".into(),
        user: "Instruction 1: open Notepad".into(),
        image: None,
        grammar: String::new(),
    }
}

#[test]
fn the_choice_persists_and_switching_off_is_saved() {
    let file = SettingsFile::at(scratch("persist"));
    assert_eq!(file.load(), Ok(ModelSettings::Off));
    let local = ModelSettings::Local {
        url: "http://127.0.0.1:11434".into(),
        model: "qwen3:1.7b".into(),
    };
    models::switch_on(&file, &CredentialStore::default(), &local, None).unwrap();
    assert_eq!(SettingsFile::at(file.path()).load(), Ok(local));
    models::switch_off(&file).unwrap();
    assert_eq!(SettingsFile::at(file.path()).load(), Ok(ModelSettings::Off));
    assert_eq!(
        fs::read_to_string(file.path()).unwrap().trim(),
        "{\n  \"provider\": \"off\"\n}"
    );

    fs::write(file.path(), "{\"provider\":\"mystery\"}").unwrap();
    assert_eq!(file.load(), Err(ModelFailure::InvalidSettings));
    fs::write(
        file.path(),
        "{\"provider\":\"local\",\"url\":\"http://192.168.1.9:11434\",\"model\":\"m\"}",
    )
    .unwrap();
    assert_eq!(file.load(), Err(ModelFailure::InvalidSettings));
    let _ = fs::remove_dir_all(file.path().parent().unwrap().parent().unwrap());
}

#[cfg(not(windows))]
#[test]
fn a_key_is_kept_out_of_the_settings_file_and_required_to_switch_on() {
    let file = SettingsFile::at(scratch("key"));
    let credentials = CredentialStore::default();
    let anthropic = ModelSettings::Anthropic {
        model: "claude-test".into(),
    };
    assert_eq!(
        models::switch_on(&file, &credentials, &anthropic, None),
        Err(ModelFailure::MissingKey)
    );
    assert_eq!(file.load(), Ok(ModelSettings::Off));
    models::switch_on(&file, &credentials, &anthropic, Some("sk-ant-very-secret")).unwrap();
    assert_eq!(file.load(), Ok(anthropic.clone()));
    assert!(!fs::read_to_string(file.path()).unwrap().contains("sk-ant"));
    models::switch_on(&file, &credentials, &anthropic, None).unwrap();

    let chatgpt = ModelSettings::ChatGpt {
        account: "client-unknown".into(),
        model: "gpt-test".into(),
    };
    assert_eq!(
        models::switch_on(&file, &credentials, &chatgpt, None),
        Err(ModelFailure::NotSignedIn)
    );
    assert_eq!(file.load(), Ok(anthropic));
    let _ = fs::remove_dir_all(file.path().parent().unwrap().parent().unwrap());
}

#[test]
fn off_opens_no_model_and_says_nothing_is_sent() {
    assert!(
        models::open(&ModelSettings::Off, CredentialStore::default())
            .unwrap()
            .is_none()
    );
    assert!(models::privacy_notice(&ModelSettings::Off).contains("Nothing is sent"));
    let cloud = models::privacy_notice(&ModelSettings::Anthropic { model: "m".into() });
    assert!(cloud.contains("instruction") && cloud.contains("controls table"));
    let local = models::privacy_notice(&ModelSettings::Local {
        url: "http://127.0.0.1:1234".into(),
        model: "m".into(),
    });
    assert!(local.contains("nothing leaves this PC"));
}

#[test]
fn a_local_server_drives_the_planner_model_interface() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"done\\\":\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"Opened.\\\"}\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    let (url, hits) = serve(stream(body));
    let settings = ModelSettings::Local {
        url,
        model: "tiny".into(),
    };
    let mut model = models::open(&settings, CredentialStore::default())
        .unwrap()
        .unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 0, "opening sends nothing");
    let text: Result<String, ModelError> = model.reply(&prompt()).collect();
    assert_eq!(text.unwrap(), "{\"done\":\"Opened.\"}");
    assert_eq!(model.last_failure(), None);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[test]
fn a_stopped_local_server_is_reported_in_plain_words() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let settings = ModelSettings::Local {
        url: url.clone(),
        model: "tiny".into(),
    };
    let mut model = models::open(&settings, CredentialStore::default())
        .unwrap()
        .unwrap();
    let items: Vec<_> = model.reply(&prompt()).collect();
    assert_eq!(
        items,
        vec![Err(ModelError {
            text: format!(
                "Howl can't reach the model server at {url}. Start it, or turn off \"A model server on this PC\" in Models to use the built-in model"
            ),
            failure: Some(ModelFailure::Unreachable),
        })]
    );
    assert_eq!(model.last_failure(), Some(ModelFailure::Unreachable));
}
