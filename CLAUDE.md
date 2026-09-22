# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

`mhr` is a modular human resource system. Each functional area is one CLI subcommand
(`mhr <module>`) backed by a module in the library. Only the database foundation and the
`users` schema exist so far; `mhr register` is a stub.

## Commands

```bash
cargo build
cargo clippy --all-targets -- -D warnings    # expected to pass clean
cargo test                                   # unit tests + tests/schema.rs

cargo test --test schema                     # integration tests only
cargo test --test schema phone_is_optional   # a single integration test
cargo test --lib redacts_only_the_password   # a single unit test

cargo run -- db migrate    # apply pending migrations
cargo run -- db info       # resolved database target + migration state
```

Point the CLI at a throwaway database instead of the real one:

```bash
MHR_DATABASE_URL="sqlite:///tmp/scratch.db?mode=rwc" cargo run -- db migrate
```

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
deliberately does *not* auto-migrate; `mhr db migrate` is an explicit step.

### Adding a module

Add `src/<module>/` with domain types and a repository over `Db::pool()`, export it from
`src/lib.rs`, and add one variant to the `Command` enum in `src/main.rs`. Schema changes are
a new numbered file in `migrations/`.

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
- sqlx checksums applied migrations. Once a migration has run against any database you care
  about, add a new file rather than editing it.

## Schema conventions

- Tables are plural (`users`, not `user`) — `USER` is reserved in PostgreSQL.
- `given_name` / `family_name`, never "name"/"surname", which read differently in English and
  German.
- Required text must be non-empty *and* already trimmed, so whitespace normalisation stays an
  application-layer responsibility. Internal spaces are fine.
- Optional columns represent absence as `NULL` and only `NULL` — never `''` or whitespace,
  which the CHECK rejects. Reads are `Option<T>`; prompts map an empty answer to `None`.
- Timestamps are ISO-8601 UTC text with column defaults on insert. `updated_at` is set
  explicitly by the repository, not by a trigger, because a trigger would have to be rewritten
  as a `plpgsql` function on Postgres.
