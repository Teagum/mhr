# Automatic database setup and updates

## Why

Someone who installs mhr should be able to run `mhr register` straight away. Today every
command that uses data stops with "1 migration(s) still to apply" until they run
`mhr db migrate`, for a database that does not exist yet. Migrations stay as the mechanism;
users should not have to know about them.

## Behaviour

Every command that uses data first brings the database up to date:

| Database | What happens | What the user sees |
|---|---|---|
| Up to date | nothing | nothing |
| SQLite, no migration applied yet | schema is created, no backup | nothing |
| SQLite file, some migrations pending | backup, then migrate | one line naming the backup |
| Server, any migration pending | nothing is changed | today's error: run `mhr db migrate` |

- "New" means no migration has been applied, not that the file is missing: earlier versions
  leave an empty `mhr.db` behind when they stop with the error.
- The message goes to stderr, so piped output stays clean:
  `Updated the database. The previous version is saved as /…/mhr-20261216T122033Z.db.bak.`
- `mhr db migrate` stays, and makes the same backup of a SQLite file that already has
  migrations applied. On a server it migrates without one.
- `mhr db info` still only reports and never migrates.

## Backup

- Made with SQLite's `VACUUM INTO`, which gives a consistent copy even while another mhr is
  writing. It also refuses to overwrite an existing backup.
- Placed next to the database and named after it plus the UTC time. Never deleted by mhr.
- If the backup fails, mhr stops with an error and does not migrate.
- If a migration fails after the backup, the error names the backup file.

## Approaches considered

- **A. An explicit step in the library (chosen).** A function next to `Db::migrate` does the
  work and returns what it did; `ensure_migrated` in `src/main.rs` calls it and prints.
  `db info` stays read-only and it can be tested without the CLI. The cost: each new command
  that uses data must go through that check, as all do today.
- **B. Inside `Db::connect`.** No command could forget it, but `db info` would change data,
  and the rule that connecting never migrates would go.

## Non-goals

- Restoring a backup by command, or cleaning up old ones.
- Detecting a database written by a newer mhr than the one running.
- Backing up database servers.

## Also changes

- `README.md`: drop `mhr db migrate` from "Set up" and from "How do I update?", and mention
  the backups.
- `CLAUDE.md`: describe the new step; `Db::connect` still does not migrate.
- `Cargo.toml`: exclude `docs/` from the published package.
- `mhr-aur/packaging/arch/mhr.install` (separate repository): drop the migrate reminders.

## Tests

New database, empty leftover file, pending migration with data kept and backup readable,
up to date (no backup made), failed backup leaves the database unmigrated, server refused.
Only one migration exists, so the pending case needs a way to run with a test-only second
migration. How is left to the plan.
