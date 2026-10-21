//! Contracts against a real database.

use chrono::NaiveDate;
use mhr::Db;
use mhr::contracts::{Centihours, Contracts, FULL_TIME_HOURS, NewContract};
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

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn terms(start: NaiveDate, end: Option<NaiveDate>, factor: u8) -> NewContract {
    NewContract {
        start_date: start,
        end_date: end,
        factor,
        full_time_hours: FULL_TIME_HOURS,
        full_time_vacation_days: 30,
    }
}

#[tokio::test]
async fn insert_works_out_the_hours_and_vacation() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;

    let contract = Contracts::new(&t.db)
        .insert(&user, &terms(day(2026, 11, 1), None, 65))
        .await
        .expect("insert");

    assert_eq!(contract.user_id, user.id);
    assert_eq!(contract.start_date, day(2026, 11, 1));
    assert_eq!(contract.end_date, None);
    assert_eq!(contract.factor, 65);
    assert_eq!(contract.full_time_hours, Centihours(3850));
    assert_eq!(
        contract.weekly_hours,
        Centihours(2503),
        "25.025 rounds to 25.03"
    );
    assert_eq!(contract.full_time_vacation_days, 30);
    assert_eq!(contract.vacation_days, 20, "19.5 rounds up to 20");
    assert!(!contract.created_at.is_empty());
}

#[tokio::test]
async fn a_users_contracts_are_listed_earliest_first() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let contracts = Contracts::new(&t.db);

    for start in [day(2026, 7, 1), day(2025, 1, 1), day(2026, 1, 1)] {
        contracts
            .insert(&user, &terms(start, None, 50))
            .await
            .expect("insert");
    }

    let starts: Vec<_> = contracts
        .for_user(&user)
        .await
        .expect("list")
        .iter()
        .map(|c| c.start_date)
        .collect();
    assert_eq!(starts, [day(2025, 1, 1), day(2026, 1, 1), day(2026, 7, 1)]);
}

#[tokio::test]
async fn overlapping_contracts_are_active_together() {
    let t = TestDb::migrated().await;
    let user = t.with_user(1).await;
    let contracts = Contracts::new(&t.db);

    let expired = contracts
        .insert(&user, &terms(day(2025, 1, 1), Some(day(2025, 12, 31)), 100))
        .await
        .expect("insert");
    let main = contracts
        .insert(&user, &terms(day(2026, 1, 1), None, 65))
        .await
        .expect("insert");
    let side = contracts
        .insert(&user, &terms(day(2026, 9, 1), Some(day(2026, 12, 31)), 20))
        .await
        .expect("insert");
    let future = contracts
        .insert(&user, &terms(day(2027, 1, 1), None, 35))
        .await
        .expect("insert");

    let ids = |list: Vec<mhr::contracts::Contract>| list.iter().map(|c| c.id).collect::<Vec<_>>();
    let active_on = async |on| ids(contracts.active_on(&user, on).await.expect("query"));

    assert_eq!(active_on(day(2026, 10, 21)).await, [main.id, side.id]);
    // Both ends are inclusive.
    assert_eq!(active_on(day(2025, 12, 31)).await, [expired.id]);
    assert_eq!(active_on(day(2026, 12, 31)).await, [main.id, side.id]);
    assert_eq!(active_on(day(2027, 1, 1)).await, [main.id, future.id]);
    assert!(active_on(day(2024, 6, 1)).await.is_empty());

    // The SQL filter and the domain method agree.
    for c in contracts.for_user(&user).await.expect("list") {
        assert_eq!(
            c.is_active_on(day(2026, 10, 21)),
            [main.id, side.id].contains(&c.id),
            "contract #{}",
            c.id
        );
    }
}

#[tokio::test]
async fn one_users_contracts_are_not_anothers() {
    let t = TestDb::migrated().await;
    let first = t.with_user(1).await;
    let second = t.with_user(2).await;
    let contracts = Contracts::new(&t.db);

    contracts
        .insert(&first, &terms(day(2026, 1, 1), None, 100))
        .await
        .expect("insert");

    assert!(contracts.for_user(&second).await.expect("list").is_empty());
    assert!(
        contracts
            .active_on(&second, day(2026, 6, 1))
            .await
            .expect("query")
            .is_empty()
    );
}
