-- Users of the mhr system.
--
-- Notes for the eventual move to a database server:
--   * Dates and timestamps are ISO-8601 TEXT. The sqlx `Any` driver carries no native
--     date/time types, so conversion happens in Rust (chrono::NaiveDate). A Postgres
--     variant of this file can use DATE / TIMESTAMPTZ instead.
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
