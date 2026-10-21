//! Time tracking: shifts, and the breaks taken within them.
//!
//! A shift and a break are the same shape -- an interval with an open end -- and the table
//! behind each enforces "only one open at a time" with a partial unique index. The
//! repository checks the same thing first, so the message says *since when*; the index is
//! what makes it true rather than merely likely.
//!
//! Ordering lives only here, because no CHECK can reach across tables. Every write checks
//! that its time does not precede what it has to follow -- a shift starts no earlier than
//! the last one ended, a break lies inside its shift and after the previous break, and
//! nothing closes before it opened. When every time was "now" most of this held by
//! construction; `--time` made it something that has to be checked, and the migration's
//! comment saying otherwise predates that and cannot be edited (sqlx checksums the file).

use chrono::{DateTime, MappedLocalTime, NaiveDate, NaiveTime, TimeDelta, TimeZone, Timelike, Utc};
use sqlx::Row;
use sqlx::any::AnyRow;

use crate::db::Db;
use crate::error::{Boundary, Error, Result};
use crate::users::User;

/// How timestamps are spelled in the database: ISO-8601 UTC, whole seconds.
pub const ISO_TIMESTAMP: &str = "%Y-%m-%dT%H:%M:%SZ";

/// One shift: clocked in, and eventually clocked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeEntry {
    pub id: i64,
    pub user_id: i64,
    pub started_at: DateTime<Utc>,
    /// `None` while still clocked in.
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: String,
    pub updated_at: String,
}

/// One break within a shift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Break {
    pub id: i64,
    pub time_entry_id: i64,
    pub started_at: DateTime<Utc>,
    /// `None` while still on the break.
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: String,
    pub updated_at: String,
}

macro_rules! interval {
    ($t:ty) => {
        impl $t {
            /// Still running.
            pub fn is_open(&self) -> bool {
                self.ended_at.is_none()
            }

            /// How long it lasted, or `None` while still running.
            pub fn duration(&self) -> Option<TimeDelta> {
                self.ended_at.map(|end| end - self.started_at)
            }
        }
    };
}
interval!(TimeEntry);
interval!(Break);

/// A shift together with the breaks taken during it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shift {
    pub entry: TimeEntry,
    /// Oldest first.
    pub breaks: Vec<Break>,
}

impl Shift {
    /// The moment this shift stops accruing time: when it ended, or `now` while it is still
    /// open. Every total below is measured up to this point, so the same call works for a
    /// finished shift and a running one.
    fn counted_to(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        self.entry.ended_at.unwrap_or(now)
    }

    /// Wall time since the shift began, breaks included.
    pub fn elapsed(&self, now: DateTime<Utc>) -> TimeDelta {
        self.counted_to(now) - self.entry.started_at
    }

    /// Time spent on breaks: completed ones in full, plus a running one up to now.
    pub fn break_time(&self, now: DateTime<Utc>) -> TimeDelta {
        let until = self.counted_to(now);
        self.breaks
            .iter()
            .map(|taken| taken.ended_at.unwrap_or(until) - taken.started_at)
            .fold(TimeDelta::zero(), |total, d| total + d)
    }

    /// Time actually worked: the shift less its breaks.
    pub fn worked(&self, now: DateTime<Utc>) -> TimeDelta {
        self.elapsed(now) - self.break_time(now)
    }

    /// The break still running, if any.
    pub fn open_break(&self) -> Option<&Break> {
        self.breaks.iter().find(|b| b.is_open())
    }
}

/// Shifts and breaks for a user.
pub struct TimeEntries<'a> {
    db: &'a Db,
}

impl<'a> TimeEntries<'a> {
    pub fn new(db: &'a Db) -> Self {
        Self { db }
    }

    /// Start a shift at `at`.
    pub async fn clock_in(&self, user: &User, at: DateTime<Utc>) -> Result<TimeEntry> {
        if let Some(open) = self.open_entry(user).await? {
            return Err(Error::AlreadyClockedIn {
                since: open.started_at,
            });
        }
        if let Some(last) = self.last_shift_end(user).await? {
            not_before(at, last, Boundary::LastShiftEnded)?;
        }

        let row = sqlx::query(
            "INSERT INTO time_entries (user_id, started_at) VALUES ($1, $2) \
             RETURNING id, user_id, started_at, ended_at, created_at, updated_at",
        )
        .bind(user.id)
        .bind(format_timestamp(at))
        .fetch_one(self.db.pool())
        .await?;

        to_entry(&row)
    }

    /// End the open shift at `at`, returning it with its breaks.
    pub async fn clock_out(&self, user: &User, at: DateTime<Utc>) -> Result<Shift> {
        let open = self.open_entry(user).await?.ok_or(Error::NotClockedIn)?;
        let breaks = self.breaks_for(open.id).await?;

        if let Some(running) = breaks.iter().find(|b| b.is_open()) {
            return Err(Error::OpenBreak {
                since: running.started_at,
            });
        }
        not_before(at, open.started_at, Boundary::ShiftStarted)?;
        if let Some(last) = last_break_end(&breaks) {
            not_before(at, last, Boundary::LastBreakEnded)?;
        }

        let row = sqlx::query(
            "UPDATE time_entries SET ended_at = $1, updated_at = $1 \
             WHERE id = $2 AND ended_at IS NULL \
             RETURNING id, user_id, started_at, ended_at, created_at, updated_at",
        )
        .bind(format_timestamp(at))
        .bind(open.id)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or(Error::NotClockedIn)?;

        // Closing the shift touched no break, so the list read above is still current.
        Ok(Shift {
            entry: to_entry(&row)?,
            breaks,
        })
    }

    /// Begin a break at `at`, within the open shift.
    pub async fn start_break(&self, user: &User, at: DateTime<Utc>) -> Result<Break> {
        let open = self.open_entry(user).await?.ok_or(Error::NotClockedIn)?;
        let breaks = self.breaks_for(open.id).await?;

        if let Some(running) = breaks.iter().find(|b| b.is_open()) {
            return Err(Error::AlreadyOnBreak {
                since: running.started_at,
            });
        }
        not_before(at, open.started_at, Boundary::ShiftStarted)?;
        if let Some(last) = last_break_end(&breaks) {
            not_before(at, last, Boundary::LastBreakEnded)?;
        }

        let row = sqlx::query(
            "INSERT INTO breaks (time_entry_id, started_at) VALUES ($1, $2) \
             RETURNING id, time_entry_id, started_at, ended_at, created_at, updated_at",
        )
        .bind(open.id)
        .bind(format_timestamp(at))
        .fetch_one(self.db.pool())
        .await?;

        to_break(&row)
    }

    /// End the running break at `at`.
    pub async fn end_break(&self, user: &User, at: DateTime<Utc>) -> Result<Break> {
        let open = self.open_entry(user).await?.ok_or(Error::NotClockedIn)?;
        let running = self.open_break(open.id).await?.ok_or(Error::NotOnBreak)?;
        not_before(at, running.started_at, Boundary::BreakStarted)?;

        let row = sqlx::query(
            "UPDATE breaks SET ended_at = $1, updated_at = $1 \
             WHERE time_entry_id = $2 AND ended_at IS NULL \
             RETURNING id, time_entry_id, started_at, ended_at, created_at, updated_at",
        )
        .bind(format_timestamp(at))
        .bind(open.id)
        .fetch_optional(self.db.pool())
        .await?
        .ok_or(Error::NotOnBreak)?;

        to_break(&row)
    }

    /// The user's open shift, if they are clocked in.
    pub async fn open_entry(&self, user: &User) -> Result<Option<TimeEntry>> {
        let row = sqlx::query(
            "SELECT id, user_id, started_at, ended_at, created_at, updated_at \
             FROM time_entries WHERE user_id = $1 AND ended_at IS NULL",
        )
        .bind(user.id)
        .fetch_optional(self.db.pool())
        .await?;

        row.as_ref().map(to_entry).transpose()
    }

    /// The user's open shift together with its breaks, if they are clocked in.
    pub async fn open_shift(&self, user: &User) -> Result<Option<Shift>> {
        let Some(entry) = self.open_entry(user).await? else {
            return Ok(None);
        };
        let breaks = self.breaks_for(entry.id).await?;
        Ok(Some(Shift { entry, breaks }))
    }

    /// The user's shifts that started at or after `from` and before `to`, with their breaks,
    /// oldest first. A shift belongs to the span it started in, wherever it ends -- even if
    /// it is still running.
    pub async fn shifts_started_between(
        &self,
        user: &User,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<Shift>> {
        // Lexical order is chronological for fixed-width UTC timestamps.
        let rows = sqlx::query(
            "SELECT id, user_id, started_at, ended_at, created_at, updated_at \
             FROM time_entries \
             WHERE user_id = $1 AND started_at >= $2 AND started_at < $3 \
             ORDER BY started_at, id",
        )
        .bind(user.id)
        .bind(format_timestamp(from))
        .bind(format_timestamp(to))
        .fetch_all(self.db.pool())
        .await?;

        let mut shifts = Vec::with_capacity(rows.len());
        for row in &rows {
            let entry = to_entry(row)?;
            let breaks = self.breaks_for(entry.id).await?;
            shifts.push(Shift { entry, breaks });
        }
        Ok(shifts)
    }

    /// When the user's most recent finished shift ended, if they have one.
    async fn last_shift_end(&self, user: &User) -> Result<Option<DateTime<Utc>>> {
        // Lexical order is chronological for fixed-width UTC timestamps.
        let latest: Option<String> = sqlx::query_scalar(
            "SELECT ended_at FROM time_entries \
             WHERE user_id = $1 AND ended_at IS NOT NULL \
             ORDER BY ended_at DESC LIMIT 1",
        )
        .bind(user.id)
        .fetch_optional(self.db.pool())
        .await?;

        parse_optional("ended_at", latest)
    }

    async fn open_break(&self, time_entry_id: i64) -> Result<Option<Break>> {
        let row = sqlx::query(
            "SELECT id, time_entry_id, started_at, ended_at, created_at, updated_at \
             FROM breaks WHERE time_entry_id = $1 AND ended_at IS NULL",
        )
        .bind(time_entry_id)
        .fetch_optional(self.db.pool())
        .await?;

        row.as_ref().map(to_break).transpose()
    }

    async fn breaks_for(&self, time_entry_id: i64) -> Result<Vec<Break>> {
        let rows = sqlx::query(
            "SELECT id, time_entry_id, started_at, ended_at, created_at, updated_at \
             FROM breaks WHERE time_entry_id = $1 ORDER BY started_at, id",
        )
        .bind(time_entry_id)
        .fetch_all(self.db.pool())
        .await?;

        rows.iter().map(to_break).collect()
    }
}

/// The instant at which a wall-clock time occurred on a given date, in a given zone.
///
/// People enter times as they read them off a clock; the database stores instants. Between
/// the two sits the one hour a year that happens twice and the one that never happens at
/// all, which is why this returns a `Result` rather than a `DateTime`.
pub fn local_datetime<Tz: TimeZone>(
    date: NaiveDate,
    time: NaiveTime,
    zone: &Tz,
) -> Result<DateTime<Utc>> {
    resolve_local(zone.from_local_datetime(&date.and_time(time)), date, time)
}

/// The first instant at or after `since` at which the wall clock in `zone` reads `time`:
/// on `since`'s own day if the clock had not yet passed `time` then, otherwise the next day.
///
/// This is how a typed time is read when there is something to read it against. Someone
/// who forgot to clock out yesterday types the time they left, and the open shift already
/// says which day that was; a night shift's morning end lands on the morning after.
///
/// The comparison is to the minute, because that is all a typed time can say: a shift that
/// began at 08:15:40 and is closed at "08:15" stays on the same day, where the repository
/// then refuses it as too early rather than this quietly moving it a day on.
pub fn next_occurrence<Tz: TimeZone>(
    since: DateTime<Utc>,
    time: NaiveTime,
    zone: &Tz,
) -> Result<DateTime<Utc>> {
    let local = since.with_timezone(zone).naive_local();
    let floor = NaiveTime::from_hms_opt(local.hour(), local.minute(), 0)
        .expect("an hour and minute read off a clock are valid");

    // Decided on the wall clock rather than by resolving both days, so a time the clocks
    // skipped on `since`'s day is not an error when it is the next day that is meant.
    let date = if time >= floor {
        local.date()
    } else {
        local.date().succ_opt().ok_or_else(|| {
            Error::StoredData(format!(
                "{since} is at the end of the representable calendar"
            ))
        })?
    };
    local_datetime(date, time, zone)
}

fn resolve_local<Tz: TimeZone>(
    found: MappedLocalTime<DateTime<Tz>>,
    date: NaiveDate,
    time: NaiveTime,
) -> Result<DateTime<Utc>> {
    match found {
        MappedLocalTime::Single(at) => Ok(at.with_timezone(&Utc)),

        // Clocks went back, so the wall clock read this time twice. Take the first: it is
        // the earlier instant, so a shift starting then is never recorded as shorter than
        // it was, and it is what someone glancing at the clock would have meant.
        MappedLocalTime::Ambiguous(first, _) => Ok(first.with_timezone(&Utc)),

        // Clocks went forward over it; there is no instant to record.
        MappedLocalTime::None => Err(Error::ImpossibleLocalTime { date, time }),
    }
}

/// Refuse a time that precedes a moment it has to follow.
///
/// The CHECK constraints catch the within-row case (an interval ending before it starts), but
/// as raw SQL error text; everything across rows they cannot see at all.
fn not_before(at: DateTime<Utc>, limit: DateTime<Utc>, boundary: Boundary) -> Result<()> {
    if at < limit {
        return Err(Error::TooEarly {
            at,
            limit,
            boundary,
        });
    }
    Ok(())
}

/// When the latest finished break ended.
fn last_break_end(breaks: &[Break]) -> Option<DateTime<Utc>> {
    breaks.iter().filter_map(|b| b.ended_at).max()
}

/// Written with an explicit format string so the `Z` suffix matches what the CHECK
/// constraints expect; chrono's `to_rfc3339` would emit `+00:00` instead.
fn format_timestamp(at: DateTime<Utc>) -> String {
    at.format(ISO_TIMESTAMP).to_string()
}

/// Read back with the RFC 3339 parser, which accepts that spelling and reports better
/// errors than a format string would. The asymmetry with `format_timestamp` is deliberate.
fn parse_timestamp(field: &str, raw: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|e| Error::StoredData(format!("{field} '{raw}' is not a timestamp: {e}")))
}

fn parse_optional(field: &str, raw: Option<String>) -> Result<Option<DateTime<Utc>>> {
    raw.map(|value| parse_timestamp(field, &value)).transpose()
}

fn to_entry(row: &AnyRow) -> Result<TimeEntry> {
    Ok(TimeEntry {
        id: row.try_get("id")?,
        user_id: row.try_get("user_id")?,
        started_at: parse_timestamp("started_at", &row.try_get::<String, _>("started_at")?)?,
        ended_at: parse_optional("ended_at", row.try_get("ended_at")?)?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn to_break(row: &AnyRow) -> Result<Break> {
    Ok(Break {
        id: row.try_get("id")?,
        time_entry_id: row.try_get("time_entry_id")?,
        started_at: parse_timestamp("started_at", &row.try_get::<String, _>("started_at")?)?,
        ended_at: parse_optional("ended_at", row.try_get("ended_at")?)?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        chrono::NaiveDate::from_ymd_opt(2026, 9, 22)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
            .and_utc()
    }

    fn entry(started: DateTime<Utc>, ended: Option<DateTime<Utc>>) -> TimeEntry {
        TimeEntry {
            id: 1,
            user_id: 1,
            started_at: started,
            ended_at: ended,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn taken(started: DateTime<Utc>, ended: Option<DateTime<Utc>>) -> Break {
        Break {
            id: 1,
            time_entry_id: 1,
            started_at: started,
            ended_at: ended,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn a_wall_clock_time_becomes_the_instant_it_names() {
        // +02:00, as Berlin is in summer.
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        let date = chrono::NaiveDate::from_ymd_opt(2026, 9, 22).unwrap();
        let time = chrono::NaiveTime::from_hms_opt(8, 15, 0).unwrap();

        let instant = local_datetime(date, time, &zone).expect("an ordinary day");
        assert_eq!(instant, at(6, 15), "08:15 local is 06:15 UTC at +02:00");
    }

    #[test]
    fn the_hour_that_happens_twice_resolves_to_its_first_occurrence() {
        let earlier = at(0, 30);
        let later = at(1, 30);
        let date = chrono::NaiveDate::from_ymd_opt(2026, 10, 25).unwrap();
        let time = chrono::NaiveTime::from_hms_opt(2, 30, 0).unwrap();

        let resolved = resolve_local(MappedLocalTime::Ambiguous(earlier, later), date, time)
            .expect("ambiguous is still recordable");
        assert_eq!(resolved, earlier);
    }

    #[test]
    fn the_hour_that_never_happens_is_refused() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        let time = chrono::NaiveTime::from_hms_opt(2, 30, 0).unwrap();

        let err = resolve_local(MappedLocalTime::<DateTime<Utc>>::None, date, time)
            .expect_err("that time did not exist");
        match err {
            Error::ImpossibleLocalTime { date: d, time: t } => {
                assert_eq!((d, t), (date, time));
            }
            other => panic!("expected ImpossibleLocalTime, got: {other}"),
        }
    }

    #[test]
    fn a_typed_time_is_read_as_the_first_one_after_the_anchor() {
        // +02:00, so 08:00 local on the 22nd is at(6, 0).
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        let time = |h, m| chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap();
        let started = at(6, 0);

        let same_day = next_occurrence(started, time(17, 0), &zone).expect("resolvable");
        assert_eq!(
            same_day,
            at(15, 0),
            "17:00 after an 08:00 start is that afternoon"
        );

        let next_day = next_occurrence(started, time(6, 0), &zone).expect("resolvable");
        assert_eq!(
            next_day,
            at(4, 0) + TimeDelta::days(1),
            "06:00 after an 08:00 start is the next morning"
        );
    }

    #[test]
    fn the_anchors_own_minute_stays_on_its_day() {
        let zone = chrono::FixedOffset::east_opt(0).unwrap();
        let started = at(8, 15) + TimeDelta::seconds(40);
        let time = chrono::NaiveTime::from_hms_opt(8, 15, 0).unwrap();

        // Earlier than the anchor by seconds, so the repository refuses it as too early --
        // which says what is wrong, where rolling over to tomorrow would hide it.
        assert_eq!(next_occurrence(started, time, &zone).unwrap(), at(8, 15));
    }

    #[test]
    fn an_interval_is_open_until_it_ends() {
        let open = entry(at(8, 15), None);
        assert!(open.is_open());
        assert_eq!(open.duration(), None);

        let closed = entry(at(8, 15), Some(at(17, 3)));
        assert!(!closed.is_open());
        assert_eq!(closed.duration(), Some(TimeDelta::minutes(528)));
    }

    #[test]
    fn worked_time_is_the_shift_less_its_breaks() {
        let shift = Shift {
            entry: entry(at(8, 15), Some(at(17, 3))),
            breaks: vec![
                taken(at(10, 0), Some(at(10, 15))),
                taken(at(12, 30), Some(at(13, 0))),
            ],
        };

        // Closed, so `now` is ignored: the totals are measured to the shift's own end.
        let irrelevant = at(23, 59);
        assert_eq!(shift.elapsed(irrelevant), TimeDelta::minutes(528));
        assert_eq!(shift.break_time(irrelevant), TimeDelta::minutes(45));
        assert_eq!(shift.worked(irrelevant), TimeDelta::minutes(528 - 45));
        assert_eq!(shift.open_break(), None);
    }

    #[test]
    fn an_open_shift_counts_up_to_now_including_a_running_break() {
        let shift = Shift {
            entry: entry(at(8, 15), None),
            breaks: vec![taken(at(10, 0), Some(at(10, 15))), taken(at(12, 30), None)],
        };
        let now = at(13, 0);

        assert_eq!(shift.elapsed(now), TimeDelta::minutes(285));
        assert_eq!(
            shift.break_time(now),
            TimeDelta::minutes(45),
            "15m finished plus 30m of the break still running"
        );
        assert_eq!(shift.worked(now), TimeDelta::minutes(285 - 45));
        assert_eq!(shift.open_break().map(|b| b.started_at), Some(at(12, 30)));
    }

    #[test]
    fn an_open_shift_grows_as_time_passes() {
        let shift = Shift {
            entry: entry(at(8, 15), None),
            breaks: vec![],
        };

        assert_eq!(shift.worked(at(9, 15)), TimeDelta::hours(1));
        assert_eq!(shift.worked(at(10, 15)), TimeDelta::hours(2));
    }

    #[test]
    fn a_shift_without_breaks_is_worked_in_full() {
        let shift = Shift {
            entry: entry(at(8, 15), Some(at(17, 3))),
            breaks: vec![],
        };
        assert_eq!(shift.break_time(at(23, 59)), TimeDelta::zero());
        assert_eq!(shift.worked(at(23, 59)), TimeDelta::minutes(528));
    }
}
