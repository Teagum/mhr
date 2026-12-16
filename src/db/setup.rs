//! Bringing a database up to date: creating the schema in a new one, and updating one that
//! already holds data, after saving a copy of it.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use sqlx::migrate::Migrator;

use super::{Db, MIGRATOR};
use crate::error::{Error, Result};

/// What bringing a database up to date did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Nothing was pending.
    None,
    /// No migration had been applied before; the schema was created.
    Created,
    /// Pending migrations were applied. `backup` is `None` on a server.
    Updated { backup: Option<PathBuf> },
}

impl Db {
    /// Migrate, backing up a SQLite file that already has migrations applied.
    ///
    /// `now` names the backup. Without a backup nothing is migrated.
    pub async fn update(&self, now: DateTime<Utc>) -> Result<Update> {
        self.update_from(&MIGRATOR, now).await
    }

    /// Like [`Db::update`], but refuses with [`Error::PendingMigrations`] on a server, which
    /// other people may be using and mhr cannot back up.
    pub async fn make_ready(&self, now: DateTime<Utc>) -> Result<Update> {
        self.make_ready_from(&MIGRATOR, now).await
    }

    async fn make_ready_from(&self, migrator: &Migrator, now: DateTime<Utc>) -> Result<Update> {
        if !self.sqlite {
            let applied = self.applied_versions().await?;
            let count = migrator
                .iter()
                .filter(|m| !applied.contains(&m.version))
                .count();
            if count > 0 {
                return Err(Error::PendingMigrations { count });
            }
        }
        self.update_from(migrator, now).await
    }

    async fn update_from(&self, migrator: &Migrator, now: DateTime<Utc>) -> Result<Update> {
        let applied = self.applied_versions().await?;
        if migrator.iter().all(|m| applied.contains(&m.version)) {
            return Ok(Update::None);
        }
        if applied.is_empty() {
            migrator.run(&self.pool).await?;
            return Ok(Update::Created);
        }

        let backup = self.back_up(now).await?;
        match (migrator.run(&self.pool).await, backup) {
            (Ok(()), backup) => Ok(Update::Updated { backup }),
            (Err(source), Some(backup)) => Err(Error::UpdateFailed { backup, source }),
            (Err(source), None) => Err(source.into()),
        }
    }

    /// Copy a SQLite file to a new one next to it. `None` if there is no file to copy.
    async fn back_up(&self, now: DateTime<Utc>) -> Result<Option<PathBuf>> {
        if !self.sqlite {
            return Ok(None);
        }
        // Asked of SQLite rather than taken from the URL, which sqlx decodes and mhr does not.
        let file: String =
            sqlx::query_scalar("SELECT file FROM pragma_database_list WHERE name = 'main'")
                .fetch_one(&self.pool)
                .await?;
        if file.is_empty() {
            return Ok(None); // in memory
        }

        let path = backup_path(Path::new(&file), now);
        if let Err(e) = reserve(&path, Path::new(&file)) {
            let source = e.into();
            return Err(Error::Backup { path, source });
        }
        // Consistent even while another mhr is writing. SQLite fills the empty file.
        match sqlx::query("VACUUM INTO $1")
            .bind(path.to_string_lossy().into_owned())
            .execute(&self.pool)
            .await
        {
            Ok(_) => Ok(Some(path)),
            Err(source) => Err(Error::Backup { path, source }),
        }
    }
}

/// Create an empty `backup` that is as private as `database`, failing if the name is taken.
///
/// Left to itself SQLite would create the file readable by whoever the umask allows.
fn reserve(backup: &Path, database: &Path) -> io::Result<()> {
    let permissions = fs::metadata(database)?.permissions();
    File::create_new(backup)?.set_permissions(permissions)
}

/// `mhr.db` becomes `mhr-20261216T122033Z.db.bak` in the same folder.
fn backup_path(database: &Path, now: DateTime<Utc>) -> PathBuf {
    let mut name = database.file_stem().unwrap_or_default().to_os_string();
    name.push(now.format("-%Y%m%dT%H%M%SZ").to_string());
    if let Some(extension) = database.extension() {
        name.push(".");
        name.push(extension);
    }
    name.push(".bak");
    database.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const EXTRA: &str = "CREATE TABLE extra (id INTEGER PRIMARY KEY) STRICT;";

    fn now() -> DateTime<Utc> {
        "2026-12-16T12:20:33Z".parse().expect("valid time")
    }

    async fn connect(path: &Path) -> crate::Result<Db> {
        Db::connect(&format!("sqlite://{}?mode=rwc", path.display())).await
    }

    /// The path of an `mhr.db` that does not exist yet, in a folder whose name needs care.
    fn location() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("create temp dir");
        // SQLite reports the path with symlinks resolved, e.g. /private/var on macOS.
        let root = dir.path().canonicalize().expect("resolve temp dir");
        let folder = root.join("o'brien & co");
        fs::create_dir(&folder).expect("create folder");
        (dir, folder.join("mhr.db"))
    }

    async fn open() -> (TempDir, PathBuf, Db) {
        let (dir, path) = location();
        let db = connect(&path).await.expect("connect");
        (dir, path, db)
    }

    /// The real first migration followed by `second`.
    async fn migrator_with(second: &str) -> Migrator {
        let dir = tempfile::tempdir().expect("create temp dir");
        let initial = "0001_initial_schema.sql";
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("migrations")
                .join(initial),
            dir.path().join(initial),
        )
        .expect("copy the first migration");
        fs::write(dir.path().join("0002_test.sql"), second).expect("write the second");
        Migrator::new(dir.path()).await.expect("load migrations")
    }

    fn expected_backup(database: &Path) -> PathBuf {
        database.with_file_name("mhr-20261216T122033Z.db.bak")
    }

    fn files_beside(database: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(database.parent().expect("a folder"))
            .expect("read folder")
            .map(|e| e.expect("entry").file_name().into_string().expect("utf-8"))
            .collect();
        names.sort();
        names
    }

    async fn has_extra(db: &Db) -> bool {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sqlite_master WHERE name = 'extra'")
            .fetch_one(db.pool())
            .await
            .expect("read the schema")
            == 1
    }

    /// Everyone's name, with the start and end of each shift.
    async fn shifts(db: &Db) -> Vec<(String, String, Option<String>)> {
        sqlx::query_as(
            "SELECT u.given_name, t.started_at, t.ended_at \
             FROM users u JOIN time_entries t ON t.user_id = u.id",
        )
        .fetch_all(db.pool())
        .await
        .expect("read shifts")
    }

    #[tokio::test]
    async fn a_new_database_is_created_without_a_backup() {
        let (_dir, path, db) = open().await;

        assert_eq!(db.make_ready(now()).await.unwrap(), Update::Created);

        let status = db.migration_status().await.unwrap();
        assert!(status.iter().all(|m| m.applied), "{status:?}");
        assert_eq!(files_beside(&path), ["mhr.db"]);
    }

    #[tokio::test]
    async fn an_up_to_date_database_is_left_alone() {
        let (_dir, path, db) = open().await;
        db.make_ready(now()).await.unwrap();

        assert_eq!(db.make_ready(now()).await.unwrap(), Update::None);

        assert_eq!(files_beside(&path), ["mhr.db"]);
    }

    #[tokio::test]
    async fn an_update_backs_up_and_keeps_the_data() {
        let (_dir, path, db) = open().await;
        db.migrate().await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, given_name, family_name, date_of_birth, personnel_number, email) \
             VALUES (1, 'Max', 'Mustermann', '1990-05-17', 'P-0001', 'max@example.de')",
        )
        .execute(db.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO time_entries (user_id, started_at) VALUES (1, '2026-12-16T08:00:00Z')",
        )
        .execute(db.pool())
        .await
        .unwrap();

        let update = db.make_ready_from(&migrator_with(EXTRA).await, now()).await;

        let backup = expected_backup(&path);
        assert_eq!(
            update.unwrap(),
            Update::Updated {
                backup: Some(backup.clone())
            }
        );
        let saved = connect(&backup).await.unwrap();
        assert!(has_extra(&db).await);
        assert!(!has_extra(&saved).await);
        let open_shift = [("Max".to_string(), "2026-12-16T08:00:00Z".to_string(), None)];
        assert_eq!(shifts(&db).await, open_shift);
        assert_eq!(shifts(&saved).await, open_shift);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_backup_is_as_private_as_the_database() {
        use std::os::unix::fs::PermissionsExt;

        let (_dir, path, db) = open().await;
        db.migrate().await.unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        db.make_ready_from(&migrator_with(EXTRA).await, now())
            .await
            .unwrap();

        let mode = fs::metadata(expected_backup(&path))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    }

    #[tokio::test]
    async fn a_failed_backup_leaves_everything_alone() {
        let (_dir, path, db) = open().await;
        db.migrate().await.unwrap();
        let taken = expected_backup(&path);
        fs::write(&taken, "mine").unwrap();

        let result = db.make_ready_from(&migrator_with(EXTRA).await, now()).await;

        assert!(
            matches!(&result, Err(Error::Backup { path, .. }) if *path == taken),
            "{result:?}"
        );
        assert_eq!(fs::read_to_string(&taken).unwrap(), "mine");
        assert!(!has_extra(&db).await);
    }

    #[tokio::test]
    async fn a_failed_migration_names_the_backup() {
        let (_dir, path, db) = open().await;
        db.migrate().await.unwrap();
        let migrator = migrator_with("CREATE TABLE users (id INTEGER);").await;

        let error = db.make_ready_from(&migrator, now()).await.unwrap_err();

        let saved = expected_backup(&path);
        assert!(
            matches!(&error, Error::UpdateFailed { backup, .. } if *backup == saved),
            "{error:?}"
        );
        assert!(saved.exists());
        assert!(error.to_string().contains(saved.to_str().unwrap()));
    }

    #[tokio::test]
    async fn an_unreadable_file_is_an_error() {
        let (_dir, path) = location();
        fs::write(&path, [b'x'; 4096]).unwrap();

        let result = match connect(&path).await {
            Ok(db) => db.make_ready(now()).await,
            Err(e) => Err(e),
        };

        // `Error::Migration` would mean it was taken for a new database and migrated.
        assert!(matches!(result, Err(Error::Database(_))), "{result:?}");
        assert_eq!(fs::read(&path).unwrap(), [b'x'; 4096]);
    }

    #[tokio::test]
    async fn a_server_is_only_updated_on_request() {
        let (_dir, _path, mut db) = open().await;
        db.migrate().await.unwrap();
        db.sqlite = false;
        let migrator = migrator_with(EXTRA).await;

        let refused = db.make_ready_from(&migrator, now()).await;
        assert!(
            matches!(refused, Err(Error::PendingMigrations { count: 1 })),
            "{refused:?}"
        );
        assert!(!has_extra(&db).await);

        assert_eq!(
            db.update_from(&migrator, now()).await.unwrap(),
            Update::Updated { backup: None }
        );
        assert!(has_extra(&db).await);
    }
}
