//! mhr -- a modular human resource system.
//!
//! All application logic lives here; the `mhr` binary is a terminal front end over this
//! library. Each functional area becomes its own module, exposed through one CLI subcommand.
//!
//! Data access goes through [`db::Db`], which is deliberately driver-agnostic so the local
//! SQLite database can be replaced by a database server without touching call sites.

pub mod contracts;
pub mod db;
pub mod error;
pub mod stats;
pub mod time;
pub mod users;

pub use db::Db;
pub use error::{Boundary, Error, Result};
