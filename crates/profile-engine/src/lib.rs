//! Subscriptions, the config merge and the declarative override rules. Nothing
//! here knows about the core: it hands the UI a config as text, and checks
//! configs through [`validator::ConfigValidator`].

pub mod declarative;
pub mod pipeline;
pub mod subscription;
pub mod validator;

pub use pipeline::{CoreSettings, Input, OverrideSet, PipelineError, build, parse_config};
pub use validator::{Activator, ConfigValidator};
