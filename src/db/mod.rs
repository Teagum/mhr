//! Database access for the whole application.
//!
//! Every module reaches the database through [`Db`], which wraps a driver-agnostic
//! [`AnyPool`]. Switching from the local SQLite file to a database server means changing the
//! connection URL (see [`config::resolve_url`]) and supplying migrations for that dialect --
//! no call site changes.
//!
//! Two consequences of staying driver-agnostic are worth knowing when adding queries:
//!
//! * Use `$1`-style placeholders. SQLite accepts them as well as Postgres, so the same SQL
//!   works on both; `?` would not.
//! * The `Any` driver carries only nulls, booleans, integers, floats, text and blobs. Dates
//!   and timestamps travel as ISO-8601 text and are converted in Rust.

pub mod config;

use std::collections::HashSet;

use sqlx::AnyPool;
use sqlx::any::AnyPoolOptions;
use sqlx::migrate::Migrator;

use crate::error::Result;

/// Migrations are embedded at compile time, so the binary carries its own schema.
static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whether a known migration has been applied to the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    pub version: i64,
    pub description: String,
    pub applied: bool,
}

/// A handle to the mhr database.
#[derive(Debug, Clone)]
pub struct Db {
    pool: AnyPool,
}

impl Db {
    /// Connect to `url`, creating the SQLite file and its directory if needed.
    ///
    /// Does not apply migrations; call [`Db::migrate`] for that.
    pub async fn connect(url: &str) -> Result<Self> {
        // `AnyPool` panics unless the compiled-in drivers were installed first. The
        // function guards itself with a `Once`, so calling it per connection is fine.
        sqlx::any::install_default_drivers();
        config::prepare_location(url)?;

        let mut options = AnyPoolOptions::new();
        if config::is_sqlite(url) {
            // SQLite serialises writers, so extra connections buy nothing and invite
            // `database is locked`. It is also what makes `sqlite://:memory:` usable,
            // since each new connection would otherwise get its own empty database.
            options = options.max_connections(1);
        }

        Ok(Self {
            pool: options.connect(url).await?,
        })
    }

    /// Connect to the configured database (see [`config::resolve_url`]).
    pub async fn connect_default() -> Result<Self> {
        Self::connect(&config::resolve_url()?).await
    }

    /// Apply every migration that has not run yet. Idempotent.
    pub async fn migrate(&self) -> Result<()> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// Every known migration and whether it has been applied, in version order.
    pub async fn migration_status(&self) -> Result<Vec<MigrationStatus>> {
        let applied = self.applied_versions().await?;
        Ok(MIGRATOR
            .iter()
            .map(|m| MigrationStatus {
                version: m.version,
                description: m.description.to_string(),
                applied: applied.contains(&m.version),
            })
            .collect())
    }

    /// Versions recorded as successfully applied.
    ///
    /// Read with plain SQL rather than sqlx's `Migrate` trait, whose method signatures move
    /// between releases. `_sqlx_migrations` is sqlx's own bookkeeping table.
    async fn applied_versions(&self) -> Result<HashSet<i64>> {
        let result =
            sqlx::query_scalar::<_, i64>("SELECT version FROM _sqlx_migrations WHERE success")
                .fetch_all(&self.pool)
                .await;
        match result {
            Ok(versions) => Ok(versions.into_iter().collect()),
            // The table only exists once something has been migrated.
            Err(sqlx::Error::Database(_)) => Ok(HashSet::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// The connection pool, for module repositories to run their queries on.
    pub fn pool(&self) -> &AnyPool {
        &self.pool
    }

    /// Close the pool, waiting for in-flight work to finish.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}
