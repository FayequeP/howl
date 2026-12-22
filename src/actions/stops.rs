//! The Stop of the command or job that runs on a thread, for work that outlives one of
//! its actions.

use std::{cell::RefCell, sync::Arc};

/// Whether a run was stopped. Its answer stays right once the run has ended.
pub type Stopped = Arc<dyn Fn() -> bool + Send + Sync>;

thread_local! {
    static CURRENT: RefCell<Option<Stopped>> = const { RefCell::new(None) };
}

/// A command or job starts on this thread, and `stopped` is its own Stop.
pub fn run_started(stopped: impl Fn() -> bool + Send + Sync + 'static) {
    CURRENT.set(Some(Arc::new(stopped)));
}

/// The Stop of the run on this thread, which never comes when no app set one.
pub fn current() -> Stopped {
    CURRENT.with_borrow(|current| current.clone().unwrap_or_else(|| Arc::new(|| false)))
}
