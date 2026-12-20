//! The only crate that links `clash-lib`. It runs the core in this process,
//! changes its config through the hold clash-lib hands out, asks for the rest
//! through the controller its config names, and reports what it is doing
//! through [`core_model::CoreController`].
//!
//! A host that routes for a VPN, as the Android app does, installs a
//! [`SocketProtector`] before the core starts.

pub mod compat;
pub mod controller;
pub mod logging;
pub mod observer;
pub mod runtime;
pub mod tools;

pub use clash_lib::{SocketProtector, set_socket_protector};
pub use compat::CoreValidator;
pub use runtime::InProcessCore;
