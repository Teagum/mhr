//! Field validation for user registration.
//!
//! These run before anything reaches the database. The CHECK constraints on `users` are the
//! backstop, not the first line of defence: they produce SQL error text, while these produce
//! a sentence that can be shown at a prompt and acted on.
//!
//! Every validator trims its input. Rust's `str::trim` removes a superset of the whitespace
//! the schema's blank guards strip (space, tab, LF, CR), so a trimmed value always satisfies
//! them.

use chrono::NaiveDate;

use super::ISO_DATE;

/// Why a field was rejected. The message is written to be shown to a person as-is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct Invalid {
    /// Which field, for callers that re-prompt or report per field.
    pub field: &'static str,
    pub message: String,
}

impl Invalid {
    pub(crate) fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

type Result<T> = std::result::Result<T, Invalid>;

pub fn given_name(input: &str) -> Result<String> {
    required_text("first name", input)
}

pub fn family_name(input: &str) -> Result<String> {
    required_text("surname", input)
}

pub fn personnel_number(input: &str) -> Result<String> {
    required_text("personnel number", input)
}

fn required_text(field: &'static str, input: &str) -> Result<String> {
    let value = input.trim();
    if value.is_empty() {
        return Err(Invalid::new(field, format!("the {field} cannot be empty")));
    }
    Ok(value.to_string())
}

pub fn date_of_birth(input: &str, today: NaiveDate) -> Result<NaiveDate> {
    const FIELD: &str = "date of birth";

    let date = date(FIELD, input)?;
    if date > today {
        return Err(Invalid::new(FIELD, format!("{date} is in the future")));
    }

    Ok(date)
}

/// A required date, for any field that holds one.
///
/// Accepts ISO `YYYY-MM-DD` and German `DD.MM.YYYY`; the separator tells them apart, so
/// neither can be read as the other. The result is stored in ISO form either way.
pub fn date(field: &'static str, input: &str) -> Result<NaiveDate> {
    let value = input.trim();
    if value.is_empty() {
        return Err(Invalid::new(field, format!("the {field} cannot be empty")));
    }

    NaiveDate::parse_from_str(value, ISO_DATE)
        .or_else(|_| NaiveDate::parse_from_str(value, "%d.%m.%Y"))
        .map_err(|_| {
            Invalid::new(
                field,
                format!("'{value}' is not a date; use YYYY-MM-DD, for example 1990-05-17"),
            )
        })
}

/// A shape check, not RFC 5322. Stored as typed: the unique index is case-insensitive, so
/// there is nothing to gain by folding the case and a little to lose in readability.
pub fn email(input: &str) -> Result<String> {
    const FIELD: &str = "email address";

    let value = input.trim();
    if value.is_empty() {
        return Err(Invalid::new(FIELD, "the email address cannot be empty"));
    }
    if value.chars().any(char::is_whitespace) {
        return Err(Invalid::new(
            FIELD,
            "an email address cannot contain spaces",
        ));
    }

    let Some((local, domain)) = value.rsplit_once('@') else {
        return Err(Invalid::new(FIELD, format!("'{value}' has no @")));
    };
    if local.is_empty() {
        return Err(Invalid::new(FIELD, "there is nothing before the @"));
    }
    match domain.rsplit_once('.') {
        Some((host, tld)) if !host.is_empty() && !tld.is_empty() => Ok(value.to_string()),
        _ => Err(Invalid::new(
            FIELD,
            format!("'{domain}' is not a domain; it needs a dot, as in example.de"),
        )),
    }
}

/// Optional: blank input means no phone number, which is stored as NULL.
pub fn phone(input: &str) -> Result<Option<String>> {
    const FIELD: &str = "phone number";

    let value = input.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if let Some(bad) = value.chars().find(|c| !is_phone_char(*c)) {
        return Err(Invalid::new(
            FIELD,
            format!("'{bad}' does not belong in a phone number"),
        ));
    }
    if !value.chars().any(|c| c.is_ascii_digit()) {
        return Err(Invalid::new(
            FIELD,
            "a phone number needs at least one digit",
        ));
    }
    Ok(Some(value.to_string()))
}

fn is_phone_char(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')' | '/' | '.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 9, 22).unwrap()
    }

    #[test]
    fn required_text_is_trimmed_and_must_be_present() {
        assert_eq!(given_name("  Max \n").unwrap(), "Max");
        assert_eq!(family_name("van der Berg").unwrap(), "van der Berg");

        for blank in ["", "   ", "\t", "\n"] {
            assert!(given_name(blank).is_err(), "{blank:?} should be rejected");
        }
        assert_eq!(given_name("").unwrap_err().field, "first name");
    }

    #[test]
    fn accepts_iso_and_german_dates_and_stores_them_the_same_way() {
        let expected = NaiveDate::from_ymd_opt(1990, 5, 17).unwrap();
        assert_eq!(date_of_birth("1990-05-17", today()).unwrap(), expected);
        assert_eq!(date_of_birth("17.05.1990", today()).unwrap(), expected);
        assert_eq!(date_of_birth("  1990-05-17  ", today()).unwrap(), expected);
    }

    #[test]
    fn rejects_dates_that_are_not_dates_or_are_yet_to_happen() {
        for bad in ["", "yesterday", "1990/05/17", "2001-02-30", "2000-13-45"] {
            assert!(
                date_of_birth(bad, today()).is_err(),
                "{bad:?} should be rejected"
            );
        }

        let tomorrow = today().succ_opt().unwrap();
        let err = date_of_birth(&tomorrow.to_string(), today()).unwrap_err();
        assert!(err.message.contains("future"), "got: {}", err.message);

        // Today is a valid, if improbable, date of birth.
        assert_eq!(
            date_of_birth(&today().to_string(), today()).unwrap(),
            today()
        );
    }

    #[test]
    fn accepts_realistic_email_addresses() {
        for good in [
            "max@example.de",
            "max.mustermann+hr@example.co.uk",
            "m@b.de",
        ] {
            assert_eq!(email(good).unwrap(), good, "{good} should be accepted");
        }
        // Case is preserved; the unique index does the case-insensitive comparison.
        assert_eq!(email(" Max@Example.DE ").unwrap(), "Max@Example.DE");
    }

    #[test]
    fn rejects_malformed_email_addresses() {
        for bad in [
            "",
            "not-an-email",
            "@example.de",
            "max@",
            "max@example",
            "a b@c.de",
        ] {
            assert!(email(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn phone_is_optional_and_blank_means_absent() {
        assert_eq!(phone("").unwrap(), None);
        assert_eq!(phone("   \n").unwrap(), None);
        assert_eq!(
            phone(" +49 30 123456 ").unwrap().as_deref(),
            Some("+49 30 123456")
        );
        assert_eq!(
            phone("(030) 123-456").unwrap().as_deref(),
            Some("(030) 123-456")
        );
    }

    #[test]
    fn rejects_phone_numbers_that_are_not_phone_numbers() {
        assert!(phone("call me").is_err());
        assert!(phone("+++").is_err(), "needs at least one digit");
    }
}
