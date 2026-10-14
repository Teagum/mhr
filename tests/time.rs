//! Shifts and breaks against a real database.

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use mhr::time::TimeEntries;
use mhr::users::{NewUser, User, Users};
use mhr::{Boundary, Db, Error};
use tempfile::TempDir;

struct TestDb {
    db: Db,
    _dir: TempDir,
}

impl TestDb {
    async fn migrated() -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("mhr.db").display());
        let db = Db::connect(&url).await.expect("connect");
        db.migrate().await.expect("migrate");
        Self { db, _dir: dir }
    }

    /// Register a user; `n` keeps the unique columns apart.
    async fn with_user(&self, n: u32) -> User {
        Users::new(&self.db)
            .insert(&NewUser {
                given_name: format!("User{n}"),
                family_name: "Test".into(),
                date_of_birth: NaiveDate::from_ymd_opt(1990, 5, 17).unwrap(),
                personnel_number: format!("P-{n:04}"),
                email: format!("user{n}@example.de"),
                phone: None,
            })
            .await
            .expect("register")
    }
}

fn at(hour: u32, minute: u32) -> DateTime<Utc> {
    NaiveDate::from_ymd_opt(2026, 9, 22)
        .unwrap()
        .and_hms_opt(hour, minute, 0)
        .unwrap()
        .and_utc()
}

#[tokio::test]
async fn clocking_in_opens_a_shift() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);

    let entry = entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    assert_eq!(entry.user_id, user.id);
    assert_eq!(
        entry.started_at,
        at(8, 15),
        "the timestamp survives the text round trip"
    );
    assert!(entry.is_open());

    let open = entries.open_entry(&user).await.expect("query");
    assert_eq!(open.as_ref(), Some(&entry));
}

#[tokio::test]
async fn clocking_in_twice_is_refused_and_says_since_when() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");

    let err = entries
        .clock_in(&user, at(9, 0))
        .await
        .expect_err("already clocked in");

    match err {
        Error::AlreadyClockedIn { since } => assert_eq!(since, at(8, 15)),
        other => panic!("expected AlreadyClockedIn, got: {other}"),
    }
}

#[tokio::test]
async fn clocking_out_closes_the_shift_and_reports_the_time_worked() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");

    let shift = entries
        .clock_out(&user, at(17, 3))
        .await
        .expect("clock out");
    assert_eq!(shift.entry.ended_at, Some(at(17, 3)));
    assert_eq!(shift.worked(at(23, 59)), TimeDelta::minutes(528));
    assert_eq!(shift.break_time(at(23, 59)), TimeDelta::zero());
    assert_eq!(entries.open_entry(&user).await.expect("query"), None);
}

#[tokio::test]
async fn clocking_out_without_clocking_in_is_refused() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;

    let err = TimeEntries::new(&t.db)
        .clock_out(&user, at(17, 3))
        .await
        .expect_err("nothing is open");
    assert!(matches!(err, Error::NotClockedIn), "got: {err}");
}

#[tokio::test]
async fn breaks_are_subtracted_from_the_time_worked() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);

    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    entries
        .start_break(&user, at(10, 0))
        .await
        .expect("first break");
    entries.end_break(&user, at(10, 15)).await.expect("back");
    entries.start_break(&user, at(12, 30)).await.expect("lunch");
    entries.end_break(&user, at(13, 0)).await.expect("back");
    let shift = entries
        .clock_out(&user, at(17, 3))
        .await
        .expect("clock out");

    assert_eq!(shift.breaks.len(), 2, "a shift may have several breaks");
    assert_eq!(shift.break_time(at(23, 59)), TimeDelta::minutes(45));
    assert_eq!(shift.worked(at(23, 59)), TimeDelta::minutes(528 - 45));
    assert_eq!(shift.open_break(), None);
}

#[tokio::test]
async fn a_second_break_cannot_start_while_one_is_running() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    entries.start_break(&user, at(12, 30)).await.expect("break");

    let err = entries
        .start_break(&user, at(12, 45))
        .await
        .expect_err("already on a break");
    match err {
        Error::AlreadyOnBreak { since } => assert_eq!(since, at(12, 30)),
        other => panic!("expected AlreadyOnBreak, got: {other}"),
    }
}

#[tokio::test]
async fn clocking_out_is_refused_while_a_break_is_open() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    entries.start_break(&user, at(12, 30)).await.expect("break");

    let err = entries
        .clock_out(&user, at(17, 3))
        .await
        .expect_err("the break is still open");
    match err {
        Error::OpenBreak { since } => assert_eq!(since, at(12, 30)),
        other => panic!("expected OpenBreak, got: {other}"),
    }

    // The shift is untouched, so ending the break and retrying works.
    assert!(entries.open_entry(&user).await.expect("query").is_some());
    entries.end_break(&user, at(13, 0)).await.expect("back");
    let shift = entries
        .clock_out(&user, at(17, 3))
        .await
        .expect("clock out");
    assert_eq!(shift.worked(at(23, 59)), TimeDelta::minutes(528 - 30));
}

#[tokio::test]
async fn break_commands_need_an_open_shift() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);

    assert!(matches!(
        entries
            .start_break(&user, at(12, 30))
            .await
            .expect_err("not clocked in"),
        Error::NotClockedIn
    ));
    assert!(matches!(
        entries
            .end_break(&user, at(13, 0))
            .await
            .expect_err("not clocked in"),
        Error::NotClockedIn
    ));

    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    assert!(matches!(
        entries
            .end_break(&user, at(13, 0))
            .await
            .expect_err("no break running"),
        Error::NotOnBreak
    ));
}

#[tokio::test]
async fn a_new_shift_can_start_once_the_last_one_ended() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);

    entries.clock_in(&user, at(8, 0)).await.expect("morning");
    entries.clock_out(&user, at(12, 0)).await.expect("midday");
    let second = entries.clock_in(&user, at(13, 0)).await.expect("afternoon");

    assert!(second.is_open());
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM time_entries")
        .fetch_one(t.db.pool())
        .await
        .expect("count");
    assert_eq!(rows, 2);
}

#[tokio::test]
async fn two_users_can_be_clocked_in_at_the_same_time() {
    let t = TestDb::migrated().await;
    let (one, two) = (t.with_user(1).await, t.with_user(2).await);
    let entries = TimeEntries::new(&t.db);

    entries.clock_in(&one, at(8, 0)).await.expect("first user");
    entries.clock_in(&two, at(8, 5)).await.expect("second user");

    assert!(entries.open_entry(&one).await.expect("query").is_some());
    assert!(entries.open_entry(&two).await.expect("query").is_some());
}

/// Assert a write was refused as out of order, at the expected boundary.
fn assert_too_early(err: Error, at_: DateTime<Utc>, limit_: DateTime<Utc>, boundary_: Boundary) {
    match err {
        Error::TooEarly {
            at,
            limit,
            boundary,
        } => {
            assert_eq!((at, limit, boundary), (at_, limit_, boundary_));
        }
        other => panic!("expected TooEarly {{ {boundary_:?} }}, got: {other}"),
    }
}

#[tokio::test]
async fn a_break_can_be_backdated_within_its_shift() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");

    // Both ends given explicitly, as `break start -t` / `break end -t` would.
    let started = entries.start_break(&user, at(12, 0)).await.expect("start");
    let ended = entries.end_break(&user, at(12, 30)).await.expect("end");

    assert_eq!(started.started_at, at(12, 0));
    assert_eq!(ended.duration(), Some(TimeDelta::minutes(30)));
}

#[tokio::test]
async fn a_break_cannot_start_before_its_shift() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");

    let err = entries
        .start_break(&user, at(7, 0))
        .await
        .expect_err("before the shift");
    assert_too_early(err, at(7, 0), at(8, 15), Boundary::ShiftStarted);
}

#[tokio::test]
async fn breaks_cannot_overlap() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    entries
        .start_break(&user, at(10, 0))
        .await
        .expect("first break");
    entries.end_break(&user, at(10, 15)).await.expect("back");

    let err = entries
        .start_break(&user, at(10, 5))
        .await
        .expect_err("inside the first break");
    assert_too_early(err, at(10, 5), at(10, 15), Boundary::LastBreakEnded);

    // Back to back is not an overlap.
    entries
        .start_break(&user, at(10, 15))
        .await
        .expect("starting as the last one ended");
}

#[tokio::test]
async fn a_break_cannot_end_before_it_started() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    entries.start_break(&user, at(12, 30)).await.expect("break");

    let err = entries
        .end_break(&user, at(12, 0))
        .await
        .expect_err("ends before it starts");
    assert_too_early(err, at(12, 0), at(12, 30), Boundary::BreakStarted);
}

#[tokio::test]
async fn a_shift_cannot_end_before_it_started_or_before_its_last_break_ended() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");

    let err = entries
        .clock_out(&user, at(7, 0))
        .await
        .expect_err("before the shift");
    assert_too_early(err, at(7, 0), at(8, 15), Boundary::ShiftStarted);

    // A break recorded up to 13:00 means the shift cannot have ended at 12:45.
    entries.start_break(&user, at(12, 30)).await.expect("break");
    entries.end_break(&user, at(13, 0)).await.expect("back");
    let err = entries
        .clock_out(&user, at(12, 45))
        .await
        .expect_err("inside the break");
    assert_too_early(err, at(12, 45), at(13, 0), Boundary::LastBreakEnded);
}

#[tokio::test]
async fn shifts_cannot_overlap() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 0)).await.expect("morning");
    entries.clock_out(&user, at(12, 0)).await.expect("midday");

    // `clockin -t 11:00` after a shift that ran until 12:00.
    let err = entries
        .clock_in(&user, at(11, 0))
        .await
        .expect_err("inside the last shift");
    assert_too_early(err, at(11, 0), at(12, 0), Boundary::LastShiftEnded);

    entries
        .clock_in(&user, at(12, 0))
        .await
        .expect("back to back is not an overlap");
}

#[tokio::test]
async fn a_refused_time_writes_nothing() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&user, at(8, 15)).await.expect("clock in");
    entries.start_break(&user, at(12, 30)).await.expect("break");

    entries
        .end_break(&user, at(12, 0))
        .await
        .expect_err("refused");
    entries
        .clock_out(&user, at(7, 0))
        .await
        .expect_err("refused");

    let shift = entries
        .open_shift(&user)
        .await
        .expect("query")
        .expect("still open");
    assert!(shift.entry.is_open(), "the shift is untouched");
    assert!(shift.open_break().is_some(), "the break is untouched");
}

/// The repository checks these first for the sake of the message; the schema is what makes
/// them true. Raw SQL bypasses the repository to confirm the database stands on its own.
mod backstops {
    use super::*;

    async fn raw(db: &Db, sql: &'static str) -> String {
        sqlx::query(sql)
            .execute(db.pool())
            .await
            .expect_err("the database should refuse this")
            .to_string()
    }

    #[tokio::test]
    async fn a_second_open_shift_for_one_user_is_refused() {
        let t = TestDb::migrated().await;
        let user = t.with_user(1).await;
        TimeEntries::new(&t.db)
            .clock_in(&user, at(8, 15))
            .await
            .expect("clock in");

        let message = raw(
            &t.db,
            "INSERT INTO time_entries (user_id, started_at) VALUES (1, '2026-09-22T09:00:00Z')",
        )
        .await;
        assert!(message.contains("UNIQUE"), "got: {message}");
    }

    #[tokio::test]
    async fn a_second_open_break_in_one_shift_is_refused() {
        let t = TestDb::migrated().await;
        let user = t.with_user(1).await;
        let entries = TimeEntries::new(&t.db);
        entries.clock_in(&user, at(8, 15)).await.expect("clock in");
        entries.start_break(&user, at(12, 30)).await.expect("break");

        let message = raw(
            &t.db,
            "INSERT INTO breaks (time_entry_id, started_at) VALUES (1, '2026-09-22T12:45:00Z')",
        )
        .await;
        assert!(message.contains("UNIQUE"), "got: {message}");
    }

    #[tokio::test]
    async fn a_shift_cannot_end_before_it_starts() {
        let t = TestDb::migrated().await;
        t.with_user(1).await;

        let message = raw(
            &t.db,
            "INSERT INTO time_entries (user_id, started_at, ended_at) \
             VALUES (1, '2026-09-22T17:00:00Z', '2026-09-22T08:00:00Z')",
        )
        .await;
        assert!(message.contains("ended_at >= started_at"), "got: {message}");
    }

    #[tokio::test]
    async fn a_malformed_timestamp_is_refused() {
        let t = TestDb::migrated().await;
        t.with_user(1).await;

        for bad in [
            "INSERT INTO time_entries (user_id, started_at) VALUES (1, 'this morning')",
            "INSERT INTO time_entries (user_id, started_at) VALUES (1, '2026-09-22')",
            "INSERT INTO time_entries (user_id, started_at) VALUES (1, '2026-13-45T08:00:00Z')",
        ] {
            let message = raw(&t.db, bad).await;
            assert!(message.contains("started_at IS strftime"), "got: {message}");
        }
    }

    #[tokio::test]
    async fn an_entry_for_a_missing_user_is_refused() {
        let t = TestDb::migrated().await;

        let message = raw(
            &t.db,
            "INSERT INTO time_entries (user_id, started_at) VALUES (99, '2026-09-22T08:00:00Z')",
        )
        .await;
        assert!(message.contains("FOREIGN KEY"), "got: {message}");
    }
}
