use howlpc::{
    actions::contract::{Action, ActionError, ActionExecutor, Operation, Route},
    browser::{
        CdpBrowser,
        contract::{BrowserUnavailable, NavigateError},
    },
    uia::contract::{ChangeKind, ElementRef, Role, TreeQuality, UiEvents, UiReader},
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(2);
const SHORT: Duration = Duration::from_millis(25);
const QUIET: Duration = Duration::from_millis(15);

#[test]
fn reads_ax_tree_and_dispatches_actions_against_current_refs() {
    let (mut browser, server) = mock(false);
    let snapshot = browser.snapshot();
    assert_eq!(snapshot.quality, TreeQuality::Usable);
    assert_eq!(
        snapshot
            .elements
            .iter()
            .map(|node| (node.role, node.name.as_str()))
            .collect::<Vec<_>>(),
        [
            (Role::Button, "Submit 🚀"),
            (Role::Edit, "E-mail \"address\""),
            (Role::Checkbox, "Agree"),
            (Role::Other, "Item"),
        ]
    );
    let target = snapshot.elements[0].reference;
    assert_eq!(browser.next_event(Duration::ZERO), None);
    for (operation, kind) in [
        (Operation::Invoke, ChangeKind::Invoked),
        (
            Operation::SetValue("hi\n\"Ω".into()),
            ChangeKind::ValueChanged,
        ),
        (Operation::Toggle, ChangeKind::StateChanged),
        (Operation::Select, ChangeKind::SelectionChanged),
        (Operation::Scroll { lines: -3 }, ChangeKind::Scrolled),
    ] {
        let receipt = browser
            .execute(&Action { target, operation }, Route::BackgroundOnly)
            .unwrap();
        assert_eq!(receipt.expected.source, target);
        assert_eq!(receipt.expected.kind, kind);
        assert_eq!(browser.next_event(Duration::ZERO), Some(receipt.expected));
    }
    let action = Action {
        target,
        operation: Operation::Invoke,
    };
    let unknown = Action {
        target: ElementRef { id: 99, ..target },
        ..action.clone()
    };
    assert_eq!(
        browser.execute(&unknown, Route::BackgroundOnly),
        Err(ActionError::StaleTarget)
    );
    browser.execute(&action, Route::ForegroundAllowed).unwrap();
    browser.discard_pending();
    assert_eq!(browser.next_event(SHORT), None);
    let next = browser.snapshot();
    assert!(next.version > snapshot.version);
    assert_eq!(
        browser.execute(&action, Route::BackgroundOnly),
        Err(ActionError::StaleTarget)
    );
    let removed = Action {
        target: next.elements[3].reference,
        operation: Operation::Invoke,
    };
    assert_eq!(
        browser.execute(&removed, Route::BackgroundOnly),
        Err(ActionError::StaleTarget)
    );
    assert_eq!(browser.next_event(Duration::ZERO), None);
    drop(browser);
    server.join().unwrap();
}

#[test]
fn refuses_to_dispatch_when_the_approved_node_changes_its_label() {
    let (mut browser, server) = mock_with_label_change(false, true);
    let snapshot = browser.snapshot();
    let approved = &snapshot.elements[0];
    assert_eq!(approved.name, "Submit 🚀");

    assert_eq!(
        browser.execute(
            &Action {
                target: approved.reference,
                operation: Operation::Invoke,
            },
            Route::BackgroundOnly,
        ),
        Err(ActionError::StaleTarget)
    );
    assert_eq!(browser.next_event(Duration::ZERO), None);
    drop(browser);
    server.join().unwrap();
}

#[test]
fn cancelled_toggle_returns_a_receipt_without_state_change_evidence() {
    let (mut browser, server) = mock(false);
    let target = browser.snapshot().elements[2].reference;
    let action = Action {
        target,
        operation: Operation::Toggle,
    };
    let receipt = browser.execute(&action, Route::BackgroundOnly).unwrap();
    assert_eq!(receipt.expected.source, target);
    assert_eq!(receipt.expected.kind, ChangeKind::StateChanged);
    assert_eq!(
        EventVerifier.verify(receipt, &mut browser, SHORT),
        Verification::Unknown
    );
    drop(browser);
    server.join().unwrap();
}

#[test]
fn scrolls_a_document_target_from_the_ax_root() {
    let (mut browser, server) = mock(false);
    browser.navigate("http://test/document").unwrap();
    let snapshot = browser.snapshot();
    assert_eq!(snapshot.elements[0].name, "Scrollable page");
    assert_eq!(snapshot.elements[0].role, Role::Document);
    let target = snapshot.elements[0].reference;
    let receipt = browser
        .execute(
            &Action {
                target,
                operation: Operation::Scroll { lines: 3 },
            },
            Route::BackgroundOnly,
        )
        .unwrap();
    assert_eq!(receipt.expected.kind, ChangeKind::Scrolled);
    assert_eq!(receipt.expected.source, target);
    assert_eq!(browser.next_event(Duration::ZERO), Some(receipt.expected));
    let receipt = browser
        .execute(
            &Action {
                target,
                operation: Operation::Scroll { lines: -3 },
            },
            Route::BackgroundOnly,
        )
        .unwrap();
    assert_eq!(receipt.expected.kind, ChangeKind::Scrolled);
    assert_eq!(browser.next_event(Duration::ZERO), None);
    drop(browser);
    server.join().unwrap();
}

#[test]
fn observes_idle_and_main_frame_url_changes() {
    let (mut browser, server) = mock(true);
    assert_eq!(browser.current_url().unwrap(), "about:blank");
    browser.navigate("http://test/next").unwrap();
    assert_eq!(
        browser.wait_for_url_change("about:blank", WAIT).as_deref(),
        Some("http://test/next")
    );
    assert!(!browser.wait_for_network_idle(QUIET, SHORT));
    browser.navigate("http://test/finish").unwrap();
    assert!(browser.wait_for_network_idle(QUIET, WAIT));
    assert_eq!(browser.wait_for_url_change("http://test/next", SHORT), None);
    browser.navigate("http://test/fragment").unwrap();
    assert_eq!(
        browser
            .wait_for_url_change("http://test/next", WAIT)
            .as_deref(),
        Some("http://test/next#hash")
    );
    assert_eq!(
        browser.wait_for_url_change("http://test/next#hash", SHORT),
        None
    );
    drop(browser);
    server.join().unwrap();
}

#[test]
fn navigation_stops_waiting_for_requests_abandoned_by_the_previous_document() {
    let (mut browser, server) = mock(false);
    browser.navigate("http://test/next").unwrap();
    assert!(!browser.wait_for_network_idle(QUIET, SHORT));
    browser.navigate("http://test/replacement").unwrap();
    assert!(!browser.wait_for_network_idle(QUIET, SHORT));
    browser.navigate("http://test/replacement-done").unwrap();
    assert!(browser.wait_for_network_idle(QUIET, WAIT));
    drop(browser);
    server.join().unwrap();
}

#[test]
fn handles_screenshot_and_missing_or_invalid_data() {
    let (mut browser, server) = mock(false);
    assert_eq!(
        browser.capture_screenshot_png().unwrap(),
        b"\x89PNG\r\n\x1a\n"
    );
    assert_eq!(browser.capture_screenshot_png(), Err(BrowserUnavailable));
    assert_eq!(browser.capture_screenshot_png(), Err(BrowserUnavailable));
    assert_eq!(
        browser
            .navigate("http://test/error")
            .unwrap_err()
            .to_string(),
        "Page.navigate errorText: ERR_FAILED"
    );
    browser.navigate("http://test/empty").unwrap();
    let snapshot = browser.snapshot();
    assert_eq!(snapshot.quality, TreeQuality::Usable);
    assert!(snapshot.elements.is_empty());
    browser.navigate("http://test/bad-tree").unwrap();
    assert_eq!(browser.snapshot().quality, TreeQuality::Unavailable);
    assert!(browser.wait_for_network_idle(QUIET, WAIT));
    drop(browser);
    server.join().unwrap();
}

#[test]
fn navigation_distinguishes_rejection_and_transport_failure() {
    let (mut browser, server) = mock(false);
    let rejected = browser.navigate("http://test/rejected").unwrap_err();
    assert!(matches!(&rejected, NavigateError::Rejected(_)));
    assert!(rejected.to_string().contains("Invalid URL"));
    assert!(rejected.to_string().contains("-32602"));
    let disconnected = browser.navigate("http://test/disconnect").unwrap_err();
    assert!(matches!(&disconnected, NavigateError::Transport(error)
        if error.kind() == std::io::ErrorKind::UnexpectedEof));
    server.join().unwrap();
}

#[test]
fn reports_unavailable_when_not_connected() {
    assert!(matches!(
        CdpBrowser::connect_http_endpoint("https://localhost:9222"),
        Err(BrowserUnavailable)
    ));
    let mut browser = CdpBrowser::default();
    assert_eq!(browser.current_url(), Err(BrowserUnavailable));
    assert_eq!(browser.snapshot().quality, TreeQuality::Unavailable);
    let action = Action {
        target: ElementRef { snapshot: 0, id: 0 },
        operation: Operation::Invoke,
    };
    assert_eq!(
        browser.execute(&action, Route::BackgroundOnly),
        Err(ActionError::Unavailable)
    );
    assert!(!browser.wait_for_network_idle(QUIET, WAIT));
}

fn mock(new_target: bool) -> (CdpBrowser, JoinHandle<()>) {
    mock_with_label_change(new_target, false)
}

fn mock_with_label_change(new_target: bool, changed_label: bool) -> (CdpBrowser, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let target = format!(
            r#"{{"type":"page","webSocketDebuggerUrl":"ws://{address}/devtools/page/test"}}"#
        );
        let mut list = accept(&listener);
        assert_eq!(request(&mut list)[0], "GET /json/list HTTP/1.1");
        if new_target {
            respond(list.get_mut(), r#"[{"type":"worker"}]"#);
            let mut new = accept(&listener);
            assert_eq!(request(&mut new)[0], "PUT /json/new?about:blank HTTP/1.1");
            let body = format!("{:x}\r\n{target}\r\n0\r\n\r\n", target.len());
            write!(
                new.get_mut(),
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{body}"
            )
            .unwrap();
        } else {
            respond(list.get_mut(), &format!("[{target}]"));
        }
        let mut websocket = accept(&listener);
        let headers = request(&mut websocket);
        assert_eq!(headers[0], "GET /devtools/page/test HTTP/1.1");
        let key = headers
            .iter()
            .find_map(|header| header.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap();
        let accept_key = websocket_accept(key);
        write!(websocket.get_mut(), "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_key}\r\n\r\n").unwrap();
        serve_cdp(websocket, changed_label);
    });
    (
        CdpBrowser::connect_http_endpoint(&format!("http://{address}")).unwrap(),
        server,
    )
}

fn accept(listener: &TcpListener) -> BufReader<TcpStream> {
    let (stream, _) = listener.accept().unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    stream.set_nodelay(true).unwrap();
    BufReader::new(stream)
}

fn request(stream: &mut BufReader<TcpStream>) -> Vec<String> {
    stream
        .lines()
        .map(Result::unwrap)
        .take_while(|line| !line.is_empty())
        .collect()
}

fn respond(stream: &mut TcpStream, body: &str) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn read_frame(stream: &mut BufReader<TcpStream>) -> Option<(u8, Vec<u8>)> {
    let mut first = [0; 2];
    if let Err(error) = stream.read_exact(&mut first) {
        assert_eq!(error.kind(), std::io::ErrorKind::UnexpectedEof);
        return None;
    }
    assert_eq!(first[0] & 0xf0, 0x80);
    assert_eq!(first[1] & 0x80, 0x80);
    let mut length = u64::from(first[1] & 127);
    if length > 125 {
        let mut extended = [0; 8];
        let start = if length == 126 { 6 } else { 0 };
        stream.read_exact(&mut extended[start..]).unwrap();
        length = u64::from_be_bytes(extended);
    }
    let mut mask = [0; 4];
    stream.read_exact(&mut mask).unwrap();
    let mut payload = vec![0; length as usize];
    stream.read_exact(&mut payload).unwrap();
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[index % 4];
    }
    Some((first[0] & 15, payload))
}

fn send_frame(stream: &mut TcpStream, first: u8, payload: &[u8]) {
    if payload.len() <= 125 {
        stream.write_all(&[first, payload.len() as u8]).unwrap();
    } else {
        stream.write_all(&[first, 126]).unwrap();
        stream
            .write_all(&(payload.len() as u16).to_be_bytes())
            .unwrap();
    }
    stream.write_all(payload).unwrap();
}

const AX: &str = r#"{"nodes":[
    {"backendDOMNodeId":41,"role":{"value":"button"},"name":{"value":"Submit \ud83d\ude80"}},
    {"backendDOMNodeId":42,"role":{"value":"textbox"},"name":{"value":"E-mail \"address\""}},
    {"backendDOMNodeId":43,"role":{"value":"checkbox"},"name":{"value":"Agree"}},
    {"backendDOMNodeId":44,"role":{"value":"option"},"name":{"value":"Item"}},
    {"backendDOMNodeId":45,"ignored":true,"role":{"value":"button"}},
    {"backendDOMNodeId":47,"role":{"value":"StaticText"},"name":{"value":"Item"}},
    {"role":{"value":"button"},"name":{"value":"no DOM ref"}}
]}"#;

fn serve_cdp(mut stream: BufReader<TcpStream>, changed_label: bool) {
    let enable = [
        "Page.enable",
        "DOM.enable",
        "Accessibility.enable",
        "Network.enable",
        "Runtime.enable",
    ];
    let mut commands = 0;
    let mut actions = 0;
    let mut screenshots = 0;
    let mut ax = AX;
    while let Some((opcode, data)) = read_frame(&mut stream) {
        assert_eq!(opcode, 1);
        let command = String::from_utf8(data).unwrap();
        let id = command
            .split_once(r#""id":"#)
            .unwrap()
            .1
            .split(',')
            .next()
            .unwrap();
        let method = command
            .split_once(r#""method":""#)
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        if commands < enable.len() {
            assert_eq!(method, enable[commands]);
        }
        commands += 1;
        let mut fragmented = false;
        let result = match method {
            "Page.enable"
            | "DOM.enable"
            | "Accessibility.enable"
            | "Network.enable"
            | "Runtime.enable" => "{}",
            "Page.getFrameTree" => r#"{"frameTree":{"frame":{"id":"main","url":"about:blank"}}}"#,
            "Accessibility.getFullAXTree" => {
                fragmented = ax == AX;
                ax
            }
            "Accessibility.getPartialAXTree" if changed_label => {
                assert!(command.contains(r#""objectId":"resolved-id""#));
                assert!(command.contains(r#""fetchRelatives":false"#));
                r#"{"nodes":[{"backendDOMNodeId":41,"role":{"value":"button"},"name":{"value":"Other action"}}]}"#
            }
            "Accessibility.getPartialAXTree" => {
                assert!(command.contains(r#""fetchRelatives":false"#));
                let backend_id = if command.contains(r#""objectId":"resolved-id""#) {
                    41
                } else if command.contains(r#""objectId":"cancelled-toggle""#) {
                    43
                } else {
                    assert!(command.contains(r#""objectId":"document""#));
                    46
                };
                let tree: serde_json::Value = serde_json::from_str(ax).unwrap();
                let node = tree["nodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|node| node["backendDOMNodeId"].as_u64() == Some(backend_id))
                    .unwrap();
                let response = serde_json::json!({"id": id.parse::<u64>().unwrap(), "result": {"nodes": [node]}});
                send_frame(stream.get_mut(), 0x81, response.to_string().as_bytes());
                continue;
            }
            "DOM.resolveNode" if command.contains(r#""backendNodeId":44"#) => {
                let rejected = format!(
                    r#"{{"id":{id},"error":{{"code":-32000,"message":"No node with given id found"}}}}"#
                );
                send_frame(stream.get_mut(), 0x81, rejected.as_bytes());
                continue;
            }
            "DOM.resolveNode" if command.contains(r#""backendNodeId":43"#) => {
                r#"{"object":{"objectId":"cancelled-toggle"}}"#
            }
            "DOM.resolveNode" if command.contains(r#""backendNodeId":46"#) => {
                r#"{"object":{"objectId":"document"}}"#
            }
            "DOM.resolveNode" => {
                assert!(command.contains(r#""backendNodeId":41"#));
                r#"{"object":{"objectId":"resolved-id"}}"#
            }
            "Runtime.callFunctionOn" if command.contains(r#""objectId":"cancelled-toggle""#) => {
                assert!(command.contains("this.checked"));
                assert!(command.contains("this.getAttribute('aria-checked')"));
                assert!(command.contains("const before = state();"));
                assert!(command.contains("this.click();"));
                assert!(command.contains("return state() !== before;"));
                r#"{"result":{"type":"boolean","value":false}}"#
            }
            "Runtime.callFunctionOn" if command.contains(r#""objectId":"document""#) => {
                assert!(command.contains("const doc = this.ownerDocument || this;"));
                assert!(command.contains("const win = doc.defaultView || window;"));
                assert!(command.contains("this.nodeType === 9"));
                assert!(command.contains("doc.scrollingElement"));
                assert!(command.contains("target.scrollBy"));
                assert!(command.contains("win.scrollY : target.scrollTop"));
                assert!(command.contains("const before = position();"));
                assert!(command.contains("return position() !== before;"));
                if command.contains(r#"{"value":-3}"#) {
                    r#"{"result":{"type":"boolean","value":false}}"#
                } else {
                    assert!(command.contains(r#"{"value":3}"#));
                    r#"{"result":{"type":"boolean","value":true}}"#
                }
            }
            "Runtime.callFunctionOn" => {
                assert!(
                    !changed_label,
                    "must not dispatch after the approved label changes"
                );
                assert!(command.contains(r#""objectId":"resolved-id""#));
                assert!(command.contains(r#""userGesture":false"#));
                match actions {
                    0 | 5 => assert!(command.contains("this.click()")),
                    1 => {
                        assert!(command.contains("dispatchEvent"));
                        assert!(command.contains(r#"{"value":"hi\u000a\"Ω"}"#));
                    }
                    2 => assert!(command.contains("input[type=checkbox]")),
                    3 => assert!(command.contains("this.selected = true")),
                    4 => {
                        assert!(command.contains("target.scrollBy"));
                        assert!(command.contains(r#"{"value":-3}"#));
                    }
                    _ => panic!("unexpected action"),
                }
                actions += 1;
                r#"{"result":{"type":"boolean","value":true}}"#
            }
            "Runtime.releaseObject" => "{}",
            "Page.navigate" if command.contains("http://test/rejected") => {
                let response =
                    format!(r#"{{"id":{id},"error":{{"code":-32602,"message":"Invalid URL"}}}}"#);
                send_frame(stream.get_mut(), 0x81, response.as_bytes());
                continue;
            }
            "Page.navigate" if command.contains("http://test/disconnect") => return,
            "Page.navigate" => navigation(&command, stream.get_mut(), &mut ax),
            "Page.captureScreenshot" => {
                assert!(command.contains(r#""format":"png""#));
                screenshots += 1;
                match screenshots {
                    1 => r#"{"data":"iVBORw0KGgo="}"#,
                    2 => r#"{"data":"invalid="}"#,
                    _ => "{}",
                }
            }
            _ => panic!("unexpected command {command}"),
        };
        let response = format!(r#"{{"id":{id},"result":{result}}}"#);
        if fragmented {
            let (first, rest) = response.as_bytes().split_at(25);
            send_frame(stream.get_mut(), 0x01, first);
            send_frame(stream.get_mut(), 0x89, b"ping");
            send_frame(stream.get_mut(), 0x80, rest);
            assert_eq!(read_frame(&mut stream), Some((10, b"ping".to_vec())));
        } else {
            send_frame(stream.get_mut(), 0x81, response.as_bytes());
        }
    }
    assert!(commands >= enable.len());
}

fn navigation(command: &str, stream: &mut TcpStream, ax: &mut &'static str) -> &'static str {
    let send = |stream: &mut TcpStream, event: &str| send_frame(stream, 0x81, event.as_bytes());
    if command.contains("http://test/next") {
        send(
            stream,
            r#"{"method":"Network.requestWillBeSent","params":{"requestId":"1","loaderId":"old"}}"#,
        );
        send(
            stream,
            r#"{"method":"Network.requestWillBeSent","params":{"requestId":"2","loaderId":"old"}}"#,
        );
        send(
            stream,
            r#"{"method":"Network.requestWillBeSent","params":{"requestId":"2","loaderId":"old"}}"#,
        );
        send(
            stream,
            r#"{"method":"Page.frameNavigated","params":{"frame":{"id":"main","url":"http://test/next","loaderId":"old"}}}"#,
        );
    } else if command.contains("http://test/finish") {
        send(
            stream,
            r#"{"method":"Network.loadingFinished","params":{"requestId":"1"}}"#,
        );
        send(
            stream,
            r#"{"method":"Network.loadingFailed","params":{"requestId":"2"}}"#,
        );
        send(
            stream,
            r#"{"method":"Page.frameNavigated","params":{"frame":{"id":"child","parentId":"main","url":"http://test/subframe"}}}"#,
        );
        send(
            stream,
            r#"{"method":"Page.navigatedWithinDocument","params":{"frameId":"child","url":"http://test/subframe#hash"}}"#,
        );
    } else if command.contains("http://test/fragment") {
        send(
            stream,
            r#"{"method":"Page.navigatedWithinDocument","params":{"frameId":"main","url":"http://test/next#hash"}}"#,
        );
    } else if command.contains("http://test/replacement-done") {
        send(
            stream,
            r#"{"method":"Network.loadingFinished","params":{"requestId":"3"}}"#,
        );
    } else if command.contains("http://test/replacement") {
        send(
            stream,
            r#"{"method":"Network.requestWillBeSent","params":{"requestId":"3","loaderId":"new"}}"#,
        );
        send(
            stream,
            r#"{"method":"Page.frameNavigated","params":{"frame":{"id":"main","url":"http://test/replacement","loaderId":"new"}}}"#,
        );
    } else if command.contains("http://test/error") {
        return r#"{"errorText":"ERR_FAILED"}"#;
    } else if command.contains("http://test/empty") {
        *ax = r#"{"nodes":[]}"#;
    } else if command.contains("http://test/bad-tree") {
        *ax = "{}";
    } else if command.contains("http://test/document") {
        *ax = r#"{"nodes":[{"backendDOMNodeId":46,"role":{"value":"RootWebArea"},"name":{"value":"Scrollable page"}}]}"#;
    }
    r#"{"frameId":"main"}"#
}

fn websocket_accept(client_key: &str) -> String {
    let mut block = format!("{client_key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").into_bytes();
    // The 60-byte input leaves no room for length in that first block.
    let bit_length = (block.len() as u64) * 8;
    block.push(0x80);
    block.resize(120, 0);
    block.extend_from_slice(&bit_length.to_be_bytes());
    let mut digest = [
        0x67452301_u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for chunk in block.as_chunks::<64>().0 {
        let mut schedule = [0_u32; 80];
        for (index, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            schedule[index] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            schedule[i] = (schedule[i - 16] ^ schedule[i - 14] ^ schedule[i - 8] ^ schedule[i - 3])
                .rotate_left(1);
        }
        let mut state = digest;
        for (i, word) in schedule.into_iter().enumerate() {
            let [a, b, c, d, e] = state;
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5a827999),
                1 => (b ^ c ^ d, 0x6ed9eba1),
                2 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            state = [
                a.rotate_left(5)
                    .wrapping_add(f)
                    .wrapping_add(e)
                    .wrapping_add(k)
                    .wrapping_add(word),
                a,
                b.rotate_left(30),
                c,
                d,
            ];
        }
        for (target, value) in digest.iter_mut().zip(state) {
            *target = target.wrapping_add(value);
        }
    }
    let capacity = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".as_bytes();
    let mut buffer = 0_u32;
    let mut bits = 0;
    let mut output = String::new();
    for byte in digest.into_iter().flat_map(u32::to_be_bytes) {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            output.push(capacity[((buffer >> bits) & 63) as usize] as char);
        }
    }
    output.push(capacity[((buffer << (6 - bits)) & 63) as usize] as char);
    output.push('=');
    output
}

/// A page with one button that renames itself Review, Send, Sent as it is clicked,
/// recording each click so a test can tell how many landed.
fn mock_button_page(clicks: Arc<Mutex<Vec<String>>>) -> (CdpBrowser, JoinHandle<()>) {
    fn serve(mut stream: BufReader<TcpStream>, clicks: Arc<Mutex<Vec<String>>>) {
        let enable = [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Network.enable",
            "Runtime.enable",
        ];
        let names = ["Review", "Send", "Sent"];
        let mut commands = 0;
        while let Some((opcode, data)) = read_frame(&mut stream) {
            assert_eq!(opcode, 1);
            let command = String::from_utf8(data).unwrap();
            let id = command
                .split_once(r#""id":"#)
                .unwrap()
                .1
                .split(',')
                .next()
                .unwrap();
            let method = command
                .split_once(r#""method":""#)
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap();
            if commands < enable.len() {
                assert_eq!(method, enable[commands]);
            }
            commands += 1;
            let result = match method {
                "Page.enable"
                | "DOM.enable"
                | "Accessibility.enable"
                | "Network.enable"
                | "Runtime.enable" => "{}".to_owned(),
                "Page.getFrameTree" => {
                    r#"{"frameTree":{"frame":{"id":"main","url":"about:blank"}}}"#.to_owned()
                }
                "Accessibility.getFullAXTree" | "Accessibility.getPartialAXTree" => {
                    let name = names[clicks.lock().unwrap().len().min(names.len() - 1)];
                    format!(
                        r#"{{"nodes":[{{"backendDOMNodeId":41,"role":{{"value":"button"}},"name":{{"value":"{name}"}}}}]}}"#
                    )
                }
                "DOM.resolveNode" => r#"{"object":{"objectId":"resolved-id"}}"#.to_owned(),
                "Runtime.callFunctionOn" => {
                    clicks.lock().unwrap().push(command.clone());
                    r#"{"result":{"type":"boolean","value":true}}"#.to_owned()
                }
                "Runtime.releaseObject" => "{}".to_owned(),
                _ => panic!("unexpected command {command}"),
            };
            let response = format!(r#"{{"id":{id},"result":{result}}}"#);
            send_frame(stream.get_mut(), 0x81, response.as_bytes());
        }
    }

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let target = format!(
            r#"{{"type":"page","webSocketDebuggerUrl":"ws://{address}/devtools/page/test"}}"#
        );
        let mut list = accept(&listener);
        assert_eq!(request(&mut list)[0], "GET /json/list HTTP/1.1");
        respond(list.get_mut(), &format!("[{target}]"));
        let mut websocket = accept(&listener);
        let headers = request(&mut websocket);
        assert_eq!(headers[0], "GET /devtools/page/test HTTP/1.1");
        let key = headers
            .iter()
            .find_map(|header| header.strip_prefix("Sec-WebSocket-Key: "))
            .unwrap();
        let accept_key = websocket_accept(key);
        write!(websocket.get_mut(), "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_key}\r\n\r\n").unwrap();
        serve(websocket, clicks);
    });
    let browser = CdpBrowser::connect_http_endpoint(&format!("http://{address}")).unwrap();
    (browser, server)
}

#[test]
fn browser_focus_is_refused_on_a_background_only_route() {
    let clicks = Arc::new(Mutex::new(Vec::new()));
    let (mut browser, server) = mock_button_page(clicks.clone());
    let target = browser.snapshot().elements[0].reference;
    assert_eq!(
        browser.execute(
            &Action {
                target,
                operation: Operation::Focus,
            },
            Route::BackgroundOnly,
        ),
        Err(ActionError::Unavailable)
    );
    assert!(
        clicks.lock().unwrap().is_empty(),
        "focus must not reach the page in the background"
    );
    browser
        .execute(
            &Action {
                target,
                operation: Operation::Focus,
            },
            Route::ForegroundAllowed,
        )
        .unwrap();
    assert_eq!(clicks.lock().unwrap().len(), 1);
    drop(browser);
    server.join().unwrap();
}

/// A headless Chrome on a free port, connected, or `None` when Chrome is not
/// installed. The browser is killed when the returned guard drops.
fn headless_chrome() -> Option<(CdpBrowser, Chrome)> {
    let binary = if cfg!(windows) {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|root| {
                std::path::PathBuf::from(root).join(r"Google\Chrome\Application\chrome.exe")
            })
            .find(|path| path.is_file())?
    } else {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .flat_map(|dir| {
                [
                    "google-chrome",
                    "google-chrome-stable",
                    "chromium",
                    "chromium-browser",
                ]
                .map(|name| dir.join(name))
            })
            .find(|file| file.is_file())?
    };
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .ok()?
        .local_addr()
        .ok()?
        .port();
    let profile = std::env::temp_dir().join(format!("howl-chrome-{}-{port}", std::process::id()));
    let mut command = std::process::Command::new(binary);
    command
        .arg(format!("--remote-debugging-port={port}"))
        .arg("--remote-debugging-address=127.0.0.1")
        .arg(format!("--user-data-dir={}", profile.display()))
        .args([
            "--headless",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if cfg!(target_os = "linux") {
        // Containers often lack the user namespaces Chrome's sandbox needs.
        command.arg("--no-sandbox");
    }
    let child = command.arg("about:blank").spawn().ok()?;
    let chrome = Chrome(child);
    let endpoint = format!("http://127.0.0.1:{port}");
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        match CdpBrowser::connect_http_endpoint(&endpoint) {
            Ok(browser) => return Some((browser, chrome)),
            Err(_) if std::time::Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return None,
        }
    }
}

struct Chrome(std::process::Child);

impl Drop for Chrome {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Serve `html` at every request on a local port.
fn serve_page(html: &str) -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let html = html.to_owned();
    let server = thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut headers = Vec::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                headers.push(line);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
        }
    });
    (format!("http://{address}/"), server)
}

/// The name of the element with `role`, after a fresh look at the page.
fn name_of(browser: &mut CdpBrowser, role: Role) -> Option<String> {
    browser
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == role)
        .map(|element| element.name)
}

#[test]
#[ignore = "requires locally installed Chrome"]
fn a_browser_double_click_clicks_exactly_twice() {
    let Some((mut browser, _chrome)) = headless_chrome() else {
        return;
    };
    let (url, _server) = serve_page(
        r#"<script>let count = 0;</script>
<button onclick="document.title = 'clicks:' + (++count)">Count</button>"#,
    );
    browser.navigate(&url).unwrap();
    browser.wait_for_network_idle(QUIET, WAIT);
    let button = browser
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == Role::Button)
        .expect("the counter button");
    browser
        .execute(
            &Action {
                target: button.reference,
                operation: Operation::DoubleClick,
            },
            Route::BackgroundOnly,
        )
        .unwrap();
    assert_eq!(
        name_of(&mut browser, Role::Document).as_deref(),
        Some("clicks:2"),
        "a double click is exactly two clicks"
    );
}

#[test]
#[ignore = "requires locally installed Chrome"]
fn a_browser_double_click_fires_two_clicks_and_one_dblclick() {
    let Some((mut browser, _chrome)) = headless_chrome() else {
        return;
    };
    let (url, _server) = serve_page(
        r#"<script>let clicks = 0, dblclicks = 0;
let count = () => document.title = clicks + ' clicks, ' + dblclicks + ' dblclicks';</script>
<button onclick="clicks += 1; count()" ondblclick="dblclicks += 1; count()">Count</button>
<button ondblclick="this.textContent = 'Opened'">Folder</button>"#,
    );
    browser.navigate(&url).unwrap();
    browser.wait_for_network_idle(QUIET, WAIT);
    let button = browser
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == Role::Button && element.name == "Count")
        .expect("the counter button");
    browser
        .execute(
            &Action {
                target: button.reference,
                operation: Operation::DoubleClick,
            },
            Route::BackgroundOnly,
        )
        .unwrap();
    assert_eq!(
        name_of(&mut browser, Role::Document).as_deref(),
        Some("2 clicks, 1 dblclicks")
    );
    let folder = browser
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == Role::Button && element.name == "Folder")
        .expect("the folder button");
    browser
        .execute(
            &Action {
                target: folder.reference,
                operation: Operation::DoubleClick,
            },
            Route::BackgroundOnly,
        )
        .unwrap();
    assert!(
        browser
            .snapshot()
            .elements
            .iter()
            .any(|element| element.name == "Opened"),
        "an ondblclick-only item is opened"
    );
}

#[test]
#[ignore = "requires locally installed Chrome"]
fn a_browser_double_click_does_not_fire_on_a_control_disabled_by_the_second_click() {
    let Some((mut browser, _chrome)) = headless_chrome() else {
        return;
    };
    let (url, _server) = serve_page(
        r#"<script>let clicks = 0, dblclicks = 0;
let count = () => document.title = clicks + ' clicks, ' + dblclicks + ' dblclicks';</script>
<button onclick="clicks += 1; if (clicks === 2) this.disabled = true; count()" ondblclick="dblclicks += 1; count()">Count</button>"#,
    );
    browser.navigate(&url).unwrap();
    browser.wait_for_network_idle(QUIET, WAIT);
    let button = browser
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == Role::Button)
        .expect("the counter button");
    let result = browser.execute(
        &Action {
            target: button.reference,
            operation: Operation::DoubleClick,
        },
        Route::BackgroundOnly,
    );
    let verified = result.map(|receipt| EventVerifier.verify(receipt, &mut browser, SHORT));
    assert_ne!(
        verified,
        Ok(Verification::Verified),
        "a control the clicks disabled is not double-clicked"
    );
    assert_eq!(
        name_of(&mut browser, Role::Document).as_deref(),
        Some("2 clicks, 0 dblclicks")
    );
}

#[test]
#[ignore = "requires locally installed Chrome"]
fn a_browser_double_click_stops_if_the_control_changes_after_the_first_click() {
    let Some((mut browser, _chrome)) = headless_chrome() else {
        return;
    };
    let (url, _server) = serve_page(
        r#"<script>let clicks = 0;</script>
<button onclick="clicks += 1; this.textContent = clicks === 2 ? 'Send' : clicks > 2 ? 'Sent' : 'Review'">Review</button>"#,
    );
    browser.navigate(&url).unwrap();
    browser.wait_for_network_idle(QUIET, WAIT);
    let button = browser
        .snapshot()
        .elements
        .into_iter()
        .find(|element| element.role == Role::Button)
        .expect("the Review button");
    assert_eq!(button.name, "Review");
    let _ = browser.execute(
        &Action {
            target: button.reference,
            operation: Operation::DoubleClick,
        },
        Route::BackgroundOnly,
    );
    assert_eq!(
        name_of(&mut browser, Role::Button).as_deref(),
        Some("Send"),
        "the second click must not land on the control the first one changed"
    );
}
