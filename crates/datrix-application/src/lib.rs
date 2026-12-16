//! Application layer: every user-visible operation is one use case here.
//!
//! * [`commands`] change data (edit a cell, insert, delete, import).
//! * [`queries`] only read (schema snapshot, export, autocomplete, browse SQL).
//! * [`read_only`] wraps a connection so that nothing above can change data through it.
//!
//! Use cases take `&mut dyn Connection` plus a [`datrix_core::Dialect`]; they never touch a UI
//! type or a concrete driver, so any front end (or a test) can call them.

pub mod commands;
#[cfg(test)]
mod live;
pub mod queries;
pub mod read_only;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    /// The request itself is wrong (no primary key, bad CSV, ...); nothing was sent to the database.
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Driver(#[from] datrix_core::Error),
}

impl From<String> for AppError {
    fn from(s: String) -> Self {
        AppError::Invalid(s)
    }
}
impl From<&str> for AppError {
    fn from(s: &str) -> Self {
        AppError::Invalid(s.into())
    }
}

pub type Result<T> = std::result::Result<T, AppError>;
