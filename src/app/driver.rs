use super::{cli::TargetSpec, session::sanitize_for_terminal};
use crate::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, ExplorerCommand, Receipt, Route},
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

#[cfg(windows)]
mod explorer;
#[cfg(windows)]
pub mod window;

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
    /// See [`UiReader::value`].
    fn value(&mut self, _element: ElementRef) -> Option<String> {
        None
    }
    /// See [`UiReader::is_save_file_name`].
    fn is_save_file_name(&mut self, _element: ElementRef) -> bool {
        false
    }
    /// See [`UiReader::focus_is_password`].
    fn focus_is_password(&mut self) -> Option<bool> {
        None
    }
    fn discard_pending(&mut self);
    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent>;
    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError>;

    /// Called just before `action` runs, so the driver can tell afterwards whether the
    /// action opened a dialog.
    fn before_action(&mut self, _action: &Action) {}

    /// When the last action opened a dialog, drive that dialog from now on and return
    /// its title.
    fn follow_dialog(&mut self) -> Option<String> {
        None
    }

    fn explorer_folder(&mut self) -> Option<std::path::PathBuf> {
        None
    }

    fn execute_explorer(&mut self, _change: &ExplorerChange) -> Result<bool, ActionError> {
        Err(ActionError::Unavailable)
    }

    fn navigate(&mut self, _url: &str) -> Result<String, String> {
        Err("navigation is only supported on browser targets".into())
    }

    fn current_url(&mut self) -> Option<String> {
        None
    }

    fn screenshot_png(&mut self) -> Result<Vec<u8>, String> {
        Err("screenshots are only supported on browser targets".into())
    }

    /// Clicks, drags and menus on this target, when it supports them.
    fn gestures(&mut self) -> Option<&mut dyn crate::actions::gesture::GestureExecutor> {
        None
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub struct ExplorerChange {
    pub(crate) directory: std::path::PathBuf,
    pub(crate) command: ExplorerCommand,
    pub(crate) source: Option<std::path::PathBuf>,
    pub(crate) destination: std::path::PathBuf,
    pub(crate) collision: bool,
    pub(crate) case_only_rename: bool,
    #[cfg(windows)]
    destination_identity: Option<explorer::FileIdentity>,
}

#[cfg(windows)]
impl ExplorerChange {
    pub(crate) fn prepare(
        directory: std::path::PathBuf,
        command: ExplorerCommand,
    ) -> Result<Self, ActionError> {
        use std::{fs, io::ErrorKind, os::windows::fs::MetadataExt};

        let read = |path: &std::path::Path| match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_attributes() & 0x400 == 0 => Ok(Some(metadata)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            _ => Err(ActionError::Unavailable),
        };
        let item_path = |name: &str| -> Result<_, ActionError> {
            let direct = directory.join(name);
            if read(&direct)?.is_some() {
                return Ok(directory.join(explorer::stored_name(&direct)?));
            }
            let mut found = None;
            for entry in fs::read_dir(&directory).map_err(|_| ActionError::Unavailable)? {
                let path = entry.map_err(|_| ActionError::Unavailable)?.path();
                if path
                    .file_stem()
                    .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case(name))
                    && read(&path)?.is_some_and(|metadata| metadata.is_file())
                    && found.replace(path).is_some()
                {
                    return Err(ActionError::Unavailable);
                }
            }
            found.ok_or(ActionError::Unavailable)
        };
        if !read(&directory)?.is_some_and(|metadata| metadata.is_dir()) {
            return Err(ActionError::Unavailable);
        }
        let (source, destination) = match &command {
            ExplorerCommand::CreateFolder(name) => (None, directory.join(name)),
            ExplorerCommand::Rename { item, name } => {
                let source = item_path(item)?;
                let mut destination = directory.join(name);
                if source.is_file()
                    && destination.extension().is_none()
                    && let Some(extension) = source.extension()
                {
                    destination.set_extension(extension);
                }
                (Some(source), destination)
            }
            ExplorerCommand::Move { item, folder } => {
                let source = item_path(item)?;
                let folder = directory.join(folder);
                if !read(&folder)?.is_some_and(|metadata| metadata.is_dir()) || source == folder {
                    return Err(ActionError::Unavailable);
                }
                let destination = folder.join(source.file_name().ok_or(ActionError::Unavailable)?);
                (Some(source), destination)
            }
        };
        let existing = read(&destination)?;
        let case_only_rename = if let (ExplorerCommand::Rename { .. }, Some(source), Some(_)) =
            (&command, &source, &existing)
        {
            source != &destination
                && source.file_name() == Some(explorer::stored_name(&destination)?.as_os_str())
                && explorer::file_identity(source)? == explorer::file_identity(&destination)?
        } else {
            false
        };
        let collision = existing.is_some() && !case_only_rename;
        if source.as_ref() == Some(&destination)
            || (source.is_none() && collision)
            || (collision
                && source.as_ref().is_some_and(|source| {
                    !source.is_file()
                        || existing
                            .as_ref()
                            .is_some_and(|metadata| !metadata.is_file())
                }))
        {
            return Err(ActionError::Unavailable);
        }
        Ok(Self {
            destination_identity: if collision {
                Some(explorer::file_identity(&destination)?)
            } else {
                None
            },
            directory,
            command,
            source,
            destination,
            collision,
            case_only_rename,
        })
    }
}

#[cfg(all(windows, test))]
mod explorer_change_tests {
    use super::*;
    use std::fs;

    #[test]
    fn unicode_case_only_renames_work_for_files_and_folders() {
        let root = std::env::temp_dir().join(format!("howlpc-unicode-case-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Équipe.txt"), "source").unwrap();
        fs::create_dir(root.join("Équipe")).unwrap();
        let plans = [("Équipe.txt", "équipe.txt"), ("Équipe", "équipe")].map(|(item, name)| {
            ExplorerChange::prepare(
                root.clone(),
                ExplorerCommand::Rename {
                    item: item.into(),
                    name: name.into(),
                },
            )
        });
        fs::remove_dir_all(root).unwrap();
        for plan in plans {
            let plan = plan.unwrap();
            assert!(plan.case_only_rename);
            assert!(!plan.collision);
        }
    }

    #[test]
    fn case_only_rename_is_not_an_overwrite_or_a_no_op() {
        let root = std::env::temp_dir().join(format!("howlpc-rename-case-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("report.txt"), "source").unwrap();
        let command = |name: &str| ExplorerCommand::Rename {
            item: "report.txt".into(),
            name: name.into(),
        };
        let plan = ExplorerChange::prepare(root.clone(), command("Report.txt")).unwrap();
        let no_op = ExplorerChange::prepare(root.clone(), command("report.txt"));
        fs::remove_dir_all(root).unwrap();
        assert!(plan.case_only_rename);
        assert!(!plan.collision);
        assert_eq!(no_op, Err(ActionError::Unavailable));
    }

    #[test]
    fn move_keeps_the_actual_filename_when_the_command_uses_different_case() {
        let root = std::env::temp_dir().join(format!("howlpc-move-case-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("Archive")).unwrap();
        fs::write(root.join("Report.TXT"), "source").unwrap();
        let plan = ExplorerChange::prepare(
            root.clone(),
            ExplorerCommand::Move {
                item: "report.txt".into(),
                folder: "Archive".into(),
            },
        )
        .unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(plan.destination, root.join("Archive").join("Report.TXT"));
    }

    #[test]
    fn overwrite_plan_changes_if_the_destination_is_replaced() {
        let root = std::env::temp_dir().join(format!("howlpc-overwrite-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("source.txt"), "source").unwrap();
        fs::write(root.join("target.txt"), "before").unwrap();
        fs::write(root.join("replacement.txt"), "after!").unwrap();
        let command = ExplorerCommand::Rename {
            item: "source.txt".into(),
            name: "target.txt".into(),
        };
        let approved = ExplorerChange::prepare(root.clone(), command.clone()).unwrap();
        fs::rename(root.join("target.txt"), root.join("original.txt")).unwrap();
        fs::rename(root.join("replacement.txt"), root.join("target.txt")).unwrap();
        let current = ExplorerChange::prepare(root.clone(), command).unwrap();
        fs::remove_dir_all(root).unwrap();
        assert!(approved.collision && current.collision);
        assert_ne!(approved, current);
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

    fn value(&mut self, element: ElementRef) -> Option<String> {
        self.reader.value(element)
    }

    fn is_save_file_name(&mut self, element: ElementRef) -> bool {
        self.reader.is_save_file_name(element)
    }

    fn focus_is_password(&mut self) -> Option<bool> {
        self.reader.focus_is_password()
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
    let (reader, events, executor) = adapters;
    let window = reader.window();
    Ok(Box::new(explorer::Desktop {
        inner: SplitDriver::new(label, reader, events, executor),
        window,
        dialogs_before: None,
    }))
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
