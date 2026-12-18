use super::{
    cdp::{CommandError, Session},
    contract::{Browser, BrowserDriver, BrowserUnavailable, NavigateError},
    json::JsonValue as Json,
    profile::{BrowserProcess, CdpConfig},
    ws::{deadline, decode_base64},
};
use crate::{
    actions::contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    uia::contract::{
        ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiEvents, UiReader,
    },
};
use std::{
    collections::{HashMap, VecDeque},
    io, thread,
    time::{Duration, Instant},
};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, PartialEq, Eq)]
struct Target {
    backend_id: u64,
    role: Option<String>,
    name: Option<String>,
}

impl Target {
    fn from_ax_node(node: &Json) -> Option<Self> {
        if matches!(node.get("ignored"), Some(Json::Bool(true))) {
            return None;
        }
        Some(Self {
            backend_id: node.get("backendDOMNodeId")?.u64()?,
            role: ax_value(node, "role").map(str::to_owned),
            name: ax_value(node, "name").map(str::to_owned),
        })
    }
}

pub struct CdpBrowser {
    config: CdpConfig,
    session: Option<Session>,
    process: Option<BrowserProcess>,
    version: u64,
    targets: HashMap<u64, Target>,
    evidence: VecDeque<UiEvent>,
    pending_requests: HashMap<String, String>,
    last_network_activity: Option<Instant>,
    main_frame: Option<String>,
    main_loader: Option<String>,
    url: Option<String>,
}

impl Default for CdpBrowser {
    fn default() -> Self {
        Self::new(CdpConfig::default())
    }
}

impl CdpBrowser {
    pub fn new(config: CdpConfig) -> Self {
        Self {
            config,
            session: None,
            process: None,
            version: 0,
            targets: HashMap::new(),
            evidence: VecDeque::new(),
            pending_requests: HashMap::new(),
            last_network_activity: None,
            main_frame: None,
            main_loader: None,
            url: None,
        }
    }

    /// Connect to a running agent browser. The endpoint must be a loopback HTTP URL.
    pub fn connect_http_endpoint(endpoint: &str) -> Result<Self, BrowserUnavailable> {
        let mut browser = Self::new(CdpConfig {
            debug_endpoint: Some(endpoint.into()),
            ..CdpConfig::default()
        });
        browser.attach(endpoint, deadline(browser.config.startup_timeout))?;
        Ok(browser)
    }

    fn attach(&mut self, endpoint: &str, until: Instant) -> Result<(), BrowserUnavailable> {
        let mut session = Session::connect(endpoint, until).map_err(|_| BrowserUnavailable)?;
        for domain in [
            "Page.enable",
            "DOM.enable",
            "Accessibility.enable",
            "Network.enable",
            "Runtime.enable",
        ] {
            session
                .send(domain, Json::object([]), until)
                .map_err(|_| BrowserUnavailable)?;
        }
        let tree = session
            .send("Page.getFrameTree", Json::object([]), until)
            .map_err(|_| BrowserUnavailable)?;
        self.session = Some(session);
        if let Some(frame) = tree.get("frameTree").and_then(|tree| tree.get("frame")) {
            self.set_main_frame(frame);
            self.update_main_loader(frame);
        }
        self.apply_buffered_events();
        Ok(())
    }

    fn clear_session(&mut self) {
        self.session = None;
        self.targets.clear();
        self.evidence.clear();
        self.pending_requests.clear();
        self.last_network_activity = None;
        self.main_frame = None;
        self.main_loader = None;
        self.url = None;
    }

    fn close_owned_browser(&mut self) {
        if self.process.is_some()
            && let Some(session) = &mut self.session
        {
            let _ = session.send(
                "Browser.close",
                Json::object([]),
                deadline(Duration::from_millis(250)),
            );
        }
        self.clear_session();
        self.process = None;
    }

    fn send(&mut self, method: &str, params: Json) -> Result<Json, CommandError> {
        let result = self
            .session
            .as_mut()
            .ok_or_else(|| {
                CommandError::Transport(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "no active CDP session",
                ))
            })?
            .send(method, params, deadline(COMMAND_TIMEOUT));
        if matches!(result, Err(CommandError::Transport(_))) {
            self.clear_session();
        } else {
            self.apply_buffered_events();
        }
        result
    }

    fn apply_buffered_events(&mut self) {
        while let Some(event) = self.session.as_mut().and_then(Session::take_event) {
            self.apply_event(&event);
        }
    }

    fn poll_event(&mut self, until: Instant) -> bool {
        let Some(session) = &mut self.session else {
            return false;
        };
        match session.poll_event(until) {
            Ok(Some(event)) => {
                self.apply_event(&event);
                true
            }
            Ok(None) => false,
            Err(_) => {
                self.clear_session();
                false
            }
        }
    }

    fn apply_event(&mut self, event: &Json) {
        let Some(params) = event.get("params") else {
            return;
        };
        match event.get("method").and_then(Json::str) {
            Some("Network.requestWillBeSent") => {
                if let Some(id) = params.get("requestId").and_then(Json::str) {
                    let loader = params.get("loaderId").and_then(Json::str).unwrap_or("");
                    self.pending_requests.insert(id.into(), loader.into());
                    self.last_network_activity = Some(Instant::now());
                }
            }
            Some("Network.loadingFinished" | "Network.loadingFailed") => {
                if let Some(id) = params.get("requestId").and_then(Json::str) {
                    self.pending_requests.remove(id);
                    self.last_network_activity = Some(Instant::now());
                }
            }
            Some("DOM.documentUpdated") => self.targets.clear(),
            Some("Page.frameNavigated") => {
                if let Some(frame) = params.get("frame")
                    && frame.get("parentId").is_none()
                {
                    self.set_main_frame(frame);
                    self.update_main_loader(frame);
                    self.targets.clear();
                }
            }
            Some("Page.navigatedWithinDocument") => {
                if self.main_frame.is_some()
                    && params.get("frameId").and_then(Json::str) == self.main_frame.as_deref()
                    && let Some(url) = params.get("url").and_then(Json::str)
                {
                    self.url = Some(url.into());
                }
            }
            _ => {}
        }
    }

    fn set_main_frame(&mut self, frame: &Json) {
        if let Some(id) = frame.get("id").and_then(Json::str) {
            self.main_frame = Some(id.into());
        }
        if let Some(url) = frame.get("url").and_then(Json::str) {
            let fragment = frame.get("urlFragment").and_then(Json::str).unwrap_or("");
            self.url = Some(format!("{url}{fragment}"));
        }
    }

    fn update_main_loader(&mut self, frame: &Json) {
        if let Some(loader) = frame.get("loaderId").and_then(Json::str)
            && self.main_loader.as_deref() != Some(loader)
            && let Some(previous) = self.main_loader.replace(loader.into())
        {
            // Chromium may never signal completion for a request abandoned on navigation.
            self.pending_requests
                .retain(|_, request_loader| *request_loader != previous);
        }
    }

    /// Start navigating the current page. Use the wait methods to observe postconditions.
    pub fn navigate(&mut self, url: &str) -> Result<(), NavigateError> {
        let result = self
            .send("Page.navigate", Json::object([("url", url.into())]))
            .map_err(|error| match error {
                CommandError::Transport(error) => NavigateError::Transport(error),
                CommandError::Rejected(error) => NavigateError::Rejected(error.encode()),
            })?;
        if let Some(text) = result
            .get("errorText")
            .and_then(Json::str)
            .filter(|text| !text.is_empty())
        {
            return Err(NavigateError::Page(text.into()));
        }
        self.targets.clear();
        Ok(())
    }

    /// Query the URL of the main frame, including its fragment.
    pub fn current_url(&mut self) -> Result<String, BrowserUnavailable> {
        let tree = self
            .send("Page.getFrameTree", Json::object([]))
            .map_err(|_| BrowserUnavailable)?;
        self.set_main_frame(
            tree.get("frameTree")
                .and_then(|tree| tree.get("frame"))
                .ok_or(BrowserUnavailable)?,
        );
        self.url.clone().ok_or(BrowserUnavailable)
    }

    pub fn capture_screenshot_png(&mut self) -> Result<Vec<u8>, BrowserUnavailable> {
        let result = self
            .send(
                "Page.captureScreenshot",
                Json::object([("format", "png".into())]),
            )
            .map_err(|_| BrowserUnavailable)?;
        result
            .get("data")
            .and_then(Json::str)
            .and_then(decode_base64)
            .filter(|bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n"))
            .ok_or(BrowserUnavailable)
    }

    /// Wait for no in-flight requests and a continuous quiet window.
    pub fn wait_for_network_idle(&mut self, quiet_window: Duration, timeout: Duration) -> bool {
        let start = Instant::now();
        let until = deadline(timeout);
        self.apply_buffered_events();
        loop {
            if self.session.is_none() {
                return false;
            }
            let now = Instant::now();
            let last_activity = self.last_network_activity.unwrap_or(start).max(start);
            if quiet_window > until.saturating_duration_since(last_activity) {
                return false;
            }
            let quiet_for = now.duration_since(last_activity);
            let remaining_quiet = quiet_window.saturating_sub(quiet_for);
            if self.pending_requests.is_empty() && remaining_quiet.is_zero() {
                // Check for activity already waiting on the socket before reporting idle.
                let probe = (now + Duration::from_millis(1)).min(until);
                if !self.poll_event(probe) {
                    return self.session.is_some();
                }
            } else {
                if now >= until {
                    return false;
                }
                let poll_until = if self.pending_requests.is_empty() {
                    deadline(remaining_quiet).min(until)
                } else {
                    until
                };
                self.poll_event(poll_until);
            }
        }
    }

    /// Wait for the main frame's URL to differ from the supplied URL.
    pub fn wait_for_url_change(&mut self, previous_url: &str, timeout: Duration) -> Option<String> {
        let until = deadline(timeout);
        self.apply_buffered_events();
        loop {
            if let Some(url) = &self.url
                && url != previous_url
            {
                return Some(url.clone());
            }
            if !self.poll_event(until) {
                return None;
            }
        }
    }
}

impl Drop for CdpBrowser {
    fn drop(&mut self) {
        self.close_owned_browser();
    }
}

impl BrowserDriver for CdpBrowser {
    fn connect_agent_profile(&mut self, browser: Browser) -> Result<(), BrowserUnavailable> {
        self.close_owned_browser();
        let until = deadline(self.config.startup_timeout);
        if let Some(endpoint) = self.config.debug_endpoint.clone() {
            return self.attach(&endpoint, until);
        }
        let (mut process, endpoint) =
            BrowserProcess::launch(&self.config, browser).map_err(|_| BrowserUnavailable)?;
        while process.running() && Instant::now() < until {
            if self.attach(&endpoint, until).is_ok() {
                self.process = Some(process);
                return Ok(());
            }
            thread::sleep(
                Duration::from_millis(25).min(until.saturating_duration_since(Instant::now())),
            );
        }
        Err(BrowserUnavailable)
    }
}

impl UiReader for CdpBrowser {
    fn snapshot(&mut self) -> Snapshot {
        self.version = self
            .version
            .checked_add(1)
            .expect("snapshot versions exhausted");
        self.targets.clear();
        let mut snapshot = Snapshot {
            version: self.version,
            quality: TreeQuality::Unavailable,
            elements: Vec::new(),
        };
        let Ok(result) = self.send("Accessibility.getFullAXTree", Json::object([])) else {
            return snapshot;
        };
        let Some(nodes) = result.get("nodes").and_then(Json::array) else {
            return snapshot;
        };
        snapshot.quality = TreeQuality::Usable;
        for node in nodes {
            let Some(target) = Target::from_ax_node(node) else {
                continue;
            };
            let role = match target.role.as_deref() {
                Some("button" | "toggleButton") => Role::Button,
                Some("RootWebArea") => Role::Document,
                Some(
                    "textbox" | "searchbox" | "spinbutton" | "TextField" | "TextFieldWithComboBox",
                ) => Role::Edit,
                Some("checkbox" | "switch") => Role::Checkbox,
                Some("StaticText" | "InlineTextBox") => continue,
                Some(_) => Role::Other,
                None => {
                    snapshot.quality = TreeQuality::Partial;
                    Role::Other
                }
            };
            let id = snapshot.elements.len() as u64 + 1;
            snapshot.elements.push(Element {
                reference: ElementRef {
                    snapshot: self.version,
                    id,
                },
                role,
                name: target.name.clone().unwrap_or_default(),
            });
            self.targets.insert(id, target);
        }
        snapshot
    }
}

fn ax_value<'a>(node: &'a Json, key: &str) -> Option<&'a str> {
    node.get(key)?.get("value")?.str()
}

impl UiEvents for CdpBrowser {
    fn discard_pending(&mut self) {
        self.evidence.clear();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        let until = deadline(timeout);
        loop {
            if let Some(event) = self.evidence.pop_front() {
                return Some(event);
            }
            if !self.poll_event(until) {
                return None;
            }
        }
    }
}

impl ActionExecutor for CdpBrowser {
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        if self.session.is_none() {
            return Err(ActionError::Unavailable);
        }
        // Focus needs the keyboard focus, which only the foreground path may take.
        if matches!(action.operation, Operation::Focus) && !route.allows_foreground() {
            return Err(ActionError::Unavailable);
        }
        if action.target.snapshot != self.version {
            return Err(ActionError::StaleTarget);
        }
        let approved = self
            .targets
            .get(&action.target.id)
            .cloned()
            .ok_or(ActionError::StaleTarget)?;
        let object = self
            .send(
                "DOM.resolveNode",
                Json::object([(
                    "backendNodeId",
                    Json::Number(approved.backend_id.to_string()),
                )]),
            )
            .map_err(|error| match error {
                CommandError::Rejected(error)
                    if error
                        .get("message")
                        .and_then(Json::str)
                        .is_some_and(|message| {
                            message.contains("No node") || message.contains("Could not find node")
                        }) =>
                {
                    ActionError::StaleTarget
                }
                _ => ActionError::Unavailable,
            })?;
        let object = object
            .get("object")
            .and_then(|object| object.get("objectId"))
            .and_then(Json::str)
            .ok_or(ActionError::Unavailable)?;
        let (kind, body, arguments) = script(&action.operation);
        let double = matches!(action.operation, Operation::DoubleClick);
        let mut result = self.click_approved(object, &approved, action.target.id, body, arguments);
        if double && clicked(&result) {
            result = self.click_approved(object, &approved, action.target.id, body, Vec::new());
            if clicked(&result) {
                result =
                    self.click_approved(object, &approved, action.target.id, DBLCLICK, Vec::new());
            }
        }
        let _ = self.send(
            "Runtime.releaseObject",
            Json::object([("objectId", object.into())]),
        );
        let result = result?;
        if result.get("exceptionDetails").is_some() {
            return Err(ActionError::Unavailable);
        }
        let emit_evidence = match result.get("result").and_then(|result| result.get("value")) {
            Some(Json::Bool(true)) => true,
            Some(Json::Bool(false))
                if matches!(
                    action.operation,
                    Operation::Toggle | Operation::Scroll { .. }
                ) =>
            {
                false
            }
            Some(Json::Null) => return Err(ActionError::StaleTarget),
            _ => return Err(ActionError::Unavailable),
        };
        let expected = UiEvent {
            source: action.target,
            kind,
        };
        if emit_evidence {
            self.evidence.push_back(expected);
        }
        Ok(Receipt { expected })
    }
}

impl CdpBrowser {
    /// Runs `body` on `object` only when its accessibility node still says what was
    /// approved, so a click never lands on a control an earlier click replaced.
    fn click_approved(
        &mut self,
        object: &str,
        approved: &Target,
        id: u64,
        body: &str,
        arguments: Vec<Json>,
    ) -> Result<Json, ActionError> {
        let current = self.send(
            "Accessibility.getPartialAXTree",
            Json::object([
                ("objectId", object.into()),
                ("fetchRelatives", Json::Bool(false)),
            ]),
        );
        let still_approved = current
            .ok()
            .as_ref()
            .and_then(|result| result.get("nodes"))
            .and_then(Json::array)
            .is_some_and(|nodes| match nodes {
                [node] => Target::from_ax_node(node).as_ref() == Some(approved),
                _ => false,
            })
            && self.targets.get(&id) == Some(approved);
        if !still_approved {
            return Err(ActionError::StaleTarget);
        }
        let function = format!(
            "function(value, append = false, separate = false) {{ if (!this.isConnected) return null; {body} }}"
        );
        self.send(
            "Runtime.callFunctionOn",
            Json::object([
                ("objectId", object.into()),
                ("functionDeclaration", Json::String(function)),
                ("arguments", Json::Array(arguments)),
                ("returnByValue", Json::Bool(true)),
                ("userGesture", Json::Bool(false)),
            ]),
        )
        .map_err(|_| ActionError::Unavailable)
    }
}

/// True when a click script reported that it clicked.
fn clicked(result: &Result<Json, ActionError>) -> bool {
    matches!(
        result
            .as_ref()
            .ok()
            .and_then(|result| result.get("result"))
            .and_then(|result| result.get("value")),
        Some(Json::Bool(true))
    )
}

/// One click. A double click runs it twice, the second only if the target is unchanged.
const CLICK: &str = r#"
            if (typeof this.click !== 'function' || this.matches(':disabled') || this.getAttribute('aria-disabled') === 'true') return false;
            this.click();
            return true;
        "#;

/// The event a double click ends with, after its two clicks, on the same target.
const DBLCLICK: &str = r#"
            if (this.matches(':disabled') || this.getAttribute('aria-disabled') === 'true') return false;
            this.dispatchEvent(new this.ownerDocument.defaultView.MouseEvent('dblclick', { bubbles: true }));
            return true;
        "#;

fn script(operation: &Operation) -> (ChangeKind, &'static str, Vec<Json>) {
    let argument = |value| vec![Json::object([("value", value)])];
    match operation {
        Operation::Explorer(_) => (ChangeKind::StructureChanged, "return false;", vec![]),
        Operation::Invoke | Operation::DoubleClick => (ChangeKind::Invoked, CLICK, vec![]),
        Operation::Focus => (
            ChangeKind::FocusChanged,
            r#"
            if (typeof this.focus !== 'function') return false;
            this.focus();
            return this.ownerDocument.activeElement === this;
        "#,
            vec![],
        ),
        Operation::SetValue(value) | Operation::Append(value) | Operation::AppendSpoken(value) => (
            ChangeKind::ValueChanged,
            r#"
            if (this.matches(':disabled') || this.readOnly || (append && this.type === 'password')) return false;
            const win = this.ownerDocument.defaultView;
            // Space dictated prose at word boundaries; structured inputs stay literal.
            const suffix = current => {
                const literalInput = this instanceof win.HTMLInputElement
                    && ['email', 'url', 'tel', 'number', 'password'].includes(this.type);
                return separate && !literalInput && /[\p{L}\p{Nd}.!?,;:]$/u.test(current)
                    ? ' ' + value : value;
            };
            if (this.isContentEditable) {
                if (append) this.append(win.document.createTextNode(suffix(this.textContent)));
                else this.textContent = value;
            } else {
                const proto = this instanceof win.HTMLInputElement ? win.HTMLInputElement.prototype
                    : this instanceof win.HTMLTextAreaElement ? win.HTMLTextAreaElement.prototype
                    : this instanceof win.HTMLSelectElement ? win.HTMLSelectElement.prototype : null;
                if (!proto) return false;
                const accessor = Object.getOwnPropertyDescriptor(proto, 'value');
                const current = append ? accessor.get.call(this) : '';
                const next = current + (append ? suffix(current) : value);
                if (append) {
                    const probe = this.cloneNode(true);
                    accessor.set.call(probe, next);
                    if (accessor.get.call(probe) !== next) return false;
                }
                accessor.set.call(this, next);
            }
            this.dispatchEvent(new win.Event('input', { bubbles: true, composed: true }));
            this.dispatchEvent(new win.Event('change', { bubbles: true }));
            return true;
        "#,
            if !matches!(operation, Operation::SetValue(_)) {
                let mut args = vec![
                    Json::object([("value", Json::String(value.clone()))]),
                    Json::object([("value", Json::Bool(true))]),
                ];
                if matches!(operation, Operation::AppendSpoken(_))
                    && crate::actions::spoken_append_needs_separator(value)
                {
                    args.push(Json::object([("value", Json::Bool(true))]));
                }
                args
            } else {
                argument(Json::String(value.clone()))
            },
        ),
        Operation::Toggle => (
            ChangeKind::StateChanged,
            r#"
            if (!this.matches('input[type=checkbox], [role=checkbox], [role=switch], [aria-pressed]')
                || typeof this.click !== 'function' || this.matches(':disabled, [aria-disabled=true]')) return;
            const state = this.matches('input[type=checkbox]')
                ? () => this.checked
                : () => this.getAttribute('aria-checked') ?? this.getAttribute('aria-pressed');
            const before = state();
            this.click();
            return state() !== before;
        "#,
            vec![],
        ),
        Operation::Select => (
            ChangeKind::SelectionChanged,
            r#"
            if (this.matches(':disabled, [aria-disabled=true]')) return false;
            if (this.localName === 'option') {
                const select = this.closest('select');
                if (!select || select.disabled) return false;
                this.selected = true;
                const win = this.ownerDocument.defaultView;
                select.dispatchEvent(new win.Event('input', { bubbles: true, composed: true }));
                select.dispatchEvent(new win.Event('change', { bubbles: true }));
            } else {
                if (typeof this.click !== 'function' || !this.matches('input[type=radio], [role=option], [role=radio], [role=tab]')) return false;
                this.click();
            }
            return true;
        "#,
            vec![],
        ),
        Operation::Scroll { lines } => (
            ChangeKind::Scrolled,
            r#"
            const doc = this.ownerDocument || this;
            const win = doc.defaultView || window;
            const target = this.nodeType === 9 || this === doc.body ? doc.scrollingElement : this;
            if (typeof target?.scrollBy !== 'function') return false;
            const position = () => target === doc.scrollingElement ? win.scrollY : target.scrollTop;
            const before = position();
            const size = parseFloat(win.getComputedStyle(target).lineHeight);
            target.scrollBy({ top: value * (Number.isFinite(size) ? size : 16), behavior: 'instant' });
            return position() !== before;
        "#,
            argument(Json::Number(lines.to_string())),
        ),
    }
}
