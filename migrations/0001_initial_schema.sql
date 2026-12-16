-- The mhr schema: users, time tracking (time_entries, breaks) and work-time contracts.
--
-- Notes for the eventual move to a database server:
--   * Dates and timestamps are ISO-8601 TEXT. The sqlx `Any` driver carries no native
--     date/time types, so conversion happens in Rust (chrono). A Postgres variant of this
--     file can use DATE / TIMESTAMPTZ instead.
--   * STRICT is SQLite-specific; drop it in the Postgres variant, which is strictly
--     typed already.
--   * `users`, not `user`: USER is a reserved word in PostgreSQL.
--
-- char(32,9,10,13) is the whitespace set: space, tab, LF, CR. It has to be spelled out
-- because SQLite's one-argument trim() strips the space character *only*, which would let
-- a tab- or newline-only value sail straight through a `length(trim(x)) > 0` guard.

CREATE TABLE users (
    id               INTEGER PRIMARY KEY,

    given_name       TEXT NOT NULL,
    family_name      TEXT NOT NULL,
    date_of_birth    TEXT NOT NULL,   -- 'YYYY-MM-DD'
    personnel_number TEXT NOT NULL,   -- internal Personalnummer
    email            TEXT NOT NULL,
    phone            TEXT,            -- optional

    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),

    -- Required text must be non-empty and already trimmed. Demanding that a value equal
    -- its own trim rejects ' Max ' as well as '   ', which keeps whitespace normalisation
    -- an application-layer responsibility instead of letting strays into the table.
    -- Internal spaces are untouched, so 'Anna Maria' and 'van der Berg' are fine.
    CHECK (given_name       <> '' AND given_name       IS trim(given_name,       char(32,9,10,13))),
    CHECK (family_name      <> '' AND family_name      IS trim(family_name,      char(32,9,10,13))),
    CHECK (personnel_number <> '' AND personnel_number IS trim(personnel_number, char(32,9,10,13))),

    -- Phone is optional, so absence is NULL and only NULL -- never '' or '   '. The
    -- `IS NULL OR` is spelled out rather than left to SQLite's rule that a CHECK
    -- evaluating to NULL passes: relying on that is how the date check below went wrong
    -- once already, and it reads as an oversight rather than a decision.
    CHECK (phone IS NULL OR (phone <> '' AND phone IS trim(phone, char(32,9,10,13)))),

    -- `IS`, not `=`: date() yields NULL for an unparseable date, and a CHECK that
    -- evaluates to NULL is *not* a violation in SQLite, so '=' would let '2000-13-45'
    -- straight through. `IS` compares NULL-safely. Because date() also normalises what
    -- it accepts, the round trip additionally pins the format to zero-padded
    -- YYYY-MM-DD and rejects impossible days such as '2001-02-30'.
    CHECK (date_of_birth IS date(date_of_birth)),

    -- A shape check, not RFC 5322: real validation belongs in the application layer where
    -- it can produce a decent error message. This only stops obvious nonsense reaching the
    -- table by another route. The GLOB rules out whitespace anywhere in the address, which
    -- the LIKE pattern alone would happily accept at either end.
    CHECK (email LIKE '_%@_%._%' AND email NOT GLOB '*[' || char(32,9,10,13) || ']*')
) STRICT;

CREATE UNIQUE INDEX users_personnel_number_key ON users (personnel_number);

-- Case-insensitive uniqueness via an expression index; Postgres supports the same form.
CREATE UNIQUE INDEX users_email_key ON users (lower(email));

-- Time tracking: one row per shift, and one row per break within a shift.
--
-- `mhr clockin` inserts a time_entries row with ended_at NULL; `mhr clockout` fills it in.
-- `mhr break start` / `mhr break end` do the same for a breaks row. Both tables have the
-- same interval shape, and both use a partial unique index to make "you cannot start a
-- second one while the first is open" a database rule rather than a convention. Postgres
-- supports the same form of index.
--
-- started_at/ended_at are supplied by the application rather than defaulted in SQL, so the
-- clock can be controlled in tests -- the same reason validation takes `today` as a
-- parameter. created_at/updated_at keep the SQL defaults as row bookkeeping.
--
-- What the schema cannot express: that shifts do not overlap, and that a break lies inside
-- its shift and after the previous break. A CHECK cannot read another row or table, and a
-- trigger would not survive the move to Postgres unchanged. The repository checks these on
-- every write instead, and its tests pin them.

CREATE TABLE time_entries (
    id         INTEGER PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,

    started_at TEXT NOT NULL,   -- ISO-8601 UTC seconds, '2026-09-22T08:15:00Z'
    ended_at   TEXT,            -- NULL while clocked in

    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),

    -- `IS`, not `=`: strftime() yields NULL for an unparseable timestamp, and a CHECK that
    -- evaluates to NULL is not a violation in SQLite. Same trap as users.date_of_birth.
    CHECK (started_at IS strftime('%Y-%m-%dT%H:%M:%SZ', started_at)),
    CHECK (ended_at IS NULL OR ended_at IS strftime('%Y-%m-%dT%H:%M:%SZ', ended_at)),

    -- Lexical comparison is chronological here because the format is fixed-width UTC.
    CHECK (ended_at IS NULL OR ended_at >= started_at)
) STRICT;

-- The constraint that makes a double clock-in impossible rather than merely unlikely.
CREATE UNIQUE INDEX time_entries_one_open_per_user
    ON time_entries (user_id) WHERE ended_at IS NULL;

CREATE INDEX time_entries_user_started_idx ON time_entries (user_id, started_at);

CREATE TABLE breaks (
    id            INTEGER PRIMARY KEY,
    time_entry_id INTEGER NOT NULL REFERENCES time_entries(id) ON DELETE CASCADE,

    started_at    TEXT NOT NULL,
    ended_at      TEXT,         -- NULL while on the break

    created_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),

    CHECK (started_at IS strftime('%Y-%m-%dT%H:%M:%SZ', started_at)),
    CHECK (ended_at IS NULL OR ended_at IS strftime('%Y-%m-%dT%H:%M:%SZ', ended_at)),
    CHECK (ended_at IS NULL OR ended_at >= started_at)
) STRICT;

-- A shift may have several breaks, but only one open at a time.
CREATE UNIQUE INDEX breaks_one_open_per_entry
    ON breaks (time_entry_id) WHERE ended_at IS NULL;

CREATE INDEX breaks_time_entry_idx ON breaks (time_entry_id, started_at);

-- Work-time contracts: one row per contract, any number per user.
--
-- Contracts may overlap -- the same person can hold two at once -- so there is deliberately
-- no uniqueness or overlap constraint. Whether a contract is active is not stored either: it
-- follows from the dates and the day asked about, and a stored flag would go stale at
-- midnight on the end date.
--
-- Hours are INTEGER hundredths of an hour ("centihours"): 38.5 h is 3850. The `Any` driver
-- has no DECIMAL, and a float cannot hold the values exactly -- 25.025 is 25.02499... in
-- binary, so float rounding turns 65 % of 38.5 h into 25.02 instead of 25.03. In integers,
-- (3850 * 65 + 50) / 100 = 2503 is exact. Integer division truncates in both SQLite and
-- Postgres, so the same CHECK holds on either.
--
-- The full-time base (hours and vacation) is snapshotted on each contract rather than kept as
-- a constant, so changing the company standard later does not reinterpret old contracts.
--
-- Weekly hours are derived from the factor and the CHECK insists on it. Vacation is derived
-- too, but its rule (round up base * factor) is provisional: real entitlement depends on
-- conditions outside the contract. The table therefore checks only its range, so replacing
-- the rule is a code change rather than a table rebuild -- SQLite cannot alter a CHECK.
--
-- ON DELETE RESTRICT, unlike time_entries: a contract is an employment record, and deleting
-- a person should not silently take their contracts with them.

CREATE TABLE contracts (
    id                      INTEGER PRIMARY KEY,
    user_id                 INTEGER NOT NULL REFERENCES users(id) ON DELETE RESTRICT,

    start_date              TEXT NOT NULL,      -- 'YYYY-MM-DD', inclusive
    end_date                TEXT,               -- inclusive; NULL while open-ended

    factor                  INTEGER NOT NULL,   -- percent of full time
    full_time_centihours    INTEGER NOT NULL DEFAULT 3850,
    weekly_centihours       INTEGER NOT NULL,
    full_time_vacation_days INTEGER NOT NULL,   -- per year
    vacation_days           INTEGER NOT NULL,   -- per year

    created_at              TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at              TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),

    -- `IS`, not `=`: date() yields NULL for an unparseable date, and a CHECK that evaluates
    -- to NULL is not a violation in SQLite. Same trap as users.date_of_birth.
    CHECK (start_date IS date(start_date)),
    CHECK (end_date IS NULL OR end_date IS date(end_date)),

    -- Lexical comparison is chronological because the format is fixed-width.
    CHECK (end_date IS NULL OR end_date >= start_date),

    CHECK (factor BETWEEN 1 AND 100),
    CHECK (full_time_centihours > 0),

    -- Rounded half up to the hundredth. Every operand is NOT NULL, so `=` cannot yield NULL.
    CHECK (weekly_centihours = (full_time_centihours * factor + 50) / 100),

    CHECK (full_time_vacation_days >= 0),
    CHECK (vacation_days BETWEEN 0 AND full_time_vacation_days)
) STRICT;

CREATE INDEX contracts_user_start_idx ON contracts (user_id, start_date);
