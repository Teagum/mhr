# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`mhr` is a modular human resource system. Each functional area is one CLI subcommand
(`mhr <module>`) backed by a module in the library. `mhr register` and time tracking
(`clockin` / `clockout` / `break start` / `break end`) and work-time contracts
(`contract add` / `contract list`) work, as do weekly statistics (`stats`); `mhr db
migrate` / `db info` manage the schema.

There is no authentication. `Users::current()` stands in for it and returns the single
registered user, erroring rather than guessing if there are none or several. It is the only
place that decides who data is recorded for — keep it that way, so login is a local change.

## Commands

```bash
cargo build
cargo clippy --all-targets -- -D warnings    # expected to pass clean
cargo test                                   # unit tests + everything in tests/

cargo test --test schema                     # integration tests only
cargo test --test schema phone_is_optional   # a single integration test
cargo test --lib redacts_only_the_password   # a single unit test

cargo run -- db migrate    # apply pending migrations; only needed by hand for a server
cargo run -- db info       # resolved database target + migration state
cargo run -- register      # interactive; answers can be piped in for a quick check
cargo run -- clockin       # also: clockout, break start, break end, shift
cargo run -- clockin -t 08:15   # -t also works on `clockout`, `break start` / `break end`
cargo run -- contract add  # interactive, like register; also: contract list
cargo run -- stats         # this week; -w (default), --ago N; -m / -d not built yet
```

Point the CLI at a throwaway database instead of the real one:

```bash
MHR_DATABASE_URL="sqlite:///tmp/scratch.db?mode=rwc" cargo run -- db migrate
```

## Branching

- Implement every new feature on its own dedicated branch, never directly on `dev` or `main`.
- Once the feature is finished, commit it to `dev`.
- Then merge `dev` into `main` with a merge commit (`git merge --no-ff dev`), never a
  fast-forward or squash, so every feature stays visible in `main`'s history.

## Architecture

`src/lib.rs` is the whole application; `src/main.rs` is a thin clap front end that parses
arguments, prompts, and prints. Keep logic out of the binary.

`src/db/` is the only place that knows a concrete database exists. `Db` wraps sqlx's
runtime-generic `AnyPool`, so moving from the local SQLite file to a database server is a
change of connection URL plus a dialect-appropriate set of migrations — not a change to call
sites. Module code takes `Db` and runs queries on `db.pool()`.

`src/db/config.rs` resolves the URL: `MHR_DATABASE_URL` if set, otherwise
`sqlite://$XDG_DATA_HOME/mhr/mhr.db?mode=rwc`. The `?mode=rwc` is load-bearing — sqlx leaves
`create_if_missing` off, so the file is not created without it, and the directory above it is
created separately by `prepare_location`.

Migrations in `migrations/` are embedded at compile time via `sqlx::migrate!`. `Db::connect`
deliberately does *not* migrate. Commands that use data go through `ensure_migrated` in
`src/main.rs`, which calls `Db::make_ready` (`src/db/setup.rs`): it creates the schema in a
new SQLite database, backs up and updates one with migrations pending, and refuses on a
server. `mhr db migrate` calls `Db::update`, which does the same but also migrates a server,
without a backup. `mhr db info` never migrates.

"New" means no migration applied, not that the file is missing, and a new database gets no
backup. Otherwise: no backup, no migration. Backups are made with `VACUUM INTO` next to the
database, and mhr never deletes or overwrites one.

`src/users/` is the pattern for a module: domain types, a `validate` submodule of per-field
validators returning messages meant to be shown to a person, and a `Users` repository over
`Db::pool()`. Validation is the first line of defence and the CHECK constraints are the
backstop — `NewUser` has public fields, so the table is what makes invalid data impossible.

Prompting lives in `src/main.rs` but is generic over `BufRead`/`Write`, so the forms are
unit-tested against a `Cursor` rather than a terminal.

### Adding a module

Add `src/<module>/` shaped like `src/users/`, export it from `src/lib.rs`, and add one
variant to the `Command` enum in `src/main.rs`. Schema changes are a new numbered file in
`migrations/`. Every command that uses data, not only one that writes, calls
`ensure_migrated` first, before any prompting.

## Constraints that are easy to violate

**Writing queries**

- Use `$1`-style placeholders, never `?`. SQLite accepts both; Postgres only accepts `$N`, so
  `?` silently forfeits the portability the `Any` pool exists for.
- The `Any` driver carries only null, bool, i16/i32/i64, f32/f64, text and blob. There are no
  date, time or UUID types. Dates cross as ISO-8601 text and are converted in Rust.
- `sqlx::query` and friends take `&'static str` (the `SqlSafeStr` bound). A `format!`-built
  query will not compile; use a literal, or `QueryBuilder` for genuinely dynamic SQL.
- `AnyPool` is re-exported at the crate root (`sqlx::AnyPool`); `AnyPoolOptions` is under
  `sqlx::any`. Compile-time `query!` macros do not work with `Any`, so use runtime
  `query`/`query_as` with `#[derive(FromRow)]`. No `DATABASE_URL` is needed at build time.

**Writing migrations**

- A CHECK constraint that evaluates to NULL is *not* a violation in SQLite. Any check whose
  expression can yield NULL must use `IS` rather than `=`, or state `IS NULL OR ...`
  explicitly. This is why `CHECK (date_of_birth IS date(date_of_birth))` catches
  `'2000-13-45'` and the `=` form does not.
- One-argument `trim()` strips the space character only. Use the explicit whitespace set
  `char(32,9,10,13)` (space, tab, LF, CR), or tab- and newline-only values pass blank guards.
- `STRICT` does not reject an integer in a TEXT column — that converts losslessly to text. It
  does reject a BLOB there.
- sqlx checksums applied migrations, comments included. Once a migration has run against any
  database you care about, add a new file rather than editing it.
  `0001_initial_schema.sql` merges the three migrations that existed before the first
  release; once mhr is published, do not merge or edit migrations again.
- A CHECK cannot reference another table, and a trigger would not survive the move to
  Postgres, so cross-row ordering is checked by the repository on every write: shifts do not
  overlap, a break lies inside its shift and after the previous one, nothing closes before
  it opened. Each boundary is a `not_before` call that fails with `Error::TooEarly`, naming
  the `Boundary` crossed. Do not rely on "it holds by construction" for a new invariant —
  that was true of breaks only while every time was *now*, and `--time` quietly ended it.

## Schema conventions

- Tables are plural (`users`, not `user`) — `USER` is reserved in PostgreSQL.
- `given_name` / `family_name`, never "name"/"surname", which read differently in English and
  German.
- Required text must be non-empty *and* already trimmed, so whitespace normalisation stays an
  application-layer responsibility. Internal spaces are fine.
- Optional columns represent absence as `NULL` and only `NULL` — never `''` or whitespace,
  which the CHECK rejects. Reads are `Option<T>`; prompts map an empty answer to `None`.
- Open-ended intervals (a running shift, a running break) are a `started_at` plus a nullable
  `ended_at`, with a partial unique index — `UNIQUE(owner) WHERE ended_at IS NULL` — making
  "only one open at a time" a database rule. Both SQLite and Postgres support that form.
- A `Shift`'s totals (`elapsed`, `break_time`, `worked`) all take the moment to count up to
  and measure to the shift's own end when it has one, so a single call is correct for both a
  finished shift and one still running -- including a break that is running right now.
- Domain timestamps are supplied by the application so tests can control the clock;
  `created_at`/`updated_at` keep their SQL defaults as row bookkeeping. Store UTC, display
  local — the library never formats a time, the binary always does.
- `TooEarly` is phrased by the binary according to where the time came from: a typed
  `--time` is the person's mistake ("12:00 is before the break started at 12:30"), while
  *now* being too early means the system clock went backwards. `explain()` takes that flag.
- Turning a wall-clock time the user typed into an instant goes through
  `time::local_datetime`, never `and_utc()` or a bare `from_local_datetime().unwrap()`: one
  local hour a year happens twice and one never happens, and it returns a `Result` for
  exactly that reason.
- A typed time names no day, so the day comes from an anchor: today for `clockin`, otherwise
  the first occurrence at or after the start of the shift (`clockout`, `break start`) or the
  running break (`break end`), via `time::next_occurrence`. Anchor on the shift's start, not
  its last event, so a time typed inside an earlier break is refused as `TooEarly` instead of
  rolling over to the next day. Recording *now* against an anchor over a day old is refused
  — that is a shift left open, not one worked.
- Quantities that must be exact are integers in their smallest unit, never floats. Hours are
  centihours (`Centihours`, 38.5 h = `3850`): 65 % of 38.5 is 25.025, which a float holds as
  25.02499… and rounds to 25.02 instead of the contract's 25.03. Parse and display them
  without going through `f64`.
- A value derived from others on the same row (a contract's weekly hours) is still stored,
  so the record says what was agreed, but computed by the repository on insert — the `New*`
  type carries only the inputs — and pinned by a CHECK restating the formula. Change the Rust
  function and the CHECK together.
- Bases a derived value is computed from (full-time hours, full-time vacation) are
  snapshotted on each contract rather than read from a constant, so a later change of
  company standard does not reinterpret existing contracts.
- Contracts may overlap, so there is no uniqueness or overlap constraint, and "active" is
  not a column: it is `start_date <= day` and `end_date` NULL or `>= day`, both inclusive.
- **Vacation is provisional and will change.** `contracts::vacation_days` is
  `ceil(full_time_vacation_days × factor / 100)` for now, but real entitlement depends on
  conditions outside the contract. That is why the table checks only
  `vacation_days BETWEEN 0 AND full_time_vacation_days` and not the formula: SQLite cannot
  alter a CHECK, so a formula in the schema would turn the coming change into a table
  rebuild. Keep the rule in Rust until it is settled.
- Statistics (`src/stats/`) are pure functions over shifts and contracts the caller has
  read, taking `now` and the zone like everything else. A week is the local ISO week. A shift
  counts wholly on the local day it *started* and is never split, and one still running
  counts to now. A contract owes `weekly_hours × workdays in force / 5`, rounded half up in
  centihours. Means are per day worked, not per shift. Earliest and latest compare the local
  time of day, so a night shift's 06:00 clock-out is the earliest one.
- Timestamps are ISO-8601 UTC text with column defaults on insert. `updated_at` is set
  explicitly by the repository, not by a trigger, because a trigger would have to be rewritten
  as a `plpgsql` function on Postgres.
