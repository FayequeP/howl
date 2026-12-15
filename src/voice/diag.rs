//! Lightweight, bounded voice capture diagnostics (technical errors only, never speech text).

use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_LOG_BYTES: u64 = 64 * 1024;
const KEEP_LOG_BYTES: usize = 32 * 1024;

static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// Default diagnostic log path: `%LOCALAPPDATA%\Zipline\voice.log` on Windows.
pub fn default_log_path() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(|root| PathBuf::from(root).join("Zipline").join("voice.log"))
}

/// Clear the stored last microphone/capture diagnostic before a new attempt.
pub fn clear_last_error() {
    if let Ok(mut guard) = LAST_ERROR.lock() {
        *guard = None;
    }
}

/// Read the most recent capture diagnostic, if any.
pub fn last_error() -> Option<String> {
    LAST_ERROR.lock().ok().and_then(|guard| guard.clone())
}

/// Record a technical capture failure in memory and append it to `voice.log`.
pub fn record_error(stage: &str, detail: &str) {
    let summary = format!("{stage}: {detail}");
    if let Ok(mut guard) = LAST_ERROR.lock() {
        *guard = Some(summary.clone());
    }
    if let Some(path) = default_log_path() {
        append_log_line(&path, "ERROR", &summary);
    }
}

/// Append a technical info line (backend, negotiated audio format, etc.) to `voice.log`.
pub fn record_info(stage: &str, detail: &str) {
    if let Some(path) = default_log_path() {
        append_log_line(&path, "INFO", &format!("{stage}: {detail}"));
    }
}

/// Format a user-facing capture failure message with a concise diagnostic hint when available.
pub fn format_capture_failure(base: &str, detail: Option<&str>) -> String {
    match detail.map(str::trim).filter(|text| !text.is_empty()) {
        Some(detail) => format!("{base} ({detail}; log: %LOCALAPPDATA%\\Zipline\\voice.log)"),
        None => format!("{base} (Log: %LOCALAPPDATA%\\Zipline\\voice.log)"),
    }
}

pub(crate) fn append_log_line(path: &Path, level: &str, message: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    if let Ok(meta) = fs::metadata(path)
        && meta.len() >= MAX_LOG_BYTES
        && let Ok(existing) = fs::read(path)
    {
        let start = existing.len().saturating_sub(KEEP_LOG_BYTES);
        let cut = existing[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(start, |offset| start + offset + 1);
        let _ = fs::write(path, &existing[cut..]);
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let sanitized: String = message
        .chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{timestamp}] {level} {sanitized}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_capture_failure_with_and_without_detail() {
        let base = "Could not capture speech. Check your microphone and try again.";
        assert_eq!(
            format_capture_failure(base, Some("WASAPI open failed: 0x88890008")),
            "Could not capture speech. Check your microphone and try again. (WASAPI open failed: 0x88890008; log: %LOCALAPPDATA%\\Zipline\\voice.log)"
        );
        assert_eq!(
            format_capture_failure(base, None),
            "Could not capture speech. Check your microphone and try again. (Log: %LOCALAPPDATA%\\Zipline\\voice.log)"
        );
    }

    #[test]
    fn appends_and_bounds_diagnostic_log_file() {
        let dir = env::temp_dir().join(format!("zipline-voice-diag-test-{}", std::process::id()));
        let path = dir.join("voice.log");
        let _ = fs::remove_dir_all(&dir);

        append_log_line(&path, "INFO", "backend=WASAPI\nformat=44100Hz 2ch f32");
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("INFO backend=WASAPI format=44100Hz 2ch f32"));
        assert!(!contents.trim_end().contains('\n'));

        // Exceed MAX_LOG_BYTES and confirm the file is trimmed rather than growing unbounded.
        let filler = "x".repeat(4096);
        for _ in 0..20 {
            append_log_line(&path, "ERROR", &filler);
        }
        let len = fs::metadata(&path).unwrap().len();
        assert!(len < MAX_LOG_BYTES, "expected bounded log, got {len} bytes");

        let _ = fs::remove_dir_all(&dir);
    }
}
