//! A local model behind the planner's [`Model`](crate::planner::Model)
//! interface: llama.cpp's `llama-server` run as a managed child process on
//! the loopback interface.
//!
//! - [`catalog`] pins the runtime and the models: URLs, sizes, SHA-256 and
//!   the memory each needs.
//! - [`install`] downloads them on first use into a per-user folder, the
//!   same way as the offline voice files; nothing ships in the installer.
//! - [`memory`] reads the PC's memory and refuses a model that does not fit.
//! - [`server`] starts, health-checks and stops the server and streams
//!   grammar-constrained replies.
//!
//! The local model is optional and off by default on PCs with less than
//! 8 GB of memory; the fixed command grammar stays the default for single
//! commands. Every failure is a [`LocalModelError`], which the planner sees as
//! a model error and turns into a question for the user, never an action.
//! Nothing leaves the PC: the server binds 127.0.0.1, runs with
//! `--offline` and needs a per-start API key, and the only network access
//! is the pinned download the user starts.

pub mod catalog;
pub mod error;
pub mod install;
pub mod memory;
pub mod server;
pub mod settings;

pub use catalog::{ModelSpec, default_model, enabled_by_default};
pub use error::LocalModelError;
pub use install::{Installed, LocalInstall};
pub use memory::{Memory, check_memory};
pub use server::{LocalModel, LocalModelConfig};
pub use settings::{LocalSettings, LocalSettingsFile};
