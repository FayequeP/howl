//! The pill's Details link: when it shows, and what it opens. Until the app
//! window's run view exists (D3-2), Details opens the activity log.

use super::{activity_log::ActivityLog, push_to_talk::Status};
use howlpc::overlay::contract::Details;
use std::path::Path;

/// Opens what Details shows for `run_id`.
pub(super) fn open_run_details(run_id: u64) {
    let log = ActivityLog::new(ActivityLog::default_path());
    open_details_with(&log, run_id, open);
}

/// The Details link for an ending's hint: none while the command runs, and none
/// while the approval dialog is still asking.
pub(super) fn for_ending(status: Status, asking: bool, run: Option<u64>) -> Option<Details> {
    let ended = match status {
        Status::Done => true,
        Status::NeedsInput => !asking,
        Status::Hidden
        | Status::Starting
        | Status::Listening
        | Status::Typing
        | Status::Working => false,
    };
    ended.then_some(run).flatten().map(|run| Details { run })
}

/// Opens `run_id`'s details from `log` with `open`. D3-2 gives the run to the app
/// window instead; today the run only names the activity log.
fn open_details_with(log: &ActivityLog, run_id: u64, open: impl FnOnce(&Path)) {
    let _ = run_id;
    if let Ok(path) = log.ensure() {
        open(path);
    }
}

#[cfg(windows)]
fn open(path: &Path) {
    let _ = super::safety_controls::native::open_log(path);
}

#[cfg(not(windows))]
fn open(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_appears_only_after_the_task_ended() {
        for status in [
            Status::Hidden,
            Status::Starting,
            Status::Listening,
            Status::Typing,
            Status::Working,
        ] {
            assert_eq!(for_ending(status, false, Some(7)), None, "{status:?}");
        }
        assert_eq!(
            for_ending(Status::Done, false, Some(7)),
            Some(Details { run: 7 })
        );
        assert_eq!(
            for_ending(Status::NeedsInput, false, Some(7)),
            Some(Details { run: 7 })
        );
        assert_eq!(
            for_ending(Status::NeedsInput, true, Some(7)),
            None,
            "the approval dialog is still asking"
        );
        assert_eq!(
            for_ending(Status::Done, false, None),
            None,
            "no run, no link"
        );
    }

    #[test]
    fn details_opens_the_activity_log_for_now() {
        let path = std::env::temp_dir().join(format!("howl-details-{}.log", std::process::id()));
        let log = ActivityLog::new(Some(path.clone()));
        let opened = std::cell::Cell::new(None);
        open_details_with(&log, 7, |file| opened.set(Some(file.to_path_buf())));
        assert_eq!(opened.take(), Some(path.clone()), "the run opens the log");
        open_details_with(&log, 8, |file| opened.set(Some(file.to_path_buf())));
        assert_eq!(opened.take(), Some(path.clone()), "whatever the run");
        let _ = std::fs::remove_file(path);
    }
}
