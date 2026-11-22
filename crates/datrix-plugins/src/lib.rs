//! Plugin management: run plugins (`host`), install/remove them from a signed catalog (`install`).

pub mod host;
pub mod install;
pub mod java;
pub mod jdbc;

pub use host::ProcessDriver;
pub use install::*;
pub use java::JavaDef;
pub use jdbc::{JarRef, JdbcDef};
