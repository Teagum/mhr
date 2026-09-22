//! The library's error type.

/// Anything that can go wrong inside the mhr library.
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
}

/// Shorthand for results carrying [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
