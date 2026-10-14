//! Where the database lives.
//!
//! This module is the seam between "mhr stores data locally in SQLite" and "mhr talks to a
//! database server". Nothing above it hardcodes a location or a driver.

use std::env;
use std::fs;
use std::path::PathBuf;

use crate::error::{Error, Result};

/// Overrides the default database location when set.
pub const DATABASE_URL_ENV: &str = "MHR_DATABASE_URL";

/// The database URL to connect to.
///
/// [`DATABASE_URL_ENV`] wins when set to a non-empty value; this is the single switch that
/// points mhr at a server later, e.g. `postgres://mhr@db.internal/mhr`. Otherwise a SQLite
/// file under the user's XDG data directory is used.
pub fn resolve_url() -> Result<String> {
    match env::var(DATABASE_URL_ENV) {
        Ok(url) if !url.trim().is_empty() => Ok(url),
        _ => {
            let path = default_sqlite_path()?;
            // `mode=rwc` is what creates the file: sqlx leaves `create_if_missing` off.
            Ok(format!("sqlite://{}?mode=rwc", path.display()))
        }
    }
}

/// Default path of the local SQLite database: `$XDG_DATA_HOME/mhr/mhr.db`.
pub fn default_sqlite_path() -> Result<PathBuf> {
    let base =
        match env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(v) => PathBuf::from(v),
            None => {
                let home = env::var_os("HOME").filter(|v| !v.is_empty()).ok_or_else(|| {
                Error::Config(format!(
                    "cannot locate a data directory: neither XDG_DATA_HOME nor HOME is set; \
                     set {DATABASE_URL_ENV} to choose the database explicitly"
                ))
            })?;
                PathBuf::from(home).join(".local").join("share")
            }
        };
    Ok(base.join("mhr").join("mhr.db"))
}

/// Whether `url` addresses SQLite.
pub fn is_sqlite(url: &str) -> bool {
    url.starts_with("sqlite:")
}

/// Create the directories a SQLite database file will live in.
///
/// `mode=rwc` creates the database *file* but not the directories above it. A no-op for
/// in-memory databases and for every other driver.
pub fn prepare_location(url: &str) -> Result<()> {
    let Some(path) = sqlite_file_path(url) else {
        return Ok(());
    };
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => fs::create_dir_all(parent)
            .map_err(|e| Error::Config(format!("cannot create {}: {e}", parent.display()))),
        _ => Ok(()),
    }
}

/// The filesystem path inside a SQLite URL, or `None` if there isn't one.
fn sqlite_file_path(url: &str) -> Option<PathBuf> {
    let rest = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))?;
    let rest = rest.split('?').next().unwrap_or(rest);
    if rest.is_empty() || rest == ":memory:" {
        return None;
    }
    Some(PathBuf::from(rest))
}

/// A form of `url` that is safe to print: any password is replaced with `***`.
pub fn redact_url(url: &str) -> String {
    // Only the authority section can carry credentials, and only before the first '/'.
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let (authority, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    let user = userinfo.split_once(':').map_or(userinfo, |(u, _)| u);
    format!("{scheme}://{user}:***@{host}{tail}")
}

/// A short human description of what `url` points at, for `mhr db info`.
pub fn describe(url: &str) -> String {
    match sqlite_file_path(url) {
        Some(path) => format!("SQLite file {}", path.display()),
        None if is_sqlite(url) => "SQLite (in-memory)".to_string(),
        None => redact_url(url),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn extracts_sqlite_path_ignoring_query_parameters() {
        assert_eq!(
            sqlite_file_path("sqlite:///var/lib/mhr/mhr.db?mode=rwc"),
            Some(PathBuf::from("/var/lib/mhr/mhr.db"))
        );
        assert_eq!(
            sqlite_file_path("sqlite:relative.db"),
            Some(PathBuf::from("relative.db"))
        );
    }

    #[test]
    fn in_memory_and_non_sqlite_urls_have_no_path() {
        assert_eq!(sqlite_file_path("sqlite://:memory:"), None);
        assert_eq!(sqlite_file_path("postgres://host/mhr"), None);
    }

    #[test]
    fn preparing_a_non_sqlite_location_is_a_no_op() {
        assert!(prepare_location("postgres://mhr@db.internal/mhr").is_ok());
        assert!(prepare_location("sqlite://:memory:").is_ok());
    }

    #[test]
    fn redacts_only_the_password() {
        assert_eq!(
            redact_url("postgres://mhr:s3cret@db.internal:5432/mhr"),
            "postgres://mhr:***@db.internal:5432/mhr"
        );
        assert_eq!(
            redact_url("postgres://db.internal/mhr"),
            "postgres://db.internal/mhr"
        );
        assert_eq!(redact_url("sqlite:///tmp/mhr.db"), "sqlite:///tmp/mhr.db");
    }

    #[test]
    fn describes_a_sqlite_file_by_path() {
        assert_eq!(
            describe("sqlite:///tmp/mhr.db?mode=rwc"),
            "SQLite file /tmp/mhr.db"
        );
    }

    #[test]
    fn default_path_follows_xdg_data_home() {
        // Guarded: this reads process-wide env, so it only checks the shape of the result.
        let path = default_sqlite_path().expect("HOME or XDG_DATA_HOME should be set");
        assert!(
            path.ends_with(Path::new("mhr/mhr.db")),
            "got {}",
            path.display()
        );
    }
}
