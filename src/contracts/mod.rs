//! Work-time contracts: the domain types, their validation, and the `contracts` table.
//!
//! A contract runs from a start date to an optional end date, both inclusive, and works a
//! factor of full time. A person can hold several contracts, overlapping or not; whether one
//! is active is a question about a particular day, answered from the dates rather than
//! stored.
//!
//! The weekly hours and the vacation follow from the factor and the full-time base, and are
//! computed here on insert rather than accepted from the caller, so they cannot disagree with
//! it. The full-time base itself is stored on each contract, so a later change of company
//! standard leaves existing contracts as they were signed.

pub mod validate;

use std::fmt;
use std::str::FromStr;

use chrono::{NaiveDate, TimeDelta};
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::db::Db;
use crate::error::{Error, Result};
use crate::users::{ISO_DATE, User};

pub use crate::users::Invalid;

/// Full time, as the company defines it: 38.5 hours a week.
pub const FULL_TIME_HOURS: Centihours = Centihours(3850);

/// Vacation for a full-time contract, in days per year.
pub const FULL_TIME_VACATION_DAYS: u16 = 30;

/// A number of hours, kept as whole hundredths of an hour: 38.5 h is `Centihours(3850)`.
///
/// Integers rather than floats because a float cannot hold these values exactly: 25.025 is
/// 25.02499... in binary, so rounding it as a float yields 25.02 where the contract says
/// 25.03. Parsing and display therefore never go through `f64` either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Centihours(pub i64);

impl Centihours {
    /// As a length of time. Exact: a hundredth of an hour is 36 seconds.
    pub fn as_duration(self) -> TimeDelta {
        TimeDelta::seconds(self.0 * 36)
    }
}

impl std::ops::Add for Centihours {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl std::iter::Sum for Centihours {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |total, hours| total + hours)
    }
}

/// "25.03", "38.50": always two decimals, as the contract states them.
impl fmt::Display for Centihours {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.unsigned_abs();
        write!(f, "{sign}{}.{:02}", abs / 100, abs % 100)
    }
}

/// The input was not a non-negative number of hours with at most two decimals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotHours;

/// Reads "38", "38.5", "38,5" and "25.03". More than two decimals is an error rather than
/// rounded: a contract states its hours to the hundredth, so a third digit is a typo.
impl FromStr for Centihours {
    type Err = NotHours;

    fn from_str(input: &str) -> std::result::Result<Self, NotHours> {
        let (whole, fraction) = match input.split_once(['.', ',']) {
            Some((whole, fraction)) => (whole, fraction),
            None => (input, ""),
        };
        let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if whole.is_empty() || !all_digits(whole) || !all_digits(fraction) || fraction.len() > 2 {
            return Err(NotHours);
        }

        let whole: i64 = whole.parse().map_err(|_| NotHours)?;
        // "5" after the point is fifty hundredths, not five.
        let fraction: i64 = format!("{fraction:0<2}").parse().map_err(|_| NotHours)?;
        whole
            .checked_mul(100)
            .and_then(|h| h.checked_add(fraction))
            .map(Self)
            .ok_or(NotHours)
    }
}

/// The weekly hours of a contract at `factor` percent of `full_time`, rounded half up to the
/// hundredth: 65 % of 38.50 is 25.025, which the contract states as 25.03.
///
/// The `contracts` table checks the same formula, so the two must change together.
pub fn weekly_hours(full_time: Centihours, factor: u8) -> Centihours {
    Centihours((full_time.0 * i64::from(factor) + 50) / 100)
}

/// The yearly vacation of a contract at `factor` percent, rounded up to a whole day: 65 % of
/// 30 days is 19.5, which becomes 20.
///
/// Provisional. Real entitlement depends on conditions outside the contract, and this rule is
/// expected to be replaced; the `contracts` table deliberately checks only the range so that
/// replacing it is a change here and nowhere else.
pub fn vacation_days(full_time: u16, factor: u8) -> u16 {
    let days = (u32::from(full_time) * u32::from(factor)).div_ceil(100);
    u16::try_from(days).expect("at most 100 % of a u16")
}

/// A contract as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    pub id: i64,
    pub user_id: i64,
    pub start_date: NaiveDate,
    /// `None` while the contract is open-ended.
    pub end_date: Option<NaiveDate>,
    /// Percent of full time, 1 to 100.
    pub factor: u8,
    /// The full-time week this contract was computed from.
    pub full_time_hours: Centihours,
    pub weekly_hours: Centihours,
    /// The full-time vacation this contract was computed from, in days per year.
    pub full_time_vacation_days: u16,
    pub vacation_days: u16,
    /// ISO-8601 UTC, assigned by the database.
    pub created_at: String,
    pub updated_at: String,
}

impl Contract {
    /// Whether the contract is in force on `day`. Both ends are inclusive.
    pub fn is_active_on(&self, day: NaiveDate) -> bool {
        self.start_date <= day && self.end_date.is_none_or(|end| day <= end)
    }
}

/// A contract about to be created.
///
/// Only the terms are here; the weekly hours and vacation that follow from them are worked
/// out on insert. [`RawContract::parse`] is the checked way to build one from untrusted
/// strings; the CHECK constraints on `contracts` remain the backstop for anything built by
/// hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewContract {
    pub start_date: NaiveDate,
    pub end_date: Option<NaiveDate>,
    pub factor: u8,
    pub full_time_hours: Centihours,
    pub full_time_vacation_days: u16,
}

/// Unvalidated input, as typed at a prompt or handed over by another front end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawContract {
    pub start_date: String,
    /// Blank means open-ended.
    pub end_date: String,
    pub factor: String,
    /// Blank means [`FULL_TIME_HOURS`].
    pub full_time_hours: String,
    /// Blank means [`FULL_TIME_VACATION_DAYS`].
    pub full_time_vacation_days: String,
}

impl RawContract {
    /// Validate every field, reporting the first problem.
    pub fn parse(&self) -> std::result::Result<NewContract, Invalid> {
        let start_date = validate::start_date(&self.start_date)?;
        Ok(NewContract {
            start_date,
            end_date: validate::end_date(&self.end_date, start_date)?,
            factor: validate::factor(&self.factor)?,
            full_time_hours: validate::full_time_hours(&self.full_time_hours)?,
            full_time_vacation_days: validate::full_time_vacation_days(
                &self.full_time_vacation_days,
            )?,
        })
    }
}

/// Access to the `contracts` table.
pub struct Contracts<'a> {
    db: &'a Db,
}

impl<'a> Contracts<'a> {
    pub fn new(db: &'a Db) -> Self {
        Self { db }
    }

    /// Record a contract for `user`, working out its weekly hours and vacation.
    pub async fn insert(&self, user: &User, contract: &NewContract) -> Result<Contract> {
        let weekly = weekly_hours(contract.full_time_hours, contract.factor);
        let vacation = vacation_days(contract.full_time_vacation_days, contract.factor);

        let row = sqlx::query(
            "INSERT INTO contracts \
                 (user_id, start_date, end_date, factor, full_time_centihours, \
                  weekly_centihours, full_time_vacation_days, vacation_days) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             RETURNING id, user_id, start_date, end_date, factor, full_time_centihours, \
                       weekly_centihours, full_time_vacation_days, vacation_days, \
                       created_at, updated_at",
        )
        .bind(user.id)
        .bind(contract.start_date.format(ISO_DATE).to_string())
        .bind(
            contract
                .end_date
                .map(|end| end.format(ISO_DATE).to_string()),
        )
        .bind(i64::from(contract.factor))
        .bind(contract.full_time_hours.0)
        .bind(weekly.0)
        .bind(i64::from(contract.full_time_vacation_days))
        .bind(i64::from(vacation))
        .fetch_one(self.db.pool())
        .await?;

        to_contract(&row)
    }

    /// Every contract of `user`, earliest first.
    pub async fn for_user(&self, user: &User) -> Result<Vec<Contract>> {
        let rows = sqlx::query(
            "SELECT id, user_id, start_date, end_date, factor, full_time_centihours, \
                    weekly_centihours, full_time_vacation_days, vacation_days, \
                    created_at, updated_at \
             FROM contracts WHERE user_id = $1 ORDER BY start_date, id",
        )
        .bind(user.id)
        .fetch_all(self.db.pool())
        .await?;

        rows.iter().map(to_contract).collect()
    }

    /// The contracts of `user` in force on `day`, earliest first. There can be several.
    pub async fn active_on(&self, user: &User, day: NaiveDate) -> Result<Vec<Contract>> {
        // Comparing the ISO text is chronological, because the format is fixed-width.
        let rows = sqlx::query(
            "SELECT id, user_id, start_date, end_date, factor, full_time_centihours, \
                    weekly_centihours, full_time_vacation_days, vacation_days, \
                    created_at, updated_at \
             FROM contracts \
             WHERE user_id = $1 AND start_date <= $2 AND (end_date IS NULL OR end_date >= $2) \
             ORDER BY start_date, id",
        )
        .bind(user.id)
        .bind(day.format(ISO_DATE).to_string())
        .fetch_all(self.db.pool())
        .await?;

        rows.iter().map(to_contract).collect()
    }
}

fn to_contract(row: &AnyRow) -> Result<Contract> {
    Ok(Contract {
        id: row.try_get("id")?,
        user_id: row.try_get("user_id")?,
        start_date: parse_date("start_date", &row.try_get::<String, _>("start_date")?)?,
        end_date: row
            .try_get::<Option<String>, _>("end_date")?
            .map(|raw| parse_date("end_date", &raw))
            .transpose()?,
        factor: narrow(row, "factor")?,
        full_time_hours: Centihours(row.try_get("full_time_centihours")?),
        weekly_hours: Centihours(row.try_get("weekly_centihours")?),
        full_time_vacation_days: narrow(row, "full_time_vacation_days")?,
        vacation_days: narrow(row, "vacation_days")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn parse_date(field: &str, raw: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(raw, ISO_DATE)
        .map_err(|e| Error::StoredData(format!("{field} '{raw}' is not a date: {e}")))
}

/// Read an integer column into the narrower type the domain uses. The `Any` driver carries
/// integers as i64; a value that does not fit means the row was not written by this code.
fn narrow<T: TryFrom<i64>>(row: &AnyRow, column: &str) -> Result<T> {
    let value: i64 = row.try_get(column)?;
    T::try_from(value).map_err(|_| Error::StoredData(format!("{column} {value} is out of range")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn hours(raw: &str) -> Centihours {
        raw.parse().expect("hours")
    }

    #[test]
    fn part_time_hours_round_half_up_to_the_hundredth() {
        // 65 % of 38.5 is 25.025 exactly; the contract says 25.03.
        assert_eq!(weekly_hours(FULL_TIME_HOURS, 65), hours("25.03"));
        assert_eq!(weekly_hours(FULL_TIME_HOURS, 100), hours("38.50"));
        assert_eq!(weekly_hours(FULL_TIME_HOURS, 50), hours("19.25"));
        // 1 % of 38.5 is 0.385, which rounds up as well.
        assert_eq!(weekly_hours(FULL_TIME_HOURS, 1), hours("0.39"));
        // 33 % of 38.5 is 12.705 -> 12.71; 34 % is 13.09 with nothing to round.
        assert_eq!(weekly_hours(FULL_TIME_HOURS, 33), hours("12.71"));
        assert_eq!(weekly_hours(FULL_TIME_HOURS, 34), hours("13.09"));
    }

    #[test]
    fn part_time_vacation_rounds_up_to_a_whole_day() {
        assert_eq!(vacation_days(30, 65), 20, "19.5 days");
        assert_eq!(vacation_days(30, 100), 30);
        assert_eq!(vacation_days(30, 50), 15, "exactly 15, nothing to round");
        assert_eq!(vacation_days(30, 1), 1, "0.3 days");
        assert_eq!(vacation_days(0, 65), 0);
    }

    #[test]
    fn hours_are_read_and_written_with_two_decimals() {
        for (typed, shown) in [
            ("38.5", "38.50"),
            ("38,5", "38.50"),
            ("38", "38.00"),
            ("25.03", "25.03"),
            ("0.05", "0.05"),
        ] {
            assert_eq!(hours(typed).to_string(), shown, "{typed:?}");
        }
        assert_eq!(hours("38.5"), Centihours(3850));
    }

    #[test]
    fn hours_that_are_not_hours_are_refused() {
        for bad in [
            "", "38.555", "-1", "+1", "1e2", ".5", "38.5.0", "38 .5", "a",
        ] {
            assert_eq!(bad.parse::<Centihours>(), Err(NotHours), "{bad:?}");
        }
        // A trailing point is harmless: there is only one thing it can mean.
        assert_eq!("38.".parse::<Centihours>(), Ok(Centihours(3800)));
    }

    fn contract(start: NaiveDate, end: Option<NaiveDate>) -> Contract {
        Contract {
            id: 1,
            user_id: 1,
            start_date: start,
            end_date: end,
            factor: 100,
            full_time_hours: FULL_TIME_HOURS,
            weekly_hours: FULL_TIME_HOURS,
            full_time_vacation_days: 30,
            vacation_days: 30,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn a_contract_is_active_from_its_first_day_through_its_last() {
        let fixed = contract(day(2026, 1, 1), Some(day(2026, 6, 30)));
        assert!(!fixed.is_active_on(day(2025, 12, 31)));
        assert!(fixed.is_active_on(day(2026, 1, 1)));
        assert!(fixed.is_active_on(day(2026, 6, 30)));
        assert!(!fixed.is_active_on(day(2026, 7, 1)));

        let open = contract(day(2026, 1, 1), None);
        assert!(!open.is_active_on(day(2025, 12, 31)));
        assert!(open.is_active_on(day(2099, 1, 1)));
    }

    fn raw() -> RawContract {
        RawContract {
            start_date: "2026-11-01".into(),
            factor: "65".into(),
            ..RawContract::default()
        }
    }

    #[test]
    fn parse_fills_in_the_full_time_defaults() {
        let parsed = raw().parse().expect("valid");
        assert_eq!(parsed.start_date, day(2026, 11, 1));
        assert_eq!(parsed.end_date, None);
        assert_eq!(parsed.factor, 65);
        assert_eq!(parsed.full_time_hours, FULL_TIME_HOURS);
        assert_eq!(parsed.full_time_vacation_days, FULL_TIME_VACATION_DAYS);
    }

    #[test]
    fn parse_refuses_a_contract_that_ends_before_it_starts() {
        let err = RawContract {
            end_date: "2026-10-31".into(),
            ..raw()
        }
        .parse()
        .unwrap_err();
        assert_eq!(err.field, "end date");

        // A one-day contract is fine.
        let one_day = RawContract {
            end_date: "01.11.2026".into(),
            ..raw()
        }
        .parse()
        .expect("valid");
        assert_eq!(one_day.end_date, Some(day(2026, 11, 1)));
    }
}
