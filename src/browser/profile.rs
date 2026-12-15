use super::ws::invalid;
use crate::browser::contract::Browser;
use std::{
    env,
    ffi::OsString,
    fs, io,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

/// Settings for a browser launched in a separate, automation-only profile.
#[derive(Clone, Debug)]
pub struct CdpConfig {
    /// Defaults to a dedicated Zipline directory per browser.
    pub profile_dir: Option<PathBuf>,
    pub headless: bool,
    /// Overrides discovery for the requested browser.
    pub binary_path: Option<PathBuf>,
    /// Attach to an existing agent browser at a loopback HTTP URL instead of launching.
    pub debug_endpoint: Option<String>,
    pub startup_timeout: Duration,
}

impl Default for CdpConfig {
    fn default() -> Self {
        Self {
            profile_dir: None,
            headless: false,
            binary_path: None,
            debug_endpoint: None,
            startup_timeout: Duration::from_secs(10),
        }
    }
}

pub(super) struct BrowserProcess(Child);

impl BrowserProcess {
    pub fn launch(config: &CdpConfig, browser: Browser) -> io::Result<(Self, String)> {
        let binary = config
            .binary_path
            .clone()
            .or_else(|| discover(browser))
            .ok_or(io::ErrorKind::NotFound)?;
        let directory = config
            .profile_dir
            .clone()
            .or_else(|| profile_dir(browser))
            .ok_or_else(invalid)?;
        fs::create_dir_all(&directory)?;
        let directory = std::path::absolute(directory)?;
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = socket.local_addr()?.port();
        let mut profile_arg = OsString::from("--user-data-dir=");
        profile_arg.push(directory);
        let mut command = Command::new(binary);
        command
            .arg(format!("--remote-debugging-port={port}"))
            .arg("--remote-debugging-address=127.0.0.1")
            .arg(profile_arg)
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if config.headless {
            command.arg("--headless");
        }
        command.arg("about:blank");
        drop(socket);
        let child = command.spawn()?;
        Ok((Self(child), format!("http://127.0.0.1:{port}")))
    }

    pub fn running(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        if self.running() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn profile_dir(browser: Browser) -> Option<PathBuf> {
    let base = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
    }?;
    Some(base.join("zipline").join(match browser {
        Browser::Edge => "edge-agent",
        Browser::Chrome => "chrome-agent",
    }))
}

fn discover(browser: Browser) -> Option<PathBuf> {
    if cfg!(windows) {
        let (application, binary) = match browser {
            Browser::Chrome => ("Google/Chrome/Application", "chrome.exe"),
            Browser::Edge => ("Microsoft/Edge/Application", "msedge.exe"),
        };
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .map(|root| PathBuf::from(root).join(application).join(binary))
            .find(|path| path.is_file())
            .or_else(|| on_path(&[binary]))
    } else if cfg!(target_os = "macos") {
        let path = match browser {
            Browser::Chrome => "Google Chrome.app/Contents/MacOS/Google Chrome",
            Browser::Edge => "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        };
        let system = Path::new("/Applications").join(path);
        [
            Some(system),
            env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications").join(path)),
        ]
        .into_iter()
        .flatten()
        .find(|path| path.is_file())
    } else {
        on_path(match browser {
            Browser::Chrome => &[
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
            ],
            Browser::Edge => &["microsoft-edge", "microsoft-edge-stable"],
        })
    }
}

fn on_path(binaries: &[&str]) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    binaries.iter().find_map(|binary| {
        env::split_paths(&path)
            .map(|dir| dir.join(binary))
            .find(|file| file.is_file())
    })
}
