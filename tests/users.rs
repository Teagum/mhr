//! The `users` repository against a real database.

use chrono::NaiveDate;
use mhr::users::{NewUser, Users};
use mhr::{Db, Error};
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
}

fn dob() -> NaiveDate {
    NaiveDate::from_ymd_opt(1990, 5, 17).unwrap()
}

fn max() -> NewUser {
    NewUser {
        given_name: "Max".into(),
        family_name: "Mustermann".into(),
        date_of_birth: dob(),
        personnel_number: "P-0001".into(),
        email: "max@example.de".into(),
        phone: Some("+49 30 123456".into()),
    }
}

#[tokio::test]
async fn insert_returns_the_stored_user() {
    let t = TestDb::migrated().await;
    let user = Users::new(&t.db).insert(&max()).await.expect("insert");

    assert_eq!(user.id, 1);
    assert_eq!(user.full_name(), "Max Mustermann");
    assert_eq!(
        user.date_of_birth,
        dob(),
        "the date survives the text round trip"
    );
    assert_eq!(user.phone.as_deref(), Some("+49 30 123456"));
    assert!(user.created_at.ends_with('Z'), "got {}", user.created_at);
    assert_eq!(user.updated_at, user.created_at);
}

#[tokio::test]
async fn a_user_without_a_phone_number_round_trips_as_none() {
    let t = TestDb::migrated().await;
    let users = Users::new(&t.db);

    let stored = users
        .insert(&NewUser {
            phone: None,
            ..max()
        })
        .await
        .expect("insert");
    assert_eq!(stored.phone, None);

    let found = users
        .find_by_personnel_number("P-0001")
        .await
        .expect("query")
        .expect("the user exists");
    assert_eq!(found, stored, "reading back gives the same user");
}

#[tokio::test]
async fn find_by_personnel_number_reports_absence() {
    let t = TestDb::migrated().await;
    let found = Users::new(&t.db)
        .find_by_personnel_number("P-9999")
        .await
        .expect("query");
    assert_eq!(found, None);
}

#[tokio::test]
async fn a_duplicate_personnel_number_is_named_in_the_error() {
    let t = TestDb::migrated().await;
    let users = Users::new(&t.db);
    users.insert(&max()).await.expect("first user");

    let err = users
        .insert(&NewUser {
            given_name: "Eva".into(),
            email: "eva@example.de".into(),
            ..max()
        })
        .await
        .expect_err("the personnel number is taken");

    assert_eq!(
        err.to_string(),
        "personnel number P-0001 is already registered",
        "the message should be showable as-is"
    );
    match err {
        Error::Conflict { field, value } => {
            assert_eq!(field, "personnel number");
            assert_eq!(value, "P-0001");
        }
        other => panic!("expected a conflict, got: {other}"),
    }
}

#[tokio::test]
async fn a_duplicate_email_is_caught_whatever_the_case() {
    let t = TestDb::migrated().await;
    let users = Users::new(&t.db);
    users.insert(&max()).await.expect("first user");

    let err = users
        .insert(&NewUser {
            personnel_number: "P-0002".into(),
            email: "MAX@Example.DE".into(),
            ..max()
        })
        .await
        .expect_err("the address is taken");

    match err {
        Error::Conflict { field, value } => {
            assert_eq!(field, "email address");
            assert_eq!(value, "MAX@Example.DE", "echoes what was entered");
        }
        other => panic!("expected a conflict, got: {other}"),
    }
}

#[tokio::test]
async fn schema_checks_still_backstop_a_hand_built_user() {
    let t = TestDb::migrated().await;

    // NewUser's fields are public, so validation can be bypassed. The table must not be.
    let err = Users::new(&t.db)
        .insert(&NewUser {
            given_name: "  ".into(),
            ..max()
        })
        .await
        .expect_err("the CHECK constraint should reject this");

    assert!(
        matches!(err, Error::Database(_)),
        "a constraint violation, not a conflict: {err}"
    );
    assert!(err.to_string().contains("given_name"), "got: {err}");
}

/// `Users::current()` is the stand-in for authentication: the current user is the only
/// registered user. These pin the behaviour a session lookup will have to preserve.
#[tokio::test]
async fn there_is_no_current_user_until_somebody_registers() {
    let t = TestDb::migrated().await;
    let err = Users::new(&t.db)
        .current()
        .await
        .expect_err("nobody is registered");

    assert!(matches!(err, Error::NoCurrentUser), "got: {err}");
    assert!(
        err.to_string().contains("mhr register"),
        "the message should say how to fix it: {err}"
    );
}

#[tokio::test]
async fn the_single_registered_user_is_the_current_one() {
    let t = TestDb::migrated().await;
    let users = Users::new(&t.db);
    let registered = users.insert(&max()).await.expect("register");

    assert_eq!(users.current().await.expect("current"), registered);
}

#[tokio::test]
async fn several_registered_users_is_an_error_rather_than_a_guess() {
    let t = TestDb::migrated().await;
    let users = Users::new(&t.db);
    users.insert(&max()).await.expect("first");
    users
        .insert(&NewUser {
            personnel_number: "P-0002".into(),
            email: "eva@example.de".into(),
            ..max()
        })
        .await
        .expect("second");

    let err = users.current().await.expect_err("ambiguous");
    assert!(matches!(err, Error::AmbiguousCurrentUser), "got: {err}");
}
