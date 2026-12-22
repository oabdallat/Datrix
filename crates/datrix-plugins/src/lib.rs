//! Plugin management: run plugins (`host`), install/remove them from a signed catalog (`install`),
//! which also carries the updates of the app itself (`update`).

pub mod host;
pub mod install;
pub mod java;
pub mod jdbc;
pub mod update;

pub use host::ProcessDriver;
pub use install::*;
pub use java::JavaDef;
pub use jdbc::{JarRef, JdbcDef};
pub use update::AppPackage;
