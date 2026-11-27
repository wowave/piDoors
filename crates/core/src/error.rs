use thiserror::Error;

/// Everything that can go wrong in the orchestration core.
#[derive(Debug, Error)]
pub enum Error {
    #[error("pi binary not found: {0}")]
    PiNotFound(String),

    #[error(
        "unsupported pi version {found}; expected major version {expected_major} (found via `{command}`)"
    )]
    PiVersion {
        found: String,
        expected_major: u32,
        command: String,
    },

    #[error("failed to run `{command}`: {source}")]
    PiSpawn {
        command: String,
        source: std::io::Error,
    },

    #[error("pi process for agent `{agent}` exited: {status}")]
    PiExited { agent: String, status: String },

    #[error("rpc command `{command}` failed: {message}")]
    Rpc { command: String, message: String },

    #[error("rpc response for `{command}` arrived without data")]
    RpcMissingData { command: String },

    #[error("teams: {0}")]
    Teams(String),

    #[error("chat: {0}")]
    Chat(String),

    #[error("hand-off refused: {0}")]
    Handoff(String),

    #[error("agent `{0}` is not defined")]
    UnknownAgent(String),

    #[error("invalid agent definition in {path}: {message}")]
    AgentDefinition { path: String, message: String },

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
