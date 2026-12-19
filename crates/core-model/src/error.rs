use std::fmt;

/// An error from the core side, with the UI-facing message already formed.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("cannot {action} while the core is {state:?}")]
    WrongState {
        state: crate::controller::CoreState,
        action: &'static str,
    },
    #[error("invalid config: {0}")]
    InvalidConfig(String),
    #[error("the core is not reachable: {0}")]
    Unreachable(String),
    #[error("timed out waiting for {0}")]
    Timeout(String),
    #[error("the core refused the request: {0}")]
    Rejected(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;

impl CoreError {
    /// An error with the message of any other error type.
    pub fn other(error: impl fmt::Display) -> Self {
        Self::Other(error.to_string())
    }
}
