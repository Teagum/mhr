//! The library's error type.

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};

/// Anything that can go wrong inside the mhr library.
///
/// Times in these variants are UTC and unformatted: rendering them in the reader's local
/// timezone is the front end's job.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A query or connection failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    /// A schema migration could not be applied.
    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    /// The database location could not be determined or prepared.
    #[error("configuration error: {0}")]
    Config(String),

    /// A uniqueness constraint rejected the write.
    #[error("{field} {value} is already registered")]
    Conflict {
        /// Human-readable field name, e.g. "personnel number".
        field: &'static str,
        value: String,
    },

    /// A stored value could not be interpreted -- schema drift, or data written by
    /// something other than this application.
    #[error("unreadable stored data: {0}")]
    StoredData(String),

    /// Nobody is registered, so there is no one to record data for.
    #[error("no user is registered; run `mhr register` first")]
    NoCurrentUser,

    /// More than one user is registered and mhr has no login yet to choose between them.
    #[error("more than one user is registered, and mhr cannot yet tell them apart")]
    AmbiguousCurrentUser,

    /// Clocking in while a shift is already open.
    #[error("already clocked in since {since}")]
    AlreadyClockedIn { since: DateTime<Utc> },

    /// Clocking out, or taking a break, with no shift open.
    #[error("not clocked in")]
    NotClockedIn,

    /// Starting a break while one is already running.
    #[error("already on a break that started at {since}")]
    AlreadyOnBreak { since: DateTime<Utc> },

    /// Ending a break when none is running.
    #[error("not on a break")]
    NotOnBreak,

    /// Clocking out while a break is still open.
    #[error("still on a break that started at {since}")]
    OpenBreak { since: DateTime<Utc> },

    /// A local wall-clock time that never happened, because the clocks went forward over it.
    #[error("{time} did not happen on {date}: the clocks went forward over it")]
    ImpossibleLocalTime { date: NaiveDate, time: NaiveTime },

    /// The clock now reads earlier than when the shift or break began, so closing it would
    /// store an interval that ends before it starts. Usually a clock correction (NTP,
    /// suspend/resume) rather than anything the user did.
    #[error("the clock now reads earlier than {since}, when this started")]
    ClockWentBackwards { since: DateTime<Utc> },
}

/// Shorthand for results carrying [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
