//! First-run download of the runtime and a model into a per-user folder,
//! verified against pinned SHA-256 checksums like the offline voice files.

use super::{
    catalog::{
        DraftSpec, MIB, ModelSpec, RUNTIME_BYTES, RUNTIME_CPU_VARIANTS, RUNTIME_DIR, RUNTIME_FILES,
        RUNTIME_SHA256, RUNTIME_URL, SERVER_EXE,
    },
    error::LocalModelError,
};
use crate::voice::setup::{SetupError, download_and_verify_until, sha256_hex};
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use ureq::Agent;

const RUNTIME_ITEM: &str = "the llama.cpp runtime";
const MAX_DOWNLOAD_OVERHEAD: u64 = MIB;

/// The files a ready install starts the server from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub server: PathBuf,
    pub model: PathBuf,
    /// The model's drafter, when it runs with one.
    pub draft: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    pub stage: &'static str,
    pub percent: u8,
    /// Bytes fetched so far, and in all.
    pub done: u64,
    pub total: u64,
    pub detail: String,
}

/// What is on disk for the local model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnDisk {
    pub runtime: bool,
    pub model: bool,
}

/// The local model folder: the runtime in `llama-b13335` and the models in
/// `models`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalInstall {
    pub root: PathBuf,
}

impl LocalInstall {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `%LOCALAPPDATA%\HowlPC\llm`.
    pub fn default_root() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("HowlPC").join("llm"))
    }

    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join(RUNTIME_DIR)
    }

    pub fn model_path(&self, model: &ModelSpec) -> PathBuf {
        self.models_dir().join(model.file)
    }

    fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// The runtime and `model` as they are on disk now. The model's size is
    /// checked on every start; its checksum was checked when it was saved.
    pub fn check(&self, model: &ModelSpec) -> Result<Installed, LocalModelError> {
        self.check_runtime()?;
        if let Some(draft) = &model.draft {
            return self.check_pair(model, draft);
        }
        let path = self.model_path(model);
        let size = match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => meta.len(),
            _ => {
                return Err(LocalModelError::NotDownloaded {
                    item: model.name.to_owned(),
                });
            }
        };
        if size != model.bytes {
            return Err(LocalModelError::Incomplete {
                item: model.name.to_owned(),
                detail: format!("the file is {size} bytes, expected {}", model.bytes),
            });
        }
        Ok(Installed {
            server: self.runtime_dir().join(SERVER_EXE),
            model: path,
            draft: None,
        })
    }

    /// [`check`](Self::check) for a pair of files the user puts in place.
    fn check_pair(
        &self,
        model: &ModelSpec,
        draft: &DraftSpec,
    ) -> Result<Installed, LocalModelError> {
        let sized = |file: &str, bytes: u64| {
            let path = self.models_dir().join(file);
            match fs::metadata(&path) {
                Ok(meta) if !meta.is_file() => Err(missing(model, file)),
                Ok(meta) if meta.len() != bytes => Err(LocalModelError::Incomplete {
                    item: file.to_owned(),
                    detail: format!("the file is {} bytes, expected {bytes}", meta.len()),
                }),
                Ok(_) => Ok(path),
                Err(_) => Err(missing(model, file)),
            }
        };
        Ok(Installed {
            server: self.runtime_dir().join(SERVER_EXE),
            model: sized(model.file, model.bytes)?,
            draft: Some(sized(draft.file, draft.bytes)?),
        })
    }

    /// Read a user-supplied pair in full and check it against its pinned
    /// checksums: no download checked it, and the server runs a model with a
    /// drafter made for another. Does nothing for a downloaded model.
    pub fn verify_pair(&self, model: &ModelSpec) -> Result<(), LocalModelError> {
        let Some(draft) = &model.draft else {
            return Ok(());
        };
        for (file, expected) in [(model.file, model.sha256), (draft.file, draft.sha256)] {
            let found = File::open(self.models_dir().join(file)).and_then(sha256_hex);
            if found.map_err(|err| LocalModelError::Disk(err.to_string()))? != expected {
                return Err(LocalModelError::Incomplete {
                    item: file.to_owned(),
                    detail: "its SHA-256 is not the one Howl expects".to_owned(),
                });
            }
        }
        Ok(())
    }

    /// Which of the runtime and `model` are complete on disk now.
    pub fn on_disk(&self, model: &ModelSpec) -> OnDisk {
        OnDisk {
            runtime: self.check_runtime().is_ok(),
            model: match &model.draft {
                Some(draft) => self.check_pair(model, draft).is_ok(),
                None => matches!(
                    fs::metadata(self.model_path(model)),
                    Ok(meta) if meta.is_file() && meta.len() == model.bytes
                ),
            },
        }
    }

    fn check_runtime(&self) -> Result<(), LocalModelError> {
        let dir = self.runtime_dir();
        let missing: Vec<&str> = RUNTIME_FILES
            .iter()
            .copied()
            .filter(|name| !dir.join(name).is_file())
            .collect();
        match missing.len() {
            0 => Ok(()),
            n if n == RUNTIME_FILES.len() => Err(LocalModelError::NotDownloaded {
                item: RUNTIME_ITEM.to_owned(),
            }),
            _ => Err(LocalModelError::Incomplete {
                item: RUNTIME_ITEM.to_owned(),
                detail: format!("missing {}", missing.join(", ")),
            }),
        }
    }

    /// Download whatever of the runtime and `model` is missing or damaged,
    /// verify each against its pinned checksum and only then move it into
    /// place. A file that fails verification is deleted.
    ///
    /// `approved` is what was on disk when the user agreed to the download.
    /// If anything that was there then is missing now, the user did not
    /// approve fetching it, so nothing is downloaded.
    pub fn download(
        &self,
        model: &ModelSpec,
        approved: OnDisk,
        on_progress: impl FnMut(Progress),
    ) -> Result<Installed, LocalModelError> {
        self.download_until(model, approved, &AtomicBool::new(false), on_progress)
    }

    /// [`download`](Self::download) that stops when `stop` is set: the transfer
    /// ends, its partial file is deleted, and nothing is moved into place. The
    /// error names the cancellation; the caller that set `stop` knows it asked.
    /// A pair the user puts in place is only checked, never fetched.
    pub fn download_until(
        &self,
        model: &ModelSpec,
        approved: OnDisk,
        stop: &AtomicBool,
        mut on_progress: impl FnMut(Progress),
    ) -> Result<Installed, LocalModelError> {
        if model.draft.is_some() {
            return self.check(model);
        }
        let stopped = || stop.load(Ordering::Relaxed);
        let now = self.on_disk(model);
        let need_runtime = !now.runtime;
        let need_model = !now.model;
        let unapproved = [
            (need_runtime && approved.runtime, RUNTIME_ITEM),
            (need_model && approved.model, model.name),
        ];
        if let Some((_, item)) = unapproved.into_iter().find(|(more, _)| *more) {
            return Err(LocalModelError::NotApproved {
                item: item.to_owned(),
            });
        }
        fs::create_dir_all(self.root.join("models"))
            .map_err(|err| LocalModelError::Disk(err.to_string()))?;
        let total = (if need_runtime { RUNTIME_BYTES } else { 0 })
            + if need_model { model.bytes } else { 0 };
        let mut done_before = 0u64;
        let mut report = |stage: &'static str, done: u64, detail: String| {
            let percent = (done * 100)
                .checked_div(total)
                .map_or(100, |p| p.min(100) as u8);
            on_progress(Progress {
                stage,
                percent,
                done,
                total,
                detail,
            });
        };
        if stopped() {
            return Err(LocalModelError::Download {
                item: model.name.to_owned(),
                detail: "the download was canceled".to_owned(),
            });
        }
        let agent = download_agent();

        if need_runtime {
            if !cfg!(windows) {
                return Err(LocalModelError::Download {
                    item: RUNTIME_ITEM.to_owned(),
                    detail: format!(
                        "the pinned build is for Windows; put {SERVER_EXE} in {}",
                        self.runtime_dir().display()
                    ),
                });
            }
            let zip = self.root.join(format!("{RUNTIME_DIR}.download.zip"));
            download_and_verify_until(
                &agent,
                RUNTIME_URL,
                &zip,
                RUNTIME_SHA256,
                RUNTIME_BYTES + MAX_DOWNLOAD_OVERHEAD,
                RUNTIME_ITEM,
                &stopped,
                |done, _| {
                    report(
                        "Downloading the local model runtime",
                        done.min(RUNTIME_BYTES),
                        format!(
                            "Downloading llama.cpp ({} / {} MB)...",
                            done / MIB,
                            RUNTIME_BYTES / MIB
                        ),
                    )
                },
            )
            .map_err(|err| from_setup(RUNTIME_ITEM, err))?;
            let unpacked = self.unpack_runtime(&zip);
            let _ = fs::remove_file(&zip);
            unpacked?;
            done_before = RUNTIME_BYTES;
        }

        if need_model {
            let path = self.model_path(model);
            let partial = path.with_extension("gguf.download");
            download_and_verify_until(
                &agent,
                model.url,
                &partial,
                model.sha256,
                model.bytes + MAX_DOWNLOAD_OVERHEAD,
                model.name,
                &stopped,
                |done, _| {
                    report(
                        "Downloading the local model",
                        done_before + done.min(model.bytes),
                        format!(
                            "Downloading {} ({} / {} MB)...",
                            model.name,
                            done / MIB,
                            model.bytes / MIB
                        ),
                    )
                },
            )
            .map_err(|err| from_setup(model.name, err))?;
            fs::rename(&partial, &path).map_err(|err| LocalModelError::Disk(err.to_string()))?;
        }

        report(
            "Ready",
            total,
            format!("{} is ready to run on this PC.", model.name),
        );
        self.check(model)
    }

    fn unpack_runtime(&self, zip: &Path) -> Result<(), LocalModelError> {
        let staging = self.root.join(format!(".staging-{}", std::process::id()));
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir_all(&staging).map_err(|err| LocalModelError::Disk(err.to_string()))?;
        let result = (|| {
            let mut tar = tar_command();
            tar.arg("-xf").arg(zip).arg("-C").arg(&staging);
            tar.args(RUNTIME_FILES).args(RUNTIME_CPU_VARIANTS);
            hide_console_window(&mut tar);
            let output = tar.output().map_err(|err| LocalModelError::Download {
                item: RUNTIME_ITEM.to_owned(),
                detail: format!("could not unpack it: {err}"),
            })?;
            if !output.status.success() {
                return Err(LocalModelError::Download {
                    item: RUNTIME_ITEM.to_owned(),
                    detail: format!(
                        "could not unpack it: {}",
                        String::from_utf8_lossy(&output.stderr).trim()
                    ),
                });
            }
            if let Some(name) = RUNTIME_FILES
                .iter()
                .find(|name| !staging.join(name).is_file())
            {
                return Err(LocalModelError::Download {
                    item: RUNTIME_ITEM.to_owned(),
                    detail: format!("the archive has no {name}"),
                });
            }
            let target = self.runtime_dir();
            if target.exists() {
                fs::remove_dir_all(&target)
                    .map_err(|err| LocalModelError::Disk(err.to_string()))?;
            }
            fs::rename(&staging, &target).map_err(|err| LocalModelError::Disk(err.to_string()))
        })();
        let _ = fs::remove_dir_all(&staging);
        result
    }
}

fn missing(model: &ModelSpec, file: &str) -> LocalModelError {
    LocalModelError::MissingFile {
        model: model.name.to_owned(),
        file: file.to_owned(),
    }
}

fn from_setup(item: &str, error: SetupError) -> LocalModelError {
    let item = item.to_owned();
    match error {
        SetupError::ChecksumMismatch { .. } => LocalModelError::ChecksumMismatch { item },
        SetupError::DiskOrPermission(detail) => LocalModelError::Disk(detail),
        SetupError::NoInternet(detail) => LocalModelError::Download {
            item,
            detail: format!("no connection to the download server ({detail})"),
        },
        SetupError::DownloadFailed { detail, .. } => LocalModelError::Download { item, detail },
        other => LocalModelError::Download {
            item,
            detail: other.message(),
        },
    }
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
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .build()
        .into()
}

fn tar_command() -> Command {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let tar = root.join("System32").join("tar.exe");
        if tar.is_file() {
            return Command::new(tar);
        }
    }
    Command::new("tar")
}

pub(super) fn hide_console_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    const TINY: ModelSpec = ModelSpec {
        name: "Tiny",
        file: "tiny.gguf",
        url: "https://huggingface.co/x/y/resolve/0000000000000000000000000000000000000000/tiny.gguf",
        bytes: 4,
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        license: "Apache-2.0",
        min_available: MIB,
        draft: None,
    };

    fn temp_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("howlpc-llm-{label}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn reports_what_is_missing_or_damaged() {
        let install = LocalInstall::new(temp_root("check"));
        assert_eq!(
            install.check(&TINY),
            Err(LocalModelError::NotDownloaded {
                item: "the llama.cpp runtime".into()
            })
        );

        let runtime = install.runtime_dir();
        fs::create_dir_all(&runtime).unwrap();
        fs::write(runtime.join(SERVER_EXE), b"exe").unwrap();
        if RUNTIME_FILES.len() > 1 {
            assert!(matches!(
                install.check(&TINY),
                Err(LocalModelError::Incomplete { .. })
            ));
        }
        for name in RUNTIME_FILES {
            fs::write(runtime.join(name), b"x").unwrap();
        }
        assert_eq!(
            install.check(&TINY),
            Err(LocalModelError::NotDownloaded {
                item: "Tiny".into()
            })
        );

        fs::create_dir_all(install.root.join("models")).unwrap();
        fs::write(install.model_path(&TINY), b"abc").unwrap();
        assert!(matches!(
            install.check(&TINY),
            Err(LocalModelError::Incomplete { item, .. }) if item == "Tiny"
        ));

        fs::write(install.model_path(&TINY), b"abcd").unwrap();
        assert_eq!(
            install.check(&TINY),
            Ok(Installed {
                server: runtime.join(SERVER_EXE),
                model: install.model_path(&TINY),
                draft: None,
            })
        );
        fs::remove_dir_all(&install.root).unwrap();
    }

    #[test]
    fn a_download_fetches_nothing_beyond_what_was_approved() {
        let install = LocalInstall::new(temp_root("approved"));
        let runtime = install.runtime_dir();
        fs::create_dir_all(install.root.join("models")).unwrap();
        fs::write(install.model_path(&TINY), b"abcd").unwrap();
        let runtime_only = install.on_disk(&TINY);
        assert_eq!(
            runtime_only,
            OnDisk {
                runtime: false,
                model: true
            }
        );

        // The model file goes while the question about the runtime is open.
        fs::remove_file(install.model_path(&TINY)).unwrap();
        let mut progress = Vec::new();
        let error = install
            .download(&TINY, runtime_only, |step| progress.push(step))
            .unwrap_err();
        assert_eq!(
            error,
            LocalModelError::NotApproved {
                item: "Tiny".into()
            }
        );
        assert!(
            error.to_string().contains("nothing was downloaded"),
            "{error}"
        );
        assert!(progress.is_empty(), "nothing started: {progress:?}");
        assert!(
            !install
                .model_path(&TINY)
                .with_extension("gguf.download")
                .exists()
        );

        // With everything on disk, nothing is fetched and the install is ready.
        fs::write(install.model_path(&TINY), b"abcd").unwrap();
        fs::create_dir_all(&runtime).unwrap();
        for name in RUNTIME_FILES {
            fs::write(runtime.join(name), b"x").unwrap();
        }
        let ready = install.on_disk(&TINY);
        assert!(install.download(&TINY, ready, |_| {}).is_ok());
        fs::remove_dir_all(&install.root).unwrap();
    }

    /// A one-request HTTP server on this PC, answering with `payload` in
    /// `chunk`-byte writes `delay` apart. Returns its URL and the thread.
    fn serve(
        payload: Vec<u8>,
        chunk: usize,
        delay: std::time::Duration,
    ) -> (String, std::thread::JoinHandle<()>) {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                payload.len()
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            for part in payload.chunks(chunk) {
                if stream.write_all(part).is_err() {
                    return;
                }
                std::thread::sleep(delay);
            }
        });
        (format!("http://127.0.0.1:{port}/file.bin"), thread)
    }

    #[test]
    fn a_cancelled_download_stops_and_keeps_nothing() {
        use crate::voice::setup::{download_and_verify_until, sha256_hex};
        use std::sync::atomic::AtomicBool;

        // Before anything is fetched: a stop already asked for fetches nothing.
        let dir = temp_root("cancel-before");
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("file.bin");
        let stop = AtomicBool::new(true);
        let mut progress = 0;
        let result = download_and_verify_until(
            &download_agent(),
            "http://127.0.0.1:9/never",
            &dest,
            &"0".repeat(64),
            1024,
            "Tiny",
            &|| stop.load(std::sync::atomic::Ordering::Relaxed),
            |_, _| progress += 1,
        );
        assert!(result.is_err());
        assert_eq!(progress, 0, "no byte was asked for");
        assert!(!dest.exists());

        // In flight: the transfer ends after the first report, and the partial
        // file is deleted rather than kept.
        const BYTES: usize = 100_000;
        let (url, server) = serve(vec![7; BYTES], 1000, std::time::Duration::from_millis(5));
        let stop = AtomicBool::new(false);
        let mut seen = 0u64;
        let result = download_and_verify_until(
            &download_agent(),
            &url,
            &dest,
            &"0".repeat(64),
            BYTES as u64 + 1024,
            "Tiny",
            &|| stop.load(std::sync::atomic::Ordering::Relaxed),
            |done, _| {
                seen = done;
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            },
        );
        assert!(result.is_err());
        assert!(seen > 0 && seen < BYTES as u64, "stopped after {seen}");
        assert!(!dest.exists(), "the partial file is deleted");
        server.join().unwrap();

        // After a stopped one: nothing is carried over. A fresh stop flag lets
        // the next download of the same file finish and verify.
        let payload = b"howl".to_vec();
        let expected = sha256_hex(std::io::Cursor::new(&payload)).unwrap();
        let (url, server) = serve(payload.clone(), 2, std::time::Duration::ZERO);
        let stop = AtomicBool::new(false);
        download_and_verify_until(
            &download_agent(),
            &url,
            &dest,
            &expected,
            payload.len() as u64 + 1024,
            "Tiny",
            &|| stop.load(std::sync::atomic::Ordering::Relaxed),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), payload);
        server.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_errors_name_the_item() {
        let error = from_setup("Qwen3.5-4B", SetupError::ChecksumMismatch { item: "x" });
        assert_eq!(
            error.to_string(),
            "the downloaded Qwen3.5-4B did not match its expected checksum, so Howl deleted it"
        );
    }
}
