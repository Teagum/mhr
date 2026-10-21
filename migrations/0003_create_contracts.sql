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
