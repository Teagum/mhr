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

Early. Four modules work end to end:

- **`mhr register`** — prompts for first name, surname, date of birth, personnel number,
  email address and phone number, and writes a row to the `users` table. The phone number is
  optional; every other field is required. Each answer is checked as it is given, so a typo
  costs one line rather than the whole form.
- **`mhr clockin` / `mhr clockout`**, with `mhr break start` / `mhr break end` — records
  shifts and the breaks taken during them, and reports the time actually worked. If you
  forgot, `-t 08:15` records that time instead of now, on every one of them. Clocking in,
  it means today; otherwise it means the first 08:15 after the shift or break began, so a
  shift left running overnight is closed on the day it really ended (`clockout -t 17:00`).
  Times that would put shifts or breaks out of order are refused, and so is recording *now*
  against a shift or break that began more than a day ago.
  **`mhr shift`** shows the shift in progress: when it started, the breaks so far, and how
  long you have been on it.
- **`mhr contract add` / `mhr contract list`** — records work-time contracts: start date,
  optional end date, and a part-time factor in percent of full time (38.5 hours a week by
  default). The weekly hours follow from the factor, rounded half up to the hundredth — 65 %
  is 25.03 h — and so does the vacation, provisionally rounded up to whole days. A person may
  hold several contracts at once; `list` marks those in force today and totals their hours.
- **`mhr stats`** — how a week went: time worked against what the contracts owe, mean
  worked and break time per day worked, and the earliest and latest clock-in and clock-out.
  A contract in force for only part of the week owes its share of the workdays (three
  fifths if it starts on a Wednesday). A shift counts in the week it started, and one still
  running counts up to now. `--ago 1` shows last week. `-w` is the default scope; `-m`
  (monthly) and `-d` (daily) are reserved but not built yet.

Underneath them sit the library/binary split, the portable database layer, versioned embedded
migrations, and the `users`, `time_entries`, `breaks` and `contracts` tables.

There is no login yet. mhr assumes **one registered user** and records everything against
them; if a second person is registered, the commands stop rather than guess. That assumption
lives in exactly one function, so adding authentication later is a local change.

## Getting started

Requires a Rust toolchain (edition 2024). SQLite is bundled, so there is no system library to
install.

```bash
cargo build
cargo run -- db migrate    # create the database and apply the schema
cargo run -- register      # register a person
cargo run -- clockin       # start a shift (or `-t 08:15` if you forgot earlier)
cargo run -- break start   # ...and pause it
cargo run -- break end
cargo run -- shift         # where the current shift stands
cargo run -- clockout      # Worked 7h 15m (45m break).
cargo run -- contract add  # record a work-time contract
cargo run -- contract list # every contract, those in force today marked
cargo run -- stats         # this week against the contracts (`--ago 1`: last week)
cargo run -- db info       # show where the database lives and its migration state
```

Dates may be entered as `1990-05-17` or `17.05.1990`; both are stored in ISO form. Leave the
phone number blank if there isn't one. `--time` takes a 24-hour `HH:MM` in your local
timezone and only accepts a time that has already passed.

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
