//! Reading a week's shifts back for the statistics.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime, TimeDelta, Utc};
use mhr::Db;
use mhr::stats::Week;
use mhr::time::{TimeEntries, local_datetime};
use mhr::users::{NewUser, User, Users};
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

/// +02:00, as Berlin is in summer.
fn zone() -> FixedOffset {
    FixedOffset::east_opt(2 * 3600).unwrap()
}

/// Local wall-clock time at +02:00 on October `d` 2026, as a UTC instant.
fn local(d: u32, h: u32, m: u32) -> DateTime<Utc> {
    local_datetime(
        NaiveDate::from_ymd_opt(2026, 10, d).unwrap(),
        NaiveTime::from_hms_opt(h, m, 0).unwrap(),
        &zone(),
    )
    .unwrap()
}

/// Mon 19 to Sun 25 October 2026.
fn week() -> Week {
    Week::containing(NaiveDate::from_ymd_opt(2026, 10, 21).unwrap())
}

#[tokio::test]
async fn a_week_holds_the_shifts_that_started_in_it() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);

    // Sunday night before the week, running into Monday: belongs to the week before.
    entries.clock_in(&user, local(18, 22, 0)).await.unwrap();
    entries.clock_out(&user, local(19, 6, 0)).await.unwrap();
    // Exactly at Monday midnight: the first shift of the week.
    entries
        .clock_in(&user, local(19, 0, 0) + TimeDelta::hours(7))
        .await
        .unwrap();
    entries.start_break(&user, local(19, 12, 0)).await.unwrap();
    entries.end_break(&user, local(19, 12, 30)).await.unwrap();
    entries.clock_out(&user, local(19, 16, 0)).await.unwrap();
    // Sunday night at the end of the week, into the next Monday: still this week.
    entries.clock_in(&user, local(25, 22, 0)).await.unwrap();
    entries.clock_out(&user, local(26, 6, 0)).await.unwrap();
    // Next Monday, still running: the week after.
    entries.clock_in(&user, local(26, 9, 0)).await.unwrap();

    let (from, to) = week().bounds(&zone()).unwrap();
    let shifts = entries
        .shifts_started_between(&user, from, to)
        .await
        .unwrap();

    let starts: Vec<_> = shifts.iter().map(|s| s.entry.started_at).collect();
    assert_eq!(starts, [local(19, 7, 0), local(25, 22, 0)]);
    assert_eq!(shifts[0].breaks.len(), 1, "breaks come with their shift");
    assert_eq!(shifts[0].breaks[0].started_at, local(19, 12, 0));
    assert!(shifts[1].breaks.is_empty());
}

#[tokio::test]
async fn the_week_starts_inclusive_and_ends_exclusive() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let entries = TimeEntries::new(&t.db);
    let (from, to) = week().bounds(&zone()).unwrap();

    entries.clock_in(&user, from).await.unwrap();
    entries
        .clock_out(&user, from + TimeDelta::hours(1))
        .await
        .unwrap();
    entries.clock_in(&user, to).await.unwrap();

    let shifts = entries
        .shifts_started_between(&user, from, to)
        .await
        .unwrap();
    let starts: Vec<_> = shifts.iter().map(|s| s.entry.started_at).collect();
    assert_eq!(starts, [from]);
}

#[tokio::test]
async fn another_users_shifts_are_not_counted() {
    let t = TestDb::migrated().await;
    let mine = t.with_user(1).await;
    let theirs = t.with_user(2).await;
    let entries = TimeEntries::new(&t.db);
    entries.clock_in(&theirs, local(20, 8, 0)).await.unwrap();

    let (from, to) = week().bounds(&zone()).unwrap();
    let shifts = entries
        .shifts_started_between(&mine, from, to)
        .await
        .unwrap();
    assert!(shifts.is_empty());
}
