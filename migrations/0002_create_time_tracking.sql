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
-- What the schema cannot express: that a break lies inside its shift. A CHECK cannot read
-- another table, and a trigger would not survive the move to Postgres unchanged. It holds by
-- construction instead -- a break can only be opened against the *open* shift, and a shift
-- refuses to close while one of its breaks is open -- and the repository tests pin it.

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
