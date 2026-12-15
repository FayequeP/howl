use crate::{
    actions::contract::ActionExecutor,
    uia::contract::{UiEvents, UiReader},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Edge,
    Chrome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserUnavailable;

pub trait BrowserDriver: UiReader + UiEvents + ActionExecutor {
    fn connect_agent_profile(&mut self, browser: Browser) -> Result<(), BrowserUnavailable>;
}
