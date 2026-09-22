# mhr

A modular human resource system, driven from the command line.

## The idea

`mhr` is built as a set of independent modules rather than one monolithic application. Each
functional area of HR work — registering people, and whatever follows — is a module in a
library crate, surfaced as a single subcommand:

```
mhr <module> [options]
```

Two structural decisions shape everything else:

**All logic lives in a library.** The `mhr` binary is a thin terminal front end that parses
arguments, prompts, and prints. Anything that could be reused by a different front end —
a web service, a scheduled job — belongs in the library, not the CLI.

**The database is an implementation detail.** Data is stored in a local SQLite file today,
but every module reaches it through a driver-agnostic connection layer. Moving to a database
server later is a matter of the connection URL and a set of migrations for that dialect,
rather than a rewrite of every query site.

## Status

Early. What exists so far is the foundation the rest will sit on:

- the library/binary split and the portable database layer
- versioned, embedded schema migrations
- the `users` table

The first functional module is user registration. `mhr register` will prompt for name,
surname, date of birth, personnel number, email address and phone number, and write a row to
the `users` table. The phone number is optional; every other field is required. The command
is currently a stub — the schema it writes into is in place, the prompt is not.

## Getting started

Requires a Rust toolchain (edition 2024). SQLite is bundled, so there is no system library to
install.

```bash
cargo build
cargo run -- db migrate    # create the database and apply the schema
cargo run -- db info       # show where the database lives and its migration state
```

## Configuration

The database location is resolved in one step:

| | |
|---|---|
| `MHR_DATABASE_URL` | Used verbatim when set. This is the switch that points `mhr` at a server, e.g. `postgres://mhr@db.internal/mhr`. |
| Default | `$XDG_DATA_HOME/mhr/mhr.db`, falling back to `~/.local/share/mhr/mhr.db`. |

Migrations are embedded in the binary and applied only by `mhr db migrate` — connecting never
migrates on its own, so a schema change is always a deliberate, visible step.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

The schema is covered by behavioural tests in `tests/schema.rs`, each against a throwaway
database in a temporary directory. Notes on the conventions and the sharper edges of the
SQLite/sqlx combination are in `CLAUDE.md`.
