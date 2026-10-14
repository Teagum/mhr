//! Behaviour of the `users` schema.
//!
//! Every statement here uses `$N` placeholders, so the suite doubles as a check that the
//! portable parameter syntax really works through the driver-agnostic `Any` pool.

use mhr::Db;
use sqlx::Row;
use tempfile::TempDir;

/// A migrated database in a temporary directory, deleted when the test ends.
struct TestDb {
    db: Db,
    _dir: TempDir,
}

impl TestDb {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        let url = format!("sqlite://{}?mode=rwc", dir.path().join("mhr.db").display());
        let db = Db::connect(&url).await.expect("connect");
        Self { db, _dir: dir }
    }

    async fn migrated() -> Self {
        let this = Self::new().await;
        this.db.migrate().await.expect("migrate");
        this
    }
}

const INSERT_USER: &str = "INSERT INTO users \
     (given_name, family_name, date_of_birth, personnel_number, email, phone) \
     VALUES ($1, $2, $3, $4, $5, $6)";

/// A valid row, so each test can vary just the field it is about.
struct NewUser<'a> {
    given_name: &'a str,
    family_name: &'a str,
    date_of_birth: &'a str,
    personnel_number: &'a str,
    email: &'a str,
    phone: Option<&'a str>,
}

impl Default for NewUser<'_> {
    fn default() -> Self {
        Self {
            given_name: "Max",
            family_name: "Mustermann",
            date_of_birth: "1990-05-17",
            personnel_number: "P-0001",
            email: "max.mustermann@example.de",
            phone: Some("+49 30 123456"),
        }
    }
}

async fn insert(db: &Db, user: NewUser<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(INSERT_USER)
        .bind(user.given_name)
        .bind(user.family_name)
        .bind(user.date_of_birth)
        .bind(user.personnel_number)
        .bind(user.email)
        .bind(user.phone)
        .execute(db.pool())
        .await
        .map(|_| ())
}

/// Assert the insert failed *for the stated reason*, so a test cannot pass by tripping a
/// different constraint than the one it is about.
fn assert_rejected(result: Result<(), sqlx::Error>, because: &str) {
    let err = result.expect_err("insert should have been rejected");
    let message = err.to_string();
    assert!(
        message.contains(because),
        "expected rejection mentioning {because:?}, got: {message}"
    );
}

#[tokio::test]
async fn migrate_creates_the_schema_and_is_idempotent() {
    let t = TestDb::new().await;

    let before = t.db.migration_status().await.expect("status");
    assert!(!before.is_empty(), "there should be migrations to run");
    assert!(before.iter().all(|m| !m.applied), "nothing applied yet");

    t.db.migrate().await.expect("first migrate");
    t.db.migrate().await.expect("second migrate is a no-op");

    let after = t.db.migration_status().await.expect("status");
    assert!(
        after.iter().all(|m| m.applied),
        "everything applied: {after:?}"
    );
    assert_eq!(after[0].version, 1);
    assert_eq!(after[0].description, "create users");
}

#[tokio::test]
async fn inserts_a_valid_user_and_fills_in_the_timestamps() {
    let t = TestDb::migrated().await;
    insert(&t.db, NewUser::default())
        .await
        .expect("valid insert");

    let row = sqlx::query(
        "SELECT id, given_name, family_name, date_of_birth, personnel_number, email, phone, \
                created_at, updated_at \
         FROM users WHERE personnel_number = $1",
    )
    .bind("P-0001")
    .fetch_one(t.db.pool())
    .await
    .expect("read back");

    assert_eq!(
        row.get::<i64, _>("id"),
        1,
        "INTEGER PRIMARY KEY autoassigns"
    );
    assert_eq!(row.get::<String, _>("given_name"), "Max");
    assert_eq!(row.get::<String, _>("family_name"), "Mustermann");
    assert_eq!(row.get::<String, _>("date_of_birth"), "1990-05-17");
    assert_eq!(row.get::<String, _>("email"), "max.mustermann@example.de");
    assert_eq!(
        row.get::<Option<String>, _>("phone").as_deref(),
        Some("+49 30 123456")
    );

    // Defaults, not application-supplied: ISO-8601 UTC, e.g. 2026-09-22T04:15:24Z.
    let created = row.get::<String, _>("created_at");
    assert_eq!(created.len(), 20, "unexpected created_at format: {created}");
    assert!(
        created.ends_with('Z'),
        "created_at should be UTC: {created}"
    );
    assert_eq!(row.get::<String, _>("updated_at"), created);
}

#[tokio::test]
async fn personnel_number_is_unique() {
    let t = TestDb::migrated().await;
    insert(&t.db, NewUser::default()).await.expect("first user");

    let clash = insert(
        &t.db,
        NewUser {
            given_name: "Eva",
            email: "eva@example.de",
            ..NewUser::default()
        },
    )
    .await;

    assert_rejected(clash, "users.personnel_number");
}

#[tokio::test]
async fn email_is_unique_regardless_of_case() {
    let t = TestDb::migrated().await;
    insert(
        &t.db,
        NewUser {
            email: "Max.Mustermann@Example.DE",
            ..NewUser::default()
        },
    )
    .await
    .expect("first user");

    let clash = insert(
        &t.db,
        NewUser {
            personnel_number: "P-0002",
            email: "max.mustermann@example.de",
            ..NewUser::default()
        },
    )
    .await;

    assert_rejected(clash, "users_email_key");
}

#[tokio::test]
async fn rejects_dates_of_birth_that_are_not_real_iso_dates() {
    let t = TestDb::migrated().await;

    for bad in [
        "2000-13-45",
        "2001-02-30",
        "1990-5-7",
        "17.05.1990",
        "yesterday",
        "",
    ] {
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    date_of_birth: bad,
                    ..NewUser::default()
                },
            )
            .await,
            "date_of_birth IS date(date_of_birth)",
        );
    }

    // Boundary-ish real dates must still pass.
    for (i, good) in ["1900-01-01", "2000-02-29", "2026-09-22"]
        .iter()
        .enumerate()
    {
        insert(
            &t.db,
            NewUser {
                date_of_birth: good,
                personnel_number: &format!("P-{i:04}"),
                email: &format!("user{i}@example.de"),
                ..NewUser::default()
            },
        )
        .await
        .unwrap_or_else(|e| panic!("{good} should be accepted: {e}"));
    }
}

#[tokio::test]
async fn rejects_blank_required_text() {
    let t = TestDb::migrated().await;

    // Empty, spaces, tab and newline. The tab and newline cases are the ones a plain
    // `length(trim(x)) > 0` guard would have let through.
    for blank in ["", "   ", "\t", "\n", " \t\r\n "] {
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    given_name: blank,
                    ..NewUser::default()
                },
            )
            .await,
            "given_name",
        );
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    family_name: blank,
                    ..NewUser::default()
                },
            )
            .await,
            "family_name",
        );
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    personnel_number: blank,
                    ..NewUser::default()
                },
            )
            .await,
            "personnel_number",
        );
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    phone: Some(blank),
                    ..NewUser::default()
                },
            )
            .await,
            "phone",
        );
    }
}

#[tokio::test]
async fn rejects_untrimmed_text_but_keeps_internal_spaces() {
    let t = TestDb::migrated().await;

    // Normalisation is the application's job; the table refuses to store the strays.
    assert_rejected(
        insert(
            &t.db,
            NewUser {
                given_name: " Max",
                ..NewUser::default()
            },
        )
        .await,
        "given_name",
    );
    assert_rejected(
        insert(
            &t.db,
            NewUser {
                family_name: "Mustermann\n",
                ..NewUser::default()
            },
        )
        .await,
        "family_name",
    );

    // Internal whitespace is ordinary data and must survive.
    insert(
        &t.db,
        NewUser {
            given_name: "Anna Maria",
            family_name: "van der Berg",
            phone: Some("+49 30 123 456"),
            ..NewUser::default()
        },
    )
    .await
    .expect("internal spaces are legitimate");
}

#[tokio::test]
async fn rejects_obviously_malformed_email() {
    let t = TestDb::migrated().await;

    for bad in [
        "not-an-email",
        "@example.de",
        "max@",
        "max@example",
        "a@b.de ",
    ] {
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    email: bad,
                    ..NewUser::default()
                },
            )
            .await,
            "email LIKE",
        );
    }
}

#[tokio::test]
async fn strict_typing_keeps_binary_out_of_text_columns() {
    let t = TestDb::migrated().await;

    // A blob literal rather than a bind, to state plainly what STRICT is being asked to
    // reject. Note STRICT still *accepts* an integer here and stores it as text, because
    // that conversion is lossless -- so this is the assertion that actually pins STRICT.
    let result = sqlx::query(
        "INSERT INTO users \
             (given_name, family_name, date_of_birth, personnel_number, email, phone) \
         VALUES (x'00ff', 'Mustermann', '1990-05-17', 'P-0001', 'max@example.de', '1')",
    )
    .execute(t.db.pool())
    .await
    .map(|_| ());

    assert_rejected(result, "cannot store BLOB value in TEXT column");
}

#[tokio::test]
async fn phone_is_optional() {
    let t = TestDb::migrated().await;

    insert(
        &t.db,
        NewUser {
            phone: None,
            ..NewUser::default()
        },
    )
    .await
    .expect("a user without a phone number is valid");

    let phone = sqlx::query_scalar::<_, Option<String>>(
        "SELECT phone FROM users WHERE personnel_number = $1",
    )
    .bind("P-0001")
    .fetch_one(t.db.pool())
    .await
    .expect("read back");

    assert_eq!(phone, None, "an absent phone number stays NULL");
}

#[tokio::test]
async fn an_absent_phone_number_is_null_and_only_null() {
    let t = TestDb::migrated().await;

    // Optional must not mean "sometimes NULL, sometimes empty string": one representation
    // of absence, or every later query needs to test for both.
    for not_absent in ["", " ", "\t"] {
        assert_rejected(
            insert(
                &t.db,
                NewUser {
                    phone: Some(not_absent),
                    ..NewUser::default()
                },
            )
            .await,
            "phone IS NULL OR",
        );
    }
}
