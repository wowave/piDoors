//! pidors-core: multi-agent orchestration on top of [pi](https://pi.dev).
//!
//! One long-lived `pi --mode rpc` process per agent ([`rpc`]), started lazily
//! by the [`registry`], with agents defined as TOML files ([`config`]). This
//! crate is UI-agnostic; the TUI, the web GUI and the mac app are all thin
//! shells over it.

pub mod config;
pub mod error;
pub mod registry;
pub mod rpc;

pub use error::{Error, Result};
pub use registry::{AgentEvent, AgentStatus, Registry};
