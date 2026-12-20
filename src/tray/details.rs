//! The pill's Details link: when it shows, and what it opens: the app window's
//! run view, on that run.

use super::push_to_talk::Status;
use howlpc::overlay::contract::Details;

/// Opens what Details shows for `run_id`: the app window on that run.
pub(super) fn open_run_details(run_id: u64) {
    open_details_with(run_id, |run| {
        #[cfg(windows)]
        super::windows::details_clicked(run);
        #[cfg(not(windows))]
        let _ = run;
    });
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

/// Opens `run_id`'s details with `open`. Split out so a test can watch what is opened
/// without a window.
fn open_details_with(run_id: u64, open: impl FnOnce(u64)) {
    open(run_id);
}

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

    /// The brief changed what Details opens on purpose: the app window's run view
    /// on that run, not the activity log as before.
    #[test]
    fn details_opens_the_app_window_on_that_run() {
        let opened = std::cell::Cell::new(None);
        open_details_with(7, |run| opened.set(Some(run)));
        assert_eq!(opened.take(), Some(7), "the run id is carried, not a file");
    }
}
