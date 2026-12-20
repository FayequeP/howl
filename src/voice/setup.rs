use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

use ring::digest::{Context, SHA256};
use ureq::Agent;

pub const VOSK_RUNTIME_URL: &str =
    "https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-win64-0.3.45.zip";
pub const VOSK_RUNTIME_SHA256: &str =
    "f1dcc9cca460630f81ea8f71794f69c80bed6556d2a4e6237b5785e1d2dff34b";
pub const VOSK_RUNTIME_DIR: &str = "vosk-win64-0.3.45";
pub const VOSK_RUNTIME_BYTES: u64 = 14_882_445;

pub const VOSK_MODEL_URL: &str =
    "https://alphacephei.com/vosk/models/vosk-model-small-en-us-0.15.zip";
pub const VOSK_MODEL_SHA256: &str =
    "30f26242c4eb449f948e42cb302dd7a686cb29a3423a8367f99ff41780942498";
pub const VOSK_MODEL_DIR: &str = "vosk-model-small-en-us-0.15";
pub const VOSK_MODEL_BYTES: u64 = 41_205_931;

pub const TOTAL_DOWNLOAD_BYTES: u64 = VOSK_RUNTIME_BYTES + VOSK_MODEL_BYTES;

const REQUIRED_RUNTIME_DLLS: [&str; 4] = [
    "libvosk.dll",
    "libstdc++-6.dll",
    "libwinpthread-1.dll",
    "libgcc_s_seh-1.dll",
];

const REQUIRED_MODEL_FILES: [&str; 2] = ["am/final.mdl", "conf/model.conf"];

const CHUNK_SIZE: usize = 64 * 1024;
const MAX_DOWNLOAD_OVERHEAD: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoicePaths {
    pub dll: PathBuf,
    pub model: PathBuf,
}

/// How loading one source of voice files failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadFailure {
    /// The microphone or its permission: other files cannot fix that.
    Microphone(String),
    /// The voice files themselves, so the next source may still work.
    Files(String),
}

/// The voice file pairs to try, best first: the detected install, then the flat
/// profile folder or the environment's overrides.
pub fn voice_sources(
    detected: Option<VoicePaths>,
    environment: Option<(PathBuf, PathBuf)>,
) -> Vec<(PathBuf, PathBuf)> {
    detected
        .map(|paths| (paths.dll, paths.model))
        .into_iter()
        .chain(environment)
        .collect()
}

/// Loads the first source that works, trying the next one only when a source's files
/// fail for a reason other than the microphone. The error is the microphone's message,
/// or the last file failure, or `missing` when there is no source at all.
pub fn load_first_working<T>(
    sources: impl IntoIterator<Item = (PathBuf, PathBuf)>,
    missing: impl FnOnce() -> String,
    mut load: impl FnMut(&Path, &Path) -> Result<T, LoadFailure>,
) -> Result<T, String> {
    let mut last = None;
    for (dll, model) in sources {
        match load(&dll, &model) {
            Ok(voice) => return Ok(voice),
            Err(LoadFailure::Microphone(detail)) => return Err(detail),
            Err(LoadFailure::Files(detail)) => last = Some(detail),
        }
    }
    Err(last.unwrap_or_else(missing))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceInstallStatus {
    Ready(VoicePaths),
    NotInstalled,
    Incomplete(String),
    NonAsciiPath(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadProgress {
    pub stage: &'static str,
    pub percent: u8,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetupError {
    NoInternet(String),
    DownloadFailed { item: &'static str, detail: String },
    ChecksumMismatch { item: &'static str },
    DiskOrPermission(String),
    ExtractionFailed { item: &'static str, detail: String },
    NonAsciiPath(PathBuf),
    ModelLoadFailed(String),
}

impl SetupError {
    pub fn title(&self) -> &'static str {
        match self {
            Self::NoInternet(_) => "No internet connection",
            Self::DownloadFailed { .. } => "Download did not finish",
            Self::ChecksumMismatch { .. } => "Download failed verification",
            Self::DiskOrPermission(_) => "Could not save voice files",
            Self::ExtractionFailed { .. } => "Could not unpack voice files",
            Self::NonAsciiPath(_) => "Folder path has unsupported characters",
            Self::ModelLoadFailed(_) => "Voice engine could not start",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NoInternet(_) => {
                "Howl could not reach the download server to get the free offline voice files."
                    .into()
            }
            Self::DownloadFailed { item, detail } => {
                format!("Could not download {item}: {detail}.")
            }
            Self::ChecksumMismatch { item } => format!(
                "The downloaded {item} did not match its expected security checksum, so Howl deleted it."
            ),
            Self::DiskOrPermission(detail) => {
                format!("Howl could not write the voice files to your PC: {detail}.")
            }
            Self::ExtractionFailed { item, detail } => {
                format!("Howl downloaded {item}, but could not unpack it: {detail}.")
            }
            Self::NonAsciiPath(path) => format!(
                "The offline voice engine cannot open folders with non-ASCII characters ({}).",
                path.display()
            ),
            Self::ModelLoadFailed(detail) => {
                format!("The offline voice files are on disk, but could not be loaded: {detail}.")
            }
        }
    }

    pub fn recovery_hint(&self) -> &'static str {
        match self {
            Self::NoInternet(_) => {
                "Check your Wi-Fi or Ethernet connection and click Download again, or skip for now to use typing."
            }
            Self::DownloadFailed { .. } => {
                "Click Download again in a moment, or skip for now and set up voice later from the tray menu."
            }
            Self::ChecksumMismatch { .. } => {
                "Try downloading again on a trusted network. Howl never runs unverified voice files."
            }
            Self::DiskOrPermission(_) => {
                "Make sure you have at least 150 MB of free disk space and permission to write to your AppData folder."
            }
            Self::ExtractionFailed { .. } => {
                "Free up at least 150 MB of disk space and click Download again."
            }
            Self::NonAsciiPath(_) => {
                "Move the voice folder to a plain ASCII path such as C:\\HowlPCVoice, or skip for now to use typing."
            }
            Self::ModelLoadFailed(_) => {
                "Click Download again to reinstall the voice files, or skip for now to use typing."
            }
        }
    }
}

pub fn default_voice_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("HowlPC").join("voice"))
}

pub fn is_ascii_path(path: &Path) -> bool {
    path.to_str().is_some_and(|text| text.is_ascii())
}

pub fn detect_voice_install(root: &Path) -> VoiceInstallStatus {
    detect_voice_install_with_overrides(Some(root), None, None)
}

pub fn detect_configured_voice_install(root: Option<&Path>) -> VoiceInstallStatus {
    let dll = std::env::var_os("VOSK_DLL").map(PathBuf::from);
    let model = std::env::var_os("VOSK_MODEL").map(PathBuf::from);
    detect_voice_install_with_overrides(root, dll.as_deref(), model.as_deref())
}

pub fn detect_voice_install_with_overrides(
    root: Option<&Path>,
    dll_override: Option<&Path>,
    model_override: Option<&Path>,
) -> VoiceInstallStatus {
    let default_model = root.map(|r| r.join(VOSK_MODEL_DIR));
    let (model_dir, model_ok, model_exists, model_root_for_ascii) = match model_override {
        Some(path) if has_model_files(path) => (path.to_path_buf(), true, true, path.to_path_buf()),
        Some(path) => match &default_model {
            Some(default) if has_model_files(default) => (
                default.clone(),
                true,
                true,
                root.map(Path::to_path_buf)
                    .unwrap_or_else(|| default.clone()),
            ),
            _ => (path.to_path_buf(), false, path.exists(), path.to_path_buf()),
        },
        None => match default_model {
            Some(default) => (
                default.clone(),
                has_model_files(&default),
                default.exists(),
                root.map(Path::to_path_buf).unwrap_or(default),
            ),
            None => return VoiceInstallStatus::NotInstalled,
        },
    };
    if !is_ascii_path(&model_dir) {
        return VoiceInstallStatus::NonAsciiPath(model_root_for_ascii);
    }

    let detect_default_runtime = |r: &Path| {
        let nested = r.join(VOSK_RUNTIME_DIR);
        if has_runtime_files(&nested) {
            (nested.join("libvosk.dll"), true, true)
        } else if has_runtime_files(r) {
            (r.join("libvosk.dll"), true, true)
        } else {
            (
                nested.join("libvosk.dll"),
                false,
                nested.exists() || r.join("libvosk.dll").exists(),
            )
        }
    };

    let (dll_path, runtime_ok, runtime_exists) = match dll_override {
        Some(path) if path.is_file() => (path.to_path_buf(), true, true),
        Some(path) => match root.map(detect_default_runtime) {
            Some(found @ (_, true, _)) => found,
            _ => (path.to_path_buf(), false, path.exists()),
        },
        None => match root {
            Some(r) => detect_default_runtime(r),
            None => return VoiceInstallStatus::NotInstalled,
        },
    };

    match (runtime_ok, model_ok) {
        (true, true) => VoiceInstallStatus::Ready(VoicePaths {
            dll: dll_path,
            model: model_dir,
        }),
        (false, false) => {
            if runtime_exists || model_exists {
                VoiceInstallStatus::Incomplete(
                    "Voice files are partially installed. Click Download to repair them.".into(),
                )
            } else {
                VoiceInstallStatus::NotInstalled
            }
        }
        (true, false) => VoiceInstallStatus::Incomplete(
            "Voice engine is installed, but the English speech model is missing.".into(),
        ),
        (false, true) => VoiceInstallStatus::Incomplete(
            "English speech model is installed, but the voice engine DLLs are missing.".into(),
        ),
    }
}

pub fn has_runtime_files(dir: &Path) -> bool {
    REQUIRED_RUNTIME_DLLS
        .iter()
        .all(|name| dir.join(name).is_file())
}

pub fn has_model_files(dir: &Path) -> bool {
    REQUIRED_MODEL_FILES
        .iter()
        .all(|rel| dir.join(rel).is_file())
}

pub fn install_default_voice(
    root: &Path,
    on_progress: impl FnMut(DownloadProgress),
) -> Result<VoicePaths, SetupError> {
    install_voice(root, false, on_progress)
}

pub fn reinstall_default_voice(
    root: &Path,
    on_progress: impl FnMut(DownloadProgress),
) -> Result<VoicePaths, SetupError> {
    install_voice(root, true, on_progress)
}

fn install_voice(
    root: &Path,
    force: bool,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<VoicePaths, SetupError> {
    if !is_ascii_path(root) {
        return Err(SetupError::NonAsciiPath(root.to_path_buf()));
    }
    fs::create_dir_all(root).map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;

    let runtime_dir = root.join(VOSK_RUNTIME_DIR);
    let model_dir = root.join(VOSK_MODEL_DIR);
    let need_runtime = force || !has_runtime_files(&runtime_dir);
    let need_model = force || !has_model_files(&model_dir);

    if !need_runtime && !need_model {
        on_progress(DownloadProgress {
            stage: "Ready",
            percent: 100,
            detail: "Offline voice engine and English model are already installed.".into(),
        });
        return Ok(VoicePaths {
            dll: runtime_dir.join("libvosk.dll"),
            model: model_dir,
        });
    }

    let agent = download_agent();

    if need_runtime {
        let zip_path = root.join("vosk-win64.download.zip");
        on_progress(DownloadProgress {
            stage: "Downloading voice engine",
            percent: 2,
            detail: "Downloading free offline voice engine (14 MB)...".into(),
        });
        download_and_verify(
            &agent,
            VOSK_RUNTIME_URL,
            &zip_path,
            VOSK_RUNTIME_SHA256,
            VOSK_RUNTIME_BYTES + MAX_DOWNLOAD_OVERHEAD,
            "voice engine",
            |done, total| {
                let denom = total.max(VOSK_RUNTIME_BYTES).max(1);
                let frac = (done.min(denom) as f64) / (denom as f64);
                let pct = (2.0 + frac * 23.0).round() as u8;
                on_progress(DownloadProgress {
                    stage: "Downloading voice engine",
                    percent: pct.min(25),
                    detail: format!(
                        "Downloading voice engine ({:.1} / {:.1} MB)...",
                        bytes_to_mb(done),
                        bytes_to_mb(denom)
                    ),
                });
            },
        )?;

        on_progress(DownloadProgress {
            stage: "Unpacking voice engine",
            percent: 27,
            detail: "Verifying and unpacking voice engine...".into(),
        });
        extract_and_place(
            &zip_path,
            root,
            &runtime_dir,
            "voice engine",
            has_runtime_files,
        )?;
        let _ = fs::remove_file(&zip_path);
    }

    if need_model {
        let zip_path = root.join("vosk-model.download.zip");
        on_progress(DownloadProgress {
            stage: "Downloading English speech model",
            percent: 30,
            detail: "Downloading free English speech model (39 MB)...".into(),
        });
        download_and_verify(
            &agent,
            VOSK_MODEL_URL,
            &zip_path,
            VOSK_MODEL_SHA256,
            VOSK_MODEL_BYTES + MAX_DOWNLOAD_OVERHEAD,
            "English speech model",
            |done, total| {
                let denom = total.max(VOSK_MODEL_BYTES).max(1);
                let frac = (done.min(denom) as f64) / (denom as f64);
                let pct = (30.0 + frac * 62.0).round() as u8;
                on_progress(DownloadProgress {
                    stage: "Downloading English speech model",
                    percent: pct.min(92),
                    detail: format!(
                        "Downloading English speech model ({:.1} / {:.1} MB)...",
                        bytes_to_mb(done),
                        bytes_to_mb(denom)
                    ),
                });
            },
        )?;

        on_progress(DownloadProgress {
            stage: "Unpacking speech model",
            percent: 95,
            detail: "Verifying and unpacking English speech model...".into(),
        });
        extract_and_place(
            &zip_path,
            root,
            &model_dir,
            "English speech model",
            has_model_files,
        )?;
        let _ = fs::remove_file(&zip_path);
    }

    on_progress(DownloadProgress {
        stage: "Ready",
        percent: 100,
        detail: "Offline voice setup is complete. No internet is needed to speak commands.".into(),
    });
    Ok(VoicePaths {
        dll: runtime_dir.join("libvosk.dll"),
        model: model_dir,
    })
}

pub fn sha256_hex(mut reader: impl Read) -> io::Result<String> {
    let mut ctx = Context::new(&SHA256);
    let mut buf = [0u8; CHUNK_SIZE];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(encode_hex(ctx.finish().as_ref()))
}

pub fn download_and_verify(
    agent: &Agent,
    url: &str,
    dest: &Path,
    expected_sha256: &str,
    max_bytes: u64,
    item: &'static str,
    on_progress: impl FnMut(u64, u64),
) -> Result<(), SetupError> {
    download_and_verify_until(
        agent,
        url,
        dest,
        expected_sha256,
        max_bytes,
        item,
        &|| false,
        on_progress,
    )
}

/// [`download_and_verify`] that stops when `stop` says so. It deletes the
/// partial file, like any other failure, so nothing half-downloaded is kept.
// The same transfer as download_and_verify, plus the stop check.
#[allow(clippy::too_many_arguments)]
pub fn download_and_verify_until(
    agent: &Agent,
    url: &str,
    dest: &Path,
    expected_sha256: &str,
    max_bytes: u64,
    item: &'static str,
    stop: &dyn Fn() -> bool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<(), SetupError> {
    let canceled = || SetupError::DownloadFailed {
        item,
        detail: "the download was canceled".into(),
    };
    if stop() {
        return Err(canceled());
    }
    let response = agent.get(url).call().map_err(|err| match err {
        ureq::Error::StatusCode(code) => SetupError::DownloadFailed {
            item,
            detail: format!("server returned HTTP {code}"),
        },
        other => SetupError::NoInternet(other.to_string()),
    })?;
    if !response.status().is_success() {
        return Err(SetupError::DownloadFailed {
            item,
            detail: format!("server returned HTTP {}", response.status().as_u16()),
        });
    }
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    if total > max_bytes {
        return Err(SetupError::DownloadFailed {
            item,
            detail: "file size exceeded the expected limit".into(),
        });
    }

    let result = (|| -> Result<(), SetupError> {
        let mut file =
            File::create(dest).map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;
        let mut reader = response.into_body().into_reader();
        let mut ctx = Context::new(&SHA256);
        let mut buf = [0u8; CHUNK_SIZE];
        let mut downloaded = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|err| SetupError::DownloadFailed {
                    item,
                    detail: err.to_string(),
                })?;
            if n == 0 {
                break;
            }
            if stop() {
                return Err(canceled());
            }
            downloaded = downloaded.saturating_add(n as u64);
            if downloaded > max_bytes {
                return Err(SetupError::DownloadFailed {
                    item,
                    detail: "file exceeded the expected size limit".into(),
                });
            }
            ctx.update(&buf[..n]);
            file.write_all(&buf[..n])
                .map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;
            on_progress(downloaded, total);
        }
        file.flush()
            .map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;
        drop(file);

        let actual = encode_hex(ctx.finish().as_ref());
        if !actual.eq_ignore_ascii_case(expected_sha256) {
            return Err(SetupError::ChecksumMismatch { item });
        }
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(dest);
    }
    result
}

fn extract_and_place(
    zip_path: &Path,
    root: &Path,
    target_dir: &Path,
    item: &'static str,
    validate: fn(&Path) -> bool,
) -> Result<(), SetupError> {
    let staging = root.join(format!(".staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;

    let result = (|| -> Result<(), SetupError> {
        extract_zip(zip_path, &staging, item)?;
        let extracted_name =
            target_dir
                .file_name()
                .ok_or_else(|| SetupError::ExtractionFailed {
                    item,
                    detail: "invalid destination folder".into(),
                })?;
        let candidate = staging.join(extracted_name);
        let source = if validate(&candidate) {
            candidate
        } else if validate(&staging) {
            staging.clone()
        } else {
            return Err(SetupError::ExtractionFailed {
                item,
                detail: "expected files were not found inside the archive".into(),
            });
        };
        if target_dir.exists() {
            fs::remove_dir_all(target_dir)
                .map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;
        }
        fs::rename(&source, target_dir)
            .map_err(|err| SetupError::DiskOrPermission(err.to_string()))?;
        Ok(())
    })();

    let _ = fs::remove_dir_all(&staging);
    result
}

fn extract_zip(zip_path: &Path, dest_dir: &Path, item: &'static str) -> Result<(), SetupError> {
    let mut cmd = tar_command();
    cmd.arg("-xf").arg(zip_path).arg("-C").arg(dest_dir);
    hide_console_window(&mut cmd);
    let output = match cmd.output() {
        Ok(output) => output,
        #[cfg(windows)]
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let mut ps = powershell_expand_command(zip_path, dest_dir);
            hide_console_window(&mut ps);
            ps.output().map_err(|ps_err| SetupError::ExtractionFailed {
                item,
                detail: ps_err.to_string(),
            })?
        }
        Err(err) => {
            return Err(SetupError::ExtractionFailed {
                item,
                detail: err.to_string(),
            });
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(SetupError::ExtractionFailed {
            item,
            detail: if stderr.is_empty() {
                format!("unpacker exited with {}", output.status)
            } else {
                stderr
            },
        });
    }
    Ok(())
}

fn hide_console_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

#[cfg(windows)]
fn powershell_expand_command(zip_path: &Path, dest_dir: &Path) -> Command {
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let sys_ps = root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut cmd = if sys_ps.is_file() {
        Command::new(sys_ps)
    } else {
        Command::new("powershell.exe")
    };
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Expand-Archive -LiteralPath $env:HOWLPC_ZIP -DestinationPath $env:HOWLPC_DEST -Force",
    ])
    .env("HOWLPC_ZIP", zip_path)
    .env("HOWLPC_DEST", dest_dir);
    cmd
}

fn tar_command() -> Command {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let sys_tar = root.join("System32").join("tar.exe");
        if sys_tar.is_file() {
            return Command::new(sys_tar);
        }
    }
    Command::new("tar")
}

fn download_agent() -> Agent {
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .max_redirects(5)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(Some(Duration::from_secs(300)))
        .build()
        .into()
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn bytes_to_mb(bytes: u64) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "howlpc-voice-setup-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn detects_missing_incomplete_and_ready_voice_installations() {
        let root = unique_temp_dir("detect");
        assert_eq!(
            detect_voice_install(&root),
            VoiceInstallStatus::NotInstalled
        );

        let runtime = root.join(VOSK_RUNTIME_DIR);
        fs::create_dir_all(&runtime).unwrap();
        for name in REQUIRED_RUNTIME_DLLS {
            fs::write(runtime.join(name), b"stub").unwrap();
        }
        assert!(matches!(
            detect_voice_install(&root),
            VoiceInstallStatus::Incomplete(_)
        ));

        let model = root.join(VOSK_MODEL_DIR);
        fs::create_dir_all(model.join("am")).unwrap();
        fs::create_dir_all(model.join("conf")).unwrap();
        fs::write(model.join("am/final.mdl"), b"mdl").unwrap();
        fs::write(model.join("conf/model.conf"), b"conf").unwrap();

        assert_eq!(
            detect_voice_install(&root),
            VoiceInstallStatus::Ready(VoicePaths {
                dll: runtime.join("libvosk.dll"),
                model,
            })
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn detects_flat_runtime_layout_and_env_overrides() {
        let root = unique_temp_dir("flat-and-override");
        let model = root.join(VOSK_MODEL_DIR);
        fs::create_dir_all(model.join("am")).unwrap();
        fs::create_dir_all(model.join("conf")).unwrap();
        fs::write(model.join("am/final.mdl"), b"mdl").unwrap();
        fs::write(model.join("conf/model.conf"), b"conf").unwrap();
        for dll in REQUIRED_RUNTIME_DLLS {
            fs::write(root.join(dll), b"dll").unwrap();
        }

        assert_eq!(
            detect_voice_install(&root),
            VoiceInstallStatus::Ready(VoicePaths {
                dll: root.join("libvosk.dll"),
                model: model.clone(),
            })
        );

        let non_ascii = PathBuf::from("C:\\Users\\José\\Howl\\voice");
        let custom_dll = root.join("libvosk.dll");
        assert_eq!(
            detect_voice_install_with_overrides(Some(&non_ascii), Some(&custom_dll), Some(&model),),
            VoiceInstallStatus::Ready(VoicePaths {
                dll: custom_dll,
                model: model.clone(),
            })
        );

        let missing_dll = root.join("missing-libvosk.dll");
        let missing_model = root.join("missing-model");
        assert_eq!(
            detect_voice_install_with_overrides(
                Some(&root),
                Some(&missing_dll),
                Some(&missing_model),
            ),
            VoiceInstallStatus::Ready(VoicePaths {
                dll: root.join("libvosk.dll"),
                model,
            })
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn flags_non_ascii_voice_root_paths() {
        let path = PathBuf::from("C:\\Users\\José\\Howl\\voice");
        assert_eq!(
            detect_voice_install(&path),
            VoiceInstallStatus::NonAsciiPath(path)
        );
    }

    #[test]
    fn sha256_hex_matches_known_digest() {
        let digest = sha256_hex(&b"abc"[..]).unwrap();
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn setup_errors_have_clear_non_technical_copy() {
        let err = SetupError::ChecksumMismatch {
            item: "voice engine",
        };
        assert_eq!(err.title(), "Download failed verification");
        assert!(err.message().contains("checksum"));
        assert!(err.recovery_hint().contains("trusted network"));

        let offline = SetupError::NoInternet("dns".into());
        assert!(offline.recovery_hint().contains("Wi-Fi"));
    }

    #[test]
    fn push_to_talk_falls_back_to_the_flat_vosk_when_the_nested_one_fails() {
        let nested = VoicePaths {
            dll: PathBuf::from("nested/libvosk.dll"),
            model: PathBuf::from("nested/model"),
        };
        let flat = (
            PathBuf::from("voice/libvosk.dll"),
            PathBuf::from("voice/model"),
        );
        let sources = voice_sources(Some(nested.clone()), Some(flat.clone()));
        assert_eq!(
            sources,
            [(nested.dll.clone(), nested.model.clone()), flat.clone()]
        );

        let mut tried = Vec::new();
        let loaded: Result<&str, String> = load_first_working(
            sources,
            || "unavailable".into(),
            |dll, _| {
                tried.push(dll.to_path_buf());
                if dll == nested.dll {
                    Err(LoadFailure::Files("broken install".into()))
                } else {
                    Ok("voice")
                }
            },
        );
        assert_eq!(loaded, Ok("voice"));
        assert_eq!(tried, [nested.dll.clone(), flat.0.clone()]);

        // A microphone failure is not fixed by other files, so it stops at once.
        let mut tried = Vec::new();
        let failed: Result<(), String> = load_first_working(
            voice_sources(Some(nested.clone()), Some(flat)),
            || "unavailable".into(),
            |dll, _| {
                tried.push(dll.to_path_buf());
                Err(LoadFailure::Microphone("no microphone".into()))
            },
        );
        assert_eq!(failed, Err("no microphone".into()));
        assert_eq!(tried, [nested.dll]);
    }
}
