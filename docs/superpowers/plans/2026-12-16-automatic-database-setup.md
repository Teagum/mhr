# Automatic Database Setup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every command that uses data creates or updates a SQLite database by itself, backing up existing data before an update.

**Architecture:** A new `src/db/setup.rs` holds an explicit step on `Db` that inspects the database, backs it up with `VACUUM INTO` and migrates, returning what it did. `ensure_migrated` in `src/main.rs` calls it and prints. `Db::connect` still never migrates.

**Tech Stack:** Rust 2024, sqlx 0.9 (`Any` pool, SQLite), chrono, thiserror; tempfile in tests. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-16-automatic-database-setup-design.md`

## Global Constraints

- Work on branch `automatic-database-setup`. `cargo clippy --all-targets -- -D warnings` and `cargo test` pass before each commit.
- `$1` placeholders only. The library takes `now` as a parameter; only the binary reads the clock.
- "New" means no migration applied, not that the file is missing. A new database gets no backup and no message.
- No backup, no migration. mhr never deletes or overwrites a backup.
- Servers: pending migrations are refused automatically; `mhr db migrate` applies them without a backup.
- `mhr db info` never migrates.
- Do not add a real `0002` migration. Tests load a test-only one at runtime.
- End commit messages with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. An unreadable or locked database must give an error, not be taken for a new one. `applied_versions` treats *every* database error as "nothing applied" today, which would now skip the backup. (Task 1, `an_unreadable_file_is_an_error`)
2. A backup name already taken, e.g. two updates in one second: refuse, and leave both files alone. (Task 1, `a_failed_backup_leaves_everything_alone`)
3. Folder names with spaces or quotes: the backup still lands next to the database. (Task 1, all file tests use such a folder)
4. Updating in the middle of a shift: the open shift is still open afterwards. (Task 1, `an_update_backs_up_and_keeps_the_data`)
5. A first command other than `register`: say to register, not to migrate. (Task 2, `clockin_on_a_new_database_says_to_register`)

---

### Task 1: The setup step in the library

**Files:**
- Create: `src/db/setup.rs` (the step, its outcome type and unit tests)
- Modify: `src/db/mod.rs` (`mod setup; pub use setup::Update;`, a private `sqlite: bool` field on `Db` set in `connect`, `applied_versions`)
- Modify: `src/error.rs`

**Interfaces:**
- Produces:

```rust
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
    pub async fn update(&self, now: DateTime<Utc>) -> Result<Update>;
    /// Like `update`, but refuses with `Error::PendingMigrations` on a server.
    pub async fn make_ready(&self, now: DateTime<Utc>) -> Result<Update>;
}

// new variants of Error
#[error("{count} migration(s) still to apply")]
PendingMigrations { count: usize },
#[error("could not back up the database to {}, so it was not updated: {source}", path.display())]
Backup { path: PathBuf, source: sqlx::Error },
#[error("updating the database failed: {source}. The previous version is saved as {}", backup.display())]
UpdateFailed { backup: PathBuf, source: sqlx::migrate::MigrateError },
```

- `Db::migrate` and `Db::migration_status` keep their signatures; existing tests use them.

- [ ] **Step 1: Write the failing unit tests in `src/db/setup.rs`**

The public methods delegate to private `update_from(&self, migrator: &Migrator, now)` and `make_ready_from(&self, migrator: &Migrator, now)`, so tests can pass another migrator. Helpers:
- `open() -> (TempDir, PathBuf, Db)`: an `mhr.db` inside a folder named `o'brien & co`.
- `migrator_with(second: &str) -> Migrator`: copies `migrations/0001_initial_schema.sql` into a temp folder, writes `second` as `0002_test.sql`, loads it with `Migrator::new(path)`.
- `NOW` is `2026-12-16T12:20:33Z`; the expected backup is `mhr-20261216T122033Z.db.bak` next to the database.
- `EXTRA` is `CREATE TABLE extra (id INTEGER PRIMARY KEY) STRICT;`.

| Test | Arrange | Assert |
|---|---|---|
| `a_new_database_is_created_without_a_backup` | `open()` (connecting leaves an empty file), `make_ready` | `Update::Created`; every `migration_status` applied; the folder holds only `mhr.db` |
| `an_up_to_date_database_is_left_alone` | `make_ready` twice | second is `Update::None`; the folder holds only `mhr.db` |
| `an_update_backs_up_and_keeps_the_data` | `migrate()`, insert a user and a shift with `ended_at` NULL, `make_ready_from(EXTRA)` | `Update::Updated { backup: Some(expected) }`; `extra` exists in the database but not in the backup; both hold the same user and the shift, still open |
| `a_failed_backup_leaves_everything_alone` | `migrate()`, write `"mine"` to the expected backup path, `make_ready_from(EXTRA)` | `Err(Error::Backup { path, .. })` with that path; the file still reads `"mine"`; `extra` does not exist |
| `a_failed_migration_names_the_backup` | `migrate()`, `make_ready_from("CREATE TABLE users (id INTEGER);")` | `Err(Error::UpdateFailed { backup, .. })`; the backup exists; `to_string()` contains its path |
| `an_unreadable_file_is_an_error` | write 4096 bytes of `x` to `mhr.db`, then `Db::connect` and `make_ready` | one of the two returns `Err`; the file's bytes are unchanged |
| `a_server_is_only_updated_on_request` | migrated SQLite database with `sqlite` set to `false` by hand | `make_ready_from(EXTRA)` is `Err(Error::PendingMigrations { count: 1 })` and `extra` does not exist; then `update_from(EXTRA)` is `Update::Updated { backup: None }` |

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --lib db::setup`
Expected: compile errors for the missing `Update`, `update_from` and `make_ready_from`.

- [ ] **Step 3: Implement**

- `applied_versions`: on SQLite, first ask `SELECT count(*) FROM sqlite_master WHERE name = '_sqlx_migrations'`; zero means nothing applied, and any error from either query is returned. On a server, keep today's behaviour.
- Pending: versions in the given migrator that are not in `applied_versions`. `Created` when none is applied, on SQLite or a server.
- Back up only when `sqlite` is true and at least one migration is applied. Get the path from SQLite with `SELECT file FROM pragma_database_list WHERE name = 'main'` rather than by parsing the URL, since sqlx decodes URLs and mhr does not. An empty string means in-memory: no backup.
- Backup name: file stem, `-`, `now` as `%Y%m%dT%H%M%SZ`, the original extension, `.bak`.
- Copy with `VACUUM INTO $1`, binding the path. It fails if the target exists, which is what we want; do not remove anything on failure.

- [ ] **Step 4: Run the tests**

Run: `cargo test` and `cargo clippy --all-targets -- -D warnings`
Expected: all pass, no warnings.

- [ ] **Step 5: Commit**

```bash
git add src/db src/error.rs
git commit -m "Add a step that creates or updates the database, with a backup"
```

### Task 2: Use it in the commands

**Files:**
- Modify: `src/main.rs` (`ensure_migrated`, `run_db`)
- Create: `tests/cli.rs`

**Interfaces:**
- Consumes: `Db::make_ready`, `Db::update`, `mhr::db::Update`, `Error::PendingMigrations` from Task 1.
- Produces: `fn update_notice(update: &Update) -> Option<String>` in `src/main.rs`.

- [ ] **Step 1: Write the failing tests**

Unit test in `src/main.rs`, `only_an_update_with_a_backup_is_announced`: `None` for `Update::None`, `Update::Created` and `Updated { backup: None }`; for `Updated { backup: Some("/data/mhr-20261216T122033Z.db.bak") }` exactly:

```
Updated the database. The previous version is saved as /data/mhr-20261216T122033Z.db.bak.
```

`tests/cli.rs` runs `env!("CARGO_BIN_EXE_mhr")` with `std::process::Command` and `MHR_DATABASE_URL` set to a file in a temp folder:

| Test | Run | Assert |
|---|---|---|
| `register_works_on_a_new_database` | `register`, stdin `Max\nMustermann\n1990-05-17\nP-0001\nmax@example.de\n\n` | success; stdout contains `Registered Max Mustermann as #1`; stderr empty |
| `clockin_on_a_new_database_says_to_register` | `clockin` | failure; stderr contains ``run `mhr register` first`` and not `migrat` |
| `db_info_does_not_migrate` | `db info` twice | success; both outputs contain `pending 0001 initial schema` |
| `db_migrate_still_works_by_hand` | `db migrate` twice | first contains `applied 0001 initial schema`, second `Already up to date` |

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test --test cli`
Expected: the first two fail with "migration(s) still to apply"; the two `db` tests already pass and guard against regressions.

- [ ] **Step 3: Implement**

- `ensure_migrated(db: &Db, url: &str) -> anyhow::Result<()>` calls `db.make_ready(Utc::now())` and prints the notice with `eprintln!`. It turns `PendingMigrations { count }` into today's text: ``{describe(url)} has {count} migration(s) still to apply. Run `mhr db migrate` first.`` Update its doc comment.
- `run_db`'s `Migrate` arm calls `db.update(Utc::now())` instead of `db.migrate()`. Its stdout stays as it is; the notice goes to stderr.

- [ ] **Step 4: Run the tests**

Run: `cargo test` and `cargo clippy --all-targets -- -D warnings`
Expected: all pass, no warnings.

- [ ] **Step 5: Commit**

```bash
git add src/main.rs tests/cli.rs
git commit -m "Set up and update the database automatically"
```

### Task 3: Documentation and packaging

**Files:**
- Modify: `README.md`, `CLAUDE.md`, `Cargo.toml`

- [ ] **Step 1: README**

- "Set up": remove the `mhr db migrate` line.
- "How do I update?": ``Run `cargo install mhr-cli` again. If your data needs updating, mhr does it the next time you use it and saves a copy of the old file next to it first.``

- [ ] **Step 2: CLAUDE.md**

- Architecture: `Db::connect` still does not migrate; commands that use data go through `ensure_migrated`, which calls `Db::make_ready` (creates, or backs up and updates; refuses on a server). `mhr db migrate` calls `Db::update`.
- "Adding a module": every command that uses data, not only one that writes, calls `ensure_migrated` first.
- "Commands": note that `db migrate` is only needed by hand for a server.

- [ ] **Step 3: Cargo.toml**

`exclude = ["CLAUDE.md", "docs/"]`

- [ ] **Step 4: Verify**

Run: `cargo package --list --allow-dirty | grep -E '^(docs|CLAUDE|build.rs|migrations)'`
Expected: exactly `build.rs` and `migrations/0001_initial_schema.sql`.

- [ ] **Step 5: Commit**

```bash
git add README.md CLAUDE.md Cargo.toml
git commit -m "Document automatic database setup"
```

## With the next release, not in this plan

`mhr-aur/packaging/arch/mhr.install` still belongs to 0.1.1, which needs the migrate reminder. When the `PKGBUILD` moves to the first version with this feature, reduce `post_install` to the `mhr register` hint and remove `post_upgrade`.
