use super::{cli::TargetSpec, session::sanitize_for_terminal};
use crate::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Receipt, Route},
    },
    browser::{
        CdpBrowser, CdpConfig,
        contract::{Browser, BrowserDriver},
    },
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiEvents, UiReader},
    },
};
use std::time::Duration;

const NAV_TIMEOUT: Duration = Duration::from_secs(10);
const NETWORK_QUIET: Duration = Duration::from_millis(100);

/// Unified runtime driver for desktop UIA, browser CDP, and offline fixture targets.
///
/// Split adapters (such as the fixture or native Windows `(NativeUi, NativeUiEvents, NativeExecutor)`)
/// integrate via [`SplitDriver`]. Single-struct drivers (such as [`CdpBrowser`]) implement this
/// trait directly without interior-mutability overhead.
pub trait UiDriver {
    fn label(&self) -> &str;
    fn is_simulated(&self) -> bool {
        false
    }
    fn snapshot(&mut self) -> Snapshot;
    fn discard_pending(&mut self);
    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent>;
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError>;

    fn navigate(&mut self, _url: &str) -> Result<String, String> {
        Err("navigation is only supported on browser targets".into())
    }

    fn current_url(&mut self) -> Option<String> {
        None
    }

    fn screenshot_png(&mut self) -> Result<Vec<u8>, String> {
        Err("screenshots are only supported on browser targets".into())
    }
}

/// Adapts a [`UiDriver`] to [`UiEvents`] during post-action verification.
pub struct DriverEvents<'a>(pub &'a mut dyn UiDriver);

impl UiEvents for DriverEvents<'_> {
    fn discard_pending(&mut self) {
        self.0.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.0.next_event(timeout)
    }
}

/// Composes separate `UiReader`, `UiEvents`, and `ActionExecutor` adapters into one [`UiDriver`].
///
/// Wraps separate `UiReader`, `UiEvents`, and `ActionExecutor` adapters (such as the fixture
/// or native Windows `NativeUi`, `NativeUiEvents`, `NativeExecutor`).
pub struct SplitDriver<R, E, A> {
    label: String,
    simulated: bool,
    reader: R,
    events: E,
    actions: A,
}

impl<R, E, A> SplitDriver<R, E, A>
where
    R: UiReader,
    E: UiEvents,
    A: ActionExecutor,
{
    pub fn new(label: impl Into<String>, reader: R, events: E, actions: A) -> Self {
        Self {
            label: label.into(),
            simulated: false,
            reader,
            events,
            actions,
        }
    }

    pub fn simulated(mut self) -> Self {
        self.simulated = true;
        self
    }
}

impl<R, E, A> UiDriver for SplitDriver<R, E, A>
where
    R: UiReader,
    E: UiEvents,
    A: ActionExecutor,
{
    fn label(&self) -> &str {
        &self.label
    }

    fn is_simulated(&self) -> bool {
        self.simulated
    }

    fn snapshot(&mut self) -> Snapshot {
        self.reader.snapshot()
    }

    fn discard_pending(&mut self) {
        self.events.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.events.next_event(timeout)
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.actions.execute(action, route)
    }
}

/// Builds the default deterministic in-memory fixture driver (single `Save` button).
pub fn default_fixture_driver() -> Box<dyn UiDriver> {
    let target = ElementRef { snapshot: 1, id: 1 };
    let snapshot = Snapshot {
        version: target.snapshot,
        quality: TreeQuality::Usable,
        elements: vec![Element {
            reference: target,
            role: Role::Button,
            name: "Save".into(),
        }],
    };
    fixture_driver_from_snapshot(snapshot)
}

pub fn fixture_driver_from_snapshot(snapshot: Snapshot) -> Box<dyn UiDriver> {
    let events = FixtureUi::new(snapshot.clone(), []);
    let actions = FixtureExecutor::new(snapshot.clone(), events.event_sink());
    let reader = FixtureUi::new(snapshot, []);
    Box::new(SplitDriver::new("fixture", reader, events, actions).simulated())
}

pub struct BrowserTarget {
    label: String,
    browser: CdpBrowser,
}

impl BrowserTarget {
    pub fn launch(
        browser_kind: Browser,
        config: CdpConfig,
        initial_url: Option<&str>,
    ) -> Result<Self, String> {
        let name = match browser_kind {
            Browser::Chrome => "chrome",
            Browser::Edge => "edge",
        };
        let mut browser = CdpBrowser::new(config);
        browser
            .connect_agent_profile(browser_kind)
            .map_err(|_| format!("could not launch or attach to {name} agent profile"))?;
        let mut target = Self {
            label: name.to_string(),
            browser,
        };
        if let Some(url) = initial_url {
            target.navigate(url)?;
        }
        Ok(target)
    }

    pub fn connect_endpoint(endpoint: &str, initial_url: Option<&str>) -> Result<Self, String> {
        let browser = CdpBrowser::connect_http_endpoint(endpoint)
            .map_err(|_| format!("could not connect to CDP endpoint {endpoint}"))?;
        let mut target = Self {
            label: format!("cdp({endpoint})"),
            browser,
        };
        if let Some(url) = initial_url {
            target.navigate(url)?;
        }
        Ok(target)
    }
}

impl UiDriver for BrowserTarget {
    fn label(&self) -> &str {
        &self.label
    }

    fn snapshot(&mut self) -> Snapshot {
        self.browser.snapshot()
    }

    fn discard_pending(&mut self) {
        self.browser.discard_pending();
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.browser.next_event(timeout)
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.browser.execute(action, route)
    }

    fn navigate(&mut self, url: &str) -> Result<String, String> {
        let previous = self.browser.current_url().unwrap_or_default();
        self.browser.navigate(url).map_err(|error| {
            format!(
                "failed to navigate to {}: {}",
                sanitize_for_terminal(url),
                sanitize_for_terminal(&error.to_string())
            )
        })?;
        let same_url = previous.trim_end_matches('/') == url.trim_end_matches('/');
        let landed = if same_url {
            self.browser
                .current_url()
                .ok()
                .unwrap_or_else(|| url.to_string())
        } else {
            self.browser
                .wait_for_url_change(&previous, NAV_TIMEOUT)
                .or_else(|| self.browser.current_url().ok())
                .unwrap_or_else(|| url.to_string())
        };
        let _ = self
            .browser
            .wait_for_network_idle(NETWORK_QUIET, NAV_TIMEOUT);
        Ok(landed)
    }

    fn current_url(&mut self) -> Option<String> {
        self.browser.current_url().ok()
    }

    fn screenshot_png(&mut self) -> Result<Vec<u8>, String> {
        self.browser
            .capture_screenshot_png()
            .map_err(|_| "failed to capture browser screenshot".into())
    }
}

/// Connects to the native Windows UI Automation driver (`NativeUi::foreground` or
/// `NativeUi::for_process`) and wraps `(NativeUi, NativeUiEvents, NativeExecutor)` in
/// [`SplitDriver`].
#[cfg(windows)]
pub fn connect_desktop(pid: Option<u32>) -> Result<Box<dyn UiDriver>, String> {
    connect_desktop_with_title(pid, None)
}

#[cfg(windows)]
pub(super) fn connect_desktop_with_title(
    pid: Option<u32>,
    expected_title: Option<&str>,
) -> Result<Box<dyn UiDriver>, String> {
    let (label, adapters) = match pid {
        Some(pid) => (
            format!("desktop(pid:{pid})"),
            crate::uia::NativeUi::for_process(pid)
                .map_err(|error| format!("could not attach Windows UIA to PID {pid}: {error}"))?,
        ),
        None => (
            "desktop".to_string(),
            crate::uia::NativeUi::foreground().map_err(|error| {
                format!("could not attach Windows UIA to foreground window: {error}")
            })?,
        ),
    };
    let (reader, events, mut executor) = adapters;
    if let Some(title) = expected_title {
        executor.expect_window_title(title);
    }
    Ok(Box::new(SplitDriver::new(label, reader, events, executor)))
}

#[cfg(not(windows))]
pub fn connect_desktop(pid: Option<u32>) -> Result<Box<dyn UiDriver>, String> {
    let target = match pid {
        Some(pid) => format!("PID {pid}"),
        None => "foreground window".into(),
    };
    Err(format!(
        "native Windows UIA driver for {target} requires Windows; use `--target chrome`, `--target edge`, `--cdp <URL>`, or `--target fixture`"
    ))
}

#[cfg(not(windows))]
pub(super) fn connect_desktop_with_title(
    pid: Option<u32>,
    _expected_title: Option<&str>,
) -> Result<Box<dyn UiDriver>, String> {
    connect_desktop(pid)
}

pub fn connect_target(spec: &TargetSpec) -> Result<Box<dyn UiDriver>, String> {
    match spec {
        TargetSpec::Fixture => Ok(default_fixture_driver()),
        TargetSpec::Chrome {
            url,
            headless,
            profile_dir,
        } => {
            let config = CdpConfig {
                profile_dir: profile_dir.clone(),
                headless: *headless,
                ..CdpConfig::default()
            };
            Ok(Box::new(BrowserTarget::launch(
                Browser::Chrome,
                config,
                url.as_deref(),
            )?))
        }
        TargetSpec::Edge {
            url,
            headless,
            profile_dir,
        } => {
            let config = CdpConfig {
                profile_dir: profile_dir.clone(),
                headless: *headless,
                ..CdpConfig::default()
            };
            Ok(Box::new(BrowserTarget::launch(
                Browser::Edge,
                config,
                url.as_deref(),
            )?))
        }
        TargetSpec::Cdp { endpoint, url } => Ok(Box::new(BrowserTarget::connect_endpoint(
            endpoint,
            url.as_deref(),
        )?)),
        TargetSpec::Desktop { pid } => connect_desktop(*pid),
    }
}
