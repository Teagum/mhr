//! User registration: the domain types, their validation, and the `users` table.

pub mod validate;

use chrono::NaiveDate;
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::db::Db;
use crate::error::{Error, Result};

pub use validate::Invalid;

/// How dates are spelled in the database. See the module docs on [`crate::db`]: the `Any`
/// driver has no date type, so dates cross as text and are converted here.
pub const ISO_DATE: &str = "%Y-%m-%d";

/// A user as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub given_name: String,
    pub family_name: String,
    pub date_of_birth: NaiveDate,
    pub personnel_number: String,
    pub email: String,
    pub phone: Option<String>,
    /// ISO-8601 UTC, assigned by the database.
    pub created_at: String,
    pub updated_at: String,
}

impl User {
    /// "Max Mustermann", for messages.
    pub fn full_name(&self) -> String {
        format!("{} {}", self.given_name, self.family_name)
    }
}

/// A user about to be created.
///
/// The fields are public because assembling one from already-validated parts is the common
/// case. [`RawUser::parse`] is the checked way to build one from untrusted strings; the CHECK
/// constraints on `users` remain the backstop for anything built by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser {
    pub given_name: String,
    pub family_name: String,
    pub date_of_birth: NaiveDate,
    pub personnel_number: String,
    pub email: String,
    pub phone: Option<String>,
}

/// Unvalidated input, as typed at a prompt or handed over by another front end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawUser {
    pub given_name: String,
    pub family_name: String,
    pub date_of_birth: String,
    pub personnel_number: String,
    pub email: String,
    /// Blank means no phone number.
    pub phone: String,
}

impl RawUser {
    /// Validate every field, reporting the first problem.
    ///
    /// `today` is a parameter rather than read from the clock so that "is this date in the
    /// future?" is testable.
    pub fn parse(&self, today: NaiveDate) -> std::result::Result<NewUser, Invalid> {
        Ok(NewUser {
            given_name: validate::given_name(&self.given_name)?,
            family_name: validate::family_name(&self.family_name)?,
            date_of_birth: validate::date_of_birth(&self.date_of_birth, today)?,
            personnel_number: validate::personnel_number(&self.personnel_number)?,
            email: validate::email(&self.email)?,
            phone: validate::phone(&self.phone)?,
        })
    }
}

/// Access to the `users` table.
pub struct Users<'a> {
    db: &'a Db,
}

impl<'a> Users<'a> {
    pub fn new(db: &'a Db) -> Self {
        Self { db }
    }

    /// Create a user, returning the stored row with its id and timestamps.
    pub async fn insert(&self, user: &NewUser) -> Result<User> {
        let row = sqlx::query(
            "INSERT INTO users \
                 (given_name, family_name, date_of_birth, personnel_number, email, phone) \
             VALUES ($1, $2, $3, $4, $5, $6) \
             RETURNING id, given_name, family_name, date_of_birth, personnel_number, email, \
                       phone, created_at, updated_at",
        )
        .bind(&user.given_name)
        .bind(&user.family_name)
        .bind(user.date_of_birth.format(ISO_DATE).to_string())
        .bind(&user.personnel_number)
        .bind(&user.email)
        .bind(user.phone.as_deref())
        .fetch_one(self.db.pool())
        .await
        .map_err(|e| identify_conflict(e, user))?;

        to_user(&row)
    }

    /// The user to record data for.
    ///
    /// mhr has no login yet, so the current user is simply the one registered user. This is
    /// the single place that decides: when authentication arrives, a session lookup replaces
    /// this query and nothing else in the codebase changes.
    ///
    /// Being ambiguous is an error rather than a guess -- picking one of several silently
    /// would file somebody's hours under the wrong name.
    pub async fn current(&self) -> Result<User> {
        let rows = sqlx::query(
            "SELECT id, given_name, family_name, date_of_birth, personnel_number, email, \
                    phone, created_at, updated_at \
             FROM users ORDER BY id LIMIT 2",
        )
        .fetch_all(self.db.pool())
        .await?;

        match rows.as_slice() {
            [] => Err(Error::NoCurrentUser),
            [only] => to_user(only),
            _ => Err(Error::AmbiguousCurrentUser),
        }
    }

    /// The user with this personnel number, if there is one.
    pub async fn find_by_personnel_number(&self, personnel_number: &str) -> Result<Option<User>> {
        let row = sqlx::query(
            "SELECT id, given_name, family_name, date_of_birth, personnel_number, email, \
                    phone, created_at, updated_at \
             FROM users WHERE personnel_number = $1",
        )
        .bind(personnel_number)
        .fetch_optional(self.db.pool())
        .await?;

        row.as_ref().map(to_user).transpose()
    }
}

/// Turn a unique-constraint violation into something a person can act on.
///
/// The `Any` driver does not expose portable constraint codes, so this matches on the
/// message. SQLite names the column for a plain unique index (`users.personnel_number`) and
/// the index for an expression index (`users_email_key`); Postgres names the constraint.
/// All three spellings contain the substrings tested here.
fn identify_conflict(err: sqlx::Error, user: &NewUser) -> Error {
    let sqlx::Error::Database(ref db_err) = err else {
        return err.into();
    };

    let message = db_err.message().to_string();
    let is_unique_violation = message.contains("UNIQUE constraint failed")
        || message.to_lowercase().contains("unique constraint");
    if !is_unique_violation {
        return err.into();
    }

    if message.contains("personnel_number") {
        Error::Conflict {
            field: "personnel number",
            value: user.personnel_number.clone(),
        }
    } else if message.contains("email") {
        Error::Conflict {
            field: "email address",
            value: user.email.clone(),
        }
    } else {
        err.into()
    }
}

fn to_user(row: &AnyRow) -> Result<User> {
    let stored_date: String = row.try_get("date_of_birth")?;
    let date_of_birth = NaiveDate::parse_from_str(&stored_date, ISO_DATE).map_err(|e| {
        Error::StoredData(format!("date_of_birth '{stored_date}' is not a date: {e}"))
    })?;

    Ok(User {
        id: row.try_get("id")?,
        given_name: row.try_get("given_name")?,
        family_name: row.try_get("family_name")?,
        date_of_birth,
        personnel_number: row.try_get("personnel_number")?,
        email: row.try_get("email")?,
        phone: row.try_get("phone")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 9, 22).unwrap()
    }

    fn raw() -> RawUser {
        RawUser {
            given_name: "  Max ".into(),
            family_name: "Mustermann".into(),
            date_of_birth: "17.05.1990".into(),
            personnel_number: " P-0001 ".into(),
            email: "max@example.de".into(),
            phone: "".into(),
        }
    }

    #[test]
    fn parse_trims_converts_and_leaves_a_blank_phone_absent() {
        let user = raw().parse(today()).expect("valid input");
        assert_eq!(user.given_name, "Max");
        assert_eq!(user.personnel_number, "P-0001");
        assert_eq!(
            user.date_of_birth,
            NaiveDate::from_ymd_opt(1990, 5, 17).unwrap()
        );
        assert_eq!(user.phone, None);
    }

    #[test]
    fn parse_reports_which_field_was_wrong() {
        let err = RawUser {
            email: "nonsense".into(),
            ..raw()
        }
        .parse(today())
        .unwrap_err();
        assert_eq!(err.field, "email address");
    }
}
