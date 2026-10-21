//! Field validation for contracts.
//!
//! As with users, these run before anything reaches the database and produce sentences meant
//! for a person; the CHECK constraints on `contracts` are the backstop.

use chrono::NaiveDate;

use super::{Centihours, FULL_TIME_HOURS, FULL_TIME_VACATION_DAYS};
use crate::users::validate::{Invalid, date};

type Result<T> = std::result::Result<T, Invalid>;

/// Hours in a week, as an upper bound no full-time week can exceed.
const WEEK: Centihours = Centihours(168 * 100);

pub fn start_date(input: &str) -> Result<NaiveDate> {
    date("start date", input)
}

/// Optional: blank means the contract is open-ended. Otherwise it is the last day the
/// contract is in force, so it may equal `start` but not precede it.
pub fn end_date(input: &str, start: NaiveDate) -> Result<Option<NaiveDate>> {
    const FIELD: &str = "end date";

    if input.trim().is_empty() {
        return Ok(None);
    }
    let end = date(FIELD, input)?;
    if end < start {
        return Err(Invalid::new(
            FIELD,
            format!("{end} is before the contract starts on {start}"),
        ));
    }
    Ok(Some(end))
}

/// Percent of full time, a whole number from 1 to 100. A trailing `%` is allowed, since that
/// is how people write it.
pub fn factor(input: &str) -> Result<u8> {
    const FIELD: &str = "factor";

    let value = input.trim();
    let number = value.strip_suffix('%').unwrap_or(value).trim_end();
    if number.is_empty() {
        return Err(Invalid::new(FIELD, "the factor cannot be empty"));
    }

    match number.parse::<u8>() {
        Ok(percent @ 1..=100) => Ok(percent),
        _ => Err(Invalid::new(
            FIELD,
            format!("'{value}' is not a factor; give a whole percent from 1 to 100, like 65"),
        )),
    }
}

/// The full-time week the contract is a factor of. Blank means [`FULL_TIME_HOURS`].
pub fn full_time_hours(input: &str) -> Result<Centihours> {
    const FIELD: &str = "full-time hours";

    let value = input.trim();
    if value.is_empty() {
        return Ok(FULL_TIME_HOURS);
    }

    match value.parse::<Centihours>() {
        Ok(hours) if hours > Centihours(0) && hours <= WEEK => Ok(hours),
        Ok(_) => Err(Invalid::new(
            FIELD,
            format!("{value} hours is not a working week"),
        )),
        Err(_) => Err(Invalid::new(
            FIELD,
            format!("'{value}' is not a number of hours; use at most two decimals, like 38.5"),
        )),
    }
}

/// Full-time vacation in days per year. Blank means [`FULL_TIME_VACATION_DAYS`].
pub fn full_time_vacation_days(input: &str) -> Result<u16> {
    const FIELD: &str = "full-time vacation";

    let value = input.trim();
    if value.is_empty() {
        return Ok(FULL_TIME_VACATION_DAYS);
    }

    match value.parse::<u16>() {
        Ok(days) if days <= 365 => Ok(days),
        _ => Err(Invalid::new(
            FIELD,
            format!("'{value}' is not a number of days in a year, like 30"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_factor_is_a_whole_percent_from_one_to_a_hundred() {
        assert_eq!(factor("65").unwrap(), 65);
        assert_eq!(factor(" 65% ").unwrap(), 65);
        assert_eq!(factor("65 %").unwrap(), 65);
        assert_eq!(factor("100").unwrap(), 100);
        assert_eq!(factor("1").unwrap(), 1);

        for bad in ["", "%", "0", "101", "65.5", "-5", "sixty"] {
            assert!(factor(bad).is_err(), "{bad:?} should be rejected");
        }
        assert_eq!(factor("0").unwrap_err().field, "factor");
    }

    #[test]
    fn blank_bases_mean_the_company_full_time() {
        assert_eq!(full_time_hours("").unwrap(), FULL_TIME_HOURS);
        assert_eq!(full_time_hours("  \n").unwrap(), FULL_TIME_HOURS);
        assert_eq!(full_time_hours("40").unwrap(), Centihours(4000));
        assert_eq!(
            full_time_vacation_days("").unwrap(),
            FULL_TIME_VACATION_DAYS
        );
        assert_eq!(full_time_vacation_days("28").unwrap(), 28);
    }

    #[test]
    fn bases_that_are_not_a_week_or_a_year_are_refused() {
        for bad in ["0", "169", "38.555", "lots"] {
            assert!(full_time_hours(bad).is_err(), "{bad:?} should be rejected");
        }
        for bad in ["366", "-1", "30.5"] {
            assert!(
                full_time_vacation_days(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn a_blank_end_date_means_open_ended() {
        let start = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        assert_eq!(end_date("", start).unwrap(), None);
        assert_eq!(end_date("2026-11-01", start).unwrap(), Some(start));
        assert!(end_date("2026-10-31", start).is_err());
        assert!(end_date("someday", start).is_err());
    }
}
