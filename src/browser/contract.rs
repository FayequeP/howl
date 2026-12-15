use crate::{
    actions::contract::ActionExecutor,
    uia::contract::{UiEvents, UiReader},
};
use std::{fmt, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browser {
    Edge,
    Chrome,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserUnavailable;

#[derive(Debug)]
pub enum NavigateError {
    Transport(io::Error),
    Rejected(String),
    Page(String),
}

impl fmt::Display for NavigateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "CDP transport: {error}"),
            Self::Rejected(error) => write!(f, "CDP rejected Page.navigate: {error}"),
            Self::Page(error) => write!(f, "Page.navigate errorText: {error}"),
        }
    }
}

impl std::error::Error for NavigateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }
}

pub trait BrowserDriver: UiReader + UiEvents + ActionExecutor {
    fn connect_agent_profile(&mut self, browser: Browser) -> Result<(), BrowserUnavailable>;
}
