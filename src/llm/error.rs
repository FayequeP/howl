use super::catalog::MIB;
use crate::planner::ModelError;
use std::{fmt, time::Duration};

/// Why the local model could not be set up or could not answer. The planner
/// sees each one as a [`ModelError`] and stops to tell the user; none of them
/// ever becomes an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalModelError {
    /// The runtime or the model file is not on this PC yet.
    NotDownloaded {
        item: String,
    },
    /// A file the user must put in the models folder is not there.
    MissingFile {
        model: String,
        file: String,
    },
    /// Part of the download is there but broken or the wrong size.
    Incomplete {
        item: String,
        detail: String,
    },
    NotEnoughMemory {
        model: String,
        needed: u64,
        available: u64,
    },
    /// The PC's free memory could not be read, so the model is not started.
    MemoryUnknown,
    Download {
        item: String,
        detail: String,
    },
    ChecksumMismatch {
        item: String,
    },
    /// More needs downloading than the user agreed to, so nothing was fetched.
    NotApproved {
        item: String,
    },
    Disk(String),
    /// The server process could not be started at all.
    StartFailed(String),
    /// The server process exited while starting or answering.
    Crashed(String),
    /// The server did not report healthy in time.
    StartTimeout(Duration),
    /// A reply did not finish in time.
    ReplyTimeout(Duration),
    /// The server answered with an error or a reply that is not a stream.
    Server(String),
}

impl LocalModelError {
    pub fn title(&self) -> &'static str {
        match self {
            Self::NotDownloaded { .. } => "Local model not downloaded",
            Self::MissingFile { .. } => "Local model file missing",
            Self::Incomplete { .. } => "Local model files are damaged",
            Self::NotEnoughMemory { .. } | Self::MemoryUnknown => "Not enough memory",
            Self::Download { .. } => "Download did not finish",
            Self::ChecksumMismatch { .. } => "Download failed verification",
            Self::NotApproved { .. } => "Download needs a new answer",
            Self::Disk(_) => "Could not save the local model",
            Self::StartFailed(_) | Self::StartTimeout(_) => "Local model could not start",
            Self::Crashed(_) => "Local model stopped",
            Self::ReplyTimeout(_) => "Local model took too long",
            Self::Server(_) => "Local model failed",
        }
    }
}

fn mib(bytes: u64) -> u64 {
    bytes.div_ceil(MIB)
}

impl fmt::Display for LocalModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotDownloaded { item } => {
                write!(f, "the local model is not set up: {item} is not downloaded")
            }
            Self::MissingFile { model, file } => write!(
                f,
                "{model} needs the file {file} in %LOCALAPPDATA%\\HowlPC\\llm\\models, and it is not there; Howl does not download it"
            ),
            Self::Incomplete { item, detail } => write!(
                f,
                "the local model files are damaged ({item}: {detail}); download them again"
            ),
            Self::NotEnoughMemory {
                model,
                needed,
                available,
            } => write!(
                f,
                "{model} needs {} MB of free memory and only {} MB is free; close some apps or choose a smaller model",
                mib(*needed),
                mib(*available)
            ),
            Self::MemoryUnknown => write!(
                f,
                "Howl could not check free memory, so it did not start the local model"
            ),
            Self::Download { item, detail } => write!(f, "could not download {item}: {detail}"),
            Self::ChecksumMismatch { item } => write!(
                f,
                "the downloaded {item} did not match its expected checksum, so Howl deleted it"
            ),
            Self::NotApproved { item } => write!(
                f,
                "{item} also needs downloading now, which was not in the download you agreed to, so nothing was downloaded; press Download to see the new size"
            ),
            Self::Disk(detail) => write!(f, "could not write the local model files: {detail}"),
            Self::StartFailed(detail) => write!(f, "the local model could not start: {detail}"),
            Self::Crashed(detail) => write!(f, "the local model stopped unexpectedly: {detail}"),
            Self::StartTimeout(limit) => write!(
                f,
                "the local model did not get ready within {} seconds",
                limit.as_secs()
            ),
            Self::ReplyTimeout(limit) => write!(
                f,
                "the local model did not finish its reply within {} seconds",
                limit.as_secs()
            ),
            Self::Server(detail) => write!(f, "the local model failed: {detail}"),
        }
    }
}

impl std::error::Error for LocalModelError {}

impl From<LocalModelError> for ModelError {
    fn from(error: LocalModelError) -> Self {
        ModelError::new(error.to_string())
    }
}
