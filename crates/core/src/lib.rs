//! pidoors-core: multi-agent orchestration on top of [pi](https://pi.dev).
//!
//! One long-lived `pi --mode rpc` process per agent ([`rpc`]), started lazily
//! by the [`registry`], with agents defined as TOML files ([`config`]). This
//! crate is UI-agnostic; the TUI, the web GUI and the mac app are all thin
//! shells over it.

pub mod avatars;
pub mod chat;
pub mod command;
pub mod config;
pub mod delegate_socket;
pub mod engine;
pub mod error;
pub mod eventlog;
pub mod handoff;
pub mod registry;
pub mod rpc;
pub mod sessions;
pub mod teams;
pub mod transcript;
pub mod wizard;

pub use engine::{Engine, Push, TeamCard};
pub use error::{Error, Result};
pub use handoff::Handoff;
pub use registry::{AgentEvent, AgentStatus, Registry, Settled};
pub use teams::TeamsFile;
