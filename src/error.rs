//! The library's error type.

use std::fmt;
use std::path::PathBuf;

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

    /// The database is a server with migrations pending, which mhr does not apply unasked.
    #[error("{count} migration(s) still to apply")]
    PendingMigrations { count: usize },

    /// The copy made before an update failed, so the update was not attempted.
    #[error("could not back up the database to {}, so it was not updated: {source}", path.display())]
    Backup { path: PathBuf, source: sqlx::Error },

    /// An update failed after the database had been backed up.
    #[error(
        "updating the database failed: {source}. The previous version is saved as {}",
        backup.display()
    )]
    UpdateFailed {
        backup: PathBuf,
        source: sqlx::migrate::MigrateError,
    },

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

    /// A time falls before a moment it has to follow, so recording it would put an interval
    /// out of order: ending before it began, a break outside its shift, or two shifts or two
    /// breaks overlapping. The time is either one somebody typed with `--time` or the system
    /// clock having been corrected backwards; the front end knows which, and says so.
    #[error("{at} is before {boundary} at {limit}")]
    TooEarly {
        at: DateTime<Utc>,
        limit: DateTime<Utc>,
        boundary: Boundary,
    },
}

/// The moment a recorded time was found to precede. See [`Error::TooEarly`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    /// Closing a shift, or opening a break in it, before the shift began.
    ShiftStarted,
    /// Ending a break before it began.
    BreakStarted,
    /// Starting a break, or ending the shift, before the previous break ended.
    LastBreakEnded,
    /// Starting a shift before the previous one ended.
    LastShiftEnded,
}

impl fmt::Display for Boundary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Boundary::ShiftStarted => "the shift started",
            Boundary::BreakStarted => "the break started",
            Boundary::LastBreakEnded => "the last break ended",
            Boundary::LastShiftEnded => "the last shift ended",
        })
    }
}

/// Shorthand for results carrying [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
