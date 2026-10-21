//! Work-time statistics: how a stretch of time went, measured against what was agreed.
//!
//! Only the week is built so far. Everything here is pure computation over shifts and
//! contracts the caller has already read, so it can be tested without a database and reused
//! by a monthly or daily view later.
//!
//! The rules, all decided rather than incidental:
//!
//! - A week is Monday to Sunday in local time, as ISO 8601 counts it.
//! - A shift belongs wholly to the local day it *started*: one that runs past midnight into
//!   Monday stays in the week it began. Shifts are never split.
//! - A shift still running counts up to `now`, like every other [`Shift`] total.
//! - A contract owes its weekly hours prorated by the workdays (Monday to Friday) it is in
//!   force that week, so one starting on a Wednesday owes three fifths.
//! - Means are per day worked -- a local day with at least one shift -- not per shift.

use std::collections::BTreeSet;

use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};

use crate::contracts::{Centihours, Contract};
use crate::error::Result;
use crate::time::{Shift, local_datetime};

/// Monday to Friday: the days a contract's weekly hours are spread over.
const WORKDAYS: u8 = 5;

/// An ISO week, Monday to Sunday.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Week {
    monday: NaiveDate,
}

impl Week {
    /// The week `day` falls in.
    pub fn containing(day: NaiveDate) -> Self {
        let back = u64::from(day.weekday().num_days_from_monday());
        Self {
            monday: day
                .checked_sub_days(Days::new(back))
                .expect("the Monday before a representable day is representable"),
        }
    }

    /// The week `weeks` before this one, or `None` beyond the start of the calendar.
    pub fn earlier(self, weeks: u32) -> Option<Self> {
        self.monday
            .checked_sub_days(Days::new(7 * u64::from(weeks)))
            .map(|monday| Self { monday })
    }

    pub fn monday(&self) -> NaiveDate {
        self.monday
    }

    pub fn sunday(&self) -> NaiveDate {
        self.day(6)
    }

    /// The ISO week number, 1 to 53.
    pub fn number(&self) -> u32 {
        self.monday.iso_week().week()
    }

    /// The year the ISO week belongs to, which near New Year is not always the calendar
    /// year of every day in it.
    pub fn year(&self) -> i32 {
        self.monday.iso_week().year()
    }

    /// Monday to Friday.
    pub fn workdays(&self) -> impl Iterator<Item = NaiveDate> + '_ {
        (0..u64::from(WORKDAYS)).map(|i| self.day(i))
    }

    /// The instants the week spans in `zone`: local Monday midnight, up to but not including
    /// the next one.
    pub fn bounds<Tz: TimeZone>(&self, zone: &Tz) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
        Ok((
            local_datetime(self.monday, NaiveTime::MIN, zone)?,
            local_datetime(self.day(7), NaiveTime::MIN, zone)?,
        ))
    }

    fn day(&self, offset: u64) -> NaiveDate {
        self.monday
            .checked_add_days(Days::new(offset))
            .expect("a week that could be named can be counted through")
    }
}

/// What one contract owes in a given week.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractShare {
    pub contract: Contract,
    /// Workdays of the week the contract is in force, 1 to 5.
    pub days_in_force: u8,
    /// The contract's weekly hours prorated by those days.
    pub hours: Centihours,
}

/// The contract's weekly hours prorated by the workdays of `week` it is in force: how many
/// days, and how many hours those owe. A remainder is rounded half up to the hundredth, as
/// the weekly hours themselves are -- three fifths of 25.03 is 15.018, which owes 15.02.
pub fn prorated_hours(contract: &Contract, week: &Week) -> (u8, Centihours) {
    let days = week
        .workdays()
        .filter(|day| contract.is_active_on(*day))
        .count();
    let days = u8::try_from(days).expect("at most five workdays");
    // Remainders run 0 to 4 fifths; adding 2 rounds 3 and 4 up and the rest down.
    let owed = (contract.weekly_hours.0 * i64::from(days) + 2) / i64::from(WORKDAYS);
    (days, Centihours(owed))
}

/// How a week went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeeklyStats {
    pub week: Week,
    pub shifts: usize,
    /// Local days with at least one shift starting on them.
    pub days_worked: usize,
    pub worked: TimeDelta,
    pub break_time: TimeDelta,
    /// `None` when nothing was worked, rather than a division by zero.
    pub mean_worked: Option<TimeDelta>,
    pub mean_break: Option<TimeDelta>,
    /// The clock-ins with the earliest and latest local time of day.
    pub earliest_start: Option<DateTime<Utc>>,
    pub latest_start: Option<DateTime<Utc>>,
    /// The same for clock-outs; a shift still running has none yet.
    pub earliest_end: Option<DateTime<Utc>>,
    pub latest_end: Option<DateTime<Utc>>,
    /// A shift is still open, so the totals will grow.
    pub running: bool,
    /// The contracts in force on at least one workday, earliest first.
    pub contracts: Vec<ContractShare>,
    /// What the contracts owe this week, all together.
    pub target: Centihours,
}

impl WeeklyStats {
    /// Worked time less the target: positive is overtime, negative is still owed.
    pub fn difference(&self) -> TimeDelta {
        self.worked - self.target.as_duration()
    }
}

/// The statistics for `week`, from the shifts that started in it and the user's contracts.
///
/// `shifts` is taken as given -- the caller reads those that started within
/// [`Week::bounds`] -- while `contracts` may be all of them: those not in force on any
/// workday of the week are left out here. `zone` decides what "time of day" means for the
/// earliest and latest clock-ins and clock-outs, and which day a shift counts on.
pub fn weekly<Tz: TimeZone>(
    week: Week,
    shifts: &[Shift],
    contracts: &[Contract],
    now: DateTime<Utc>,
    zone: &Tz,
) -> WeeklyStats {
    let local_day = |at: DateTime<Utc>| at.with_timezone(zone).date_naive();
    let time_of_day = |at: &DateTime<Utc>| (at.with_timezone(zone).time(), *at);

    let worked = sum(shifts.iter().map(|s| s.worked(now)));
    let break_time = sum(shifts.iter().map(|s| s.break_time(now)));
    let days_worked = shifts
        .iter()
        .map(|s| local_day(s.entry.started_at))
        .collect::<BTreeSet<_>>()
        .len();
    let per_day = |total: TimeDelta| {
        let days = i32::try_from(days_worked).expect("a week has few enough days");
        (days > 0).then(|| total / days)
    };

    let starts: Vec<_> = shifts.iter().map(|s| s.entry.started_at).collect();
    let ends: Vec<_> = shifts.iter().filter_map(|s| s.entry.ended_at).collect();

    let contracts: Vec<_> = contracts
        .iter()
        .filter_map(|contract| {
            let (days_in_force, hours) = prorated_hours(contract, &week);
            (days_in_force > 0).then(|| ContractShare {
                contract: contract.clone(),
                days_in_force,
                hours,
            })
        })
        .collect();

    WeeklyStats {
        week,
        shifts: shifts.len(),
        days_worked,
        worked,
        break_time,
        mean_worked: per_day(worked),
        mean_break: per_day(break_time),
        earliest_start: starts.iter().min_by_key(|at| time_of_day(at)).copied(),
        latest_start: starts.iter().max_by_key(|at| time_of_day(at)).copied(),
        earliest_end: ends.iter().min_by_key(|at| time_of_day(at)).copied(),
        latest_end: ends.iter().max_by_key(|at| time_of_day(at)).copied(),
        running: shifts.iter().any(|s| s.entry.is_open()),
        target: contracts.iter().map(|share| share.hours).sum(),
        contracts,
    }
}

fn sum(lengths: impl Iterator<Item = TimeDelta>) -> TimeDelta {
    lengths.fold(TimeDelta::zero(), |total, d| total + d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{FULL_TIME_HOURS, weekly_hours};
    use crate::time::{Break, TimeEntry};
    use chrono::FixedOffset;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    /// The week of Mon 19 Oct 2026.
    fn week() -> Week {
        Week::containing(day(2026, 10, 21))
    }

    /// +02:00, as Berlin is in summer.
    fn zone() -> FixedOffset {
        FixedOffset::east_opt(2 * 3600).unwrap()
    }

    /// Local wall-clock time at +02:00 on October `d`, as a UTC instant.
    fn local(d: u32, h: u32, m: u32) -> DateTime<Utc> {
        local_datetime(
            day(2026, 10, d),
            NaiveTime::from_hms_opt(h, m, 0).unwrap(),
            &zone(),
        )
        .unwrap()
    }

    type Span = (DateTime<Utc>, Option<DateTime<Utc>>);

    fn shift((started, ended): Span, breaks: &[Span]) -> Shift {
        Shift {
            entry: TimeEntry {
                id: 1,
                user_id: 1,
                started_at: started,
                ended_at: ended,
                created_at: String::new(),
                updated_at: String::new(),
            },
            breaks: breaks
                .iter()
                .map(|(from, to)| Break {
                    id: 1,
                    time_entry_id: 1,
                    started_at: *from,
                    ended_at: *to,
                    created_at: String::new(),
                    updated_at: String::new(),
                })
                .collect(),
        }
    }

    fn contract(id: i64, factor: u8, start: NaiveDate, end: Option<NaiveDate>) -> Contract {
        Contract {
            id,
            user_id: 1,
            start_date: start,
            end_date: end,
            factor,
            full_time_hours: FULL_TIME_HOURS,
            weekly_hours: weekly_hours(FULL_TIME_HOURS, factor),
            full_time_vacation_days: 30,
            vacation_days: 30,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn a_week_runs_from_monday_to_sunday() {
        for d in 19..=25 {
            assert_eq!(
                Week::containing(day(2026, 10, d)).monday(),
                day(2026, 10, 19)
            );
        }
        assert_eq!(week().sunday(), day(2026, 10, 25));
        assert_eq!(week().number(), 43);
        assert_eq!(week().workdays().last(), Some(day(2026, 10, 23)));
    }

    #[test]
    fn going_back_crosses_the_year_into_the_right_iso_week() {
        // Mon 4 Jan 2027 is in week 1; the week before began Mon 28 Dec 2026, week 53.
        let first = Week::containing(day(2027, 1, 6));
        assert_eq!((first.year(), first.number()), (2027, 1));

        let before = first.earlier(1).unwrap();
        assert_eq!(before.monday(), day(2026, 12, 28));
        assert_eq!((before.year(), before.number()), (2026, 53));
        assert_eq!(first.earlier(0), Some(first));
    }

    #[test]
    fn a_week_spans_local_midnight_to_local_midnight() {
        let (from, to) = week().bounds(&zone()).unwrap();
        assert_eq!(from, local(19, 0, 0));
        assert_eq!(to, local(26, 0, 0));
        assert_eq!(to - from, TimeDelta::days(7));
    }

    #[test]
    fn a_contract_in_force_all_week_owes_its_weekly_hours() {
        let c = contract(1, 65, day(2026, 1, 1), None);
        assert_eq!(prorated_hours(&c, &week()), (5, Centihours(2503)));
    }

    #[test]
    fn a_contract_starting_midweek_owes_its_share_rounded_half_up() {
        // From Wednesday: three of five workdays. 25.03 x 3/5 is 15.018 -> 15.02.
        let c = contract(1, 65, day(2026, 10, 21), None);
        assert_eq!(prorated_hours(&c, &week()), (3, Centihours(1502)));

        // Ending on Tuesday: two days. 25.03 x 2/5 is 10.012 -> 10.01.
        let c = contract(1, 65, day(2026, 1, 1), Some(day(2026, 10, 20)));
        assert_eq!(prorated_hours(&c, &week()), (2, Centihours(1001)));

        // Starting on Saturday: nothing owed this week.
        let c = contract(1, 65, day(2026, 10, 24), None);
        assert_eq!(prorated_hours(&c, &week()), (0, Centihours(0)));
    }

    #[test]
    fn overlapping_contracts_add_up_and_those_not_in_force_drop_out() {
        let contracts = [
            contract(1, 100, day(2026, 1, 1), Some(day(2026, 6, 30))),
            contract(2, 65, day(2026, 7, 1), None),
            contract(3, 20, day(2026, 10, 21), None),
        ];
        let stats = weekly(week(), &[], &contracts, local(25, 12, 0), &zone());

        let ids: Vec<_> = stats.contracts.iter().map(|s| s.contract.id).collect();
        assert_eq!(ids, [2, 3]);
        // 25.03 + 7.70 x 3/5 = 25.03 + 4.62.
        assert_eq!(stats.target, Centihours(2965));
    }

    #[test]
    fn an_empty_week_has_no_means_and_owes_everything() {
        let contracts = [contract(1, 100, day(2026, 1, 1), None)];
        let stats = weekly(week(), &[], &contracts, local(25, 12, 0), &zone());

        assert_eq!(stats.shifts, 0);
        assert_eq!(stats.days_worked, 0);
        assert_eq!(stats.mean_worked, None);
        assert_eq!(stats.mean_break, None);
        assert_eq!(stats.earliest_start, None);
        assert_eq!(stats.latest_end, None);
        assert!(!stats.running);
        assert_eq!(stats.difference(), -TimeDelta::minutes(38 * 60 + 30));
    }

    #[test]
    fn totals_and_means_are_per_day_worked() {
        let shifts = [
            // Monday, in two parts: one day worked, not two.
            shift((local(19, 8, 0), Some(local(19, 12, 0))), &[]),
            shift(
                (local(19, 13, 0), Some(local(19, 17, 0))),
                &[(local(19, 15, 0), Some(local(19, 15, 30)))],
            ),
            // Tuesday.
            shift(
                (local(20, 9, 0), Some(local(20, 17, 30))),
                &[(local(20, 12, 0), Some(local(20, 12, 30)))],
            ),
        ];
        let contracts = [contract(1, 50, day(2026, 1, 1), None)];
        let stats = weekly(week(), &shifts, &contracts, local(25, 12, 0), &zone());

        assert_eq!(stats.shifts, 3);
        assert_eq!(stats.days_worked, 2);
        // Monday 4h + 3h30m, Tuesday 8h: 15h30m worked, 1h of breaks.
        assert_eq!(stats.worked, TimeDelta::minutes(15 * 60 + 30));
        assert_eq!(stats.break_time, TimeDelta::hours(1));
        assert_eq!(stats.mean_worked, Some(TimeDelta::minutes(7 * 60 + 45)));
        assert_eq!(stats.mean_break, Some(TimeDelta::minutes(30)));
        // 19.25 h owed, exactly 19h 15m.
        assert_eq!(
            stats.difference(),
            TimeDelta::minutes(15 * 60 + 30) - TimeDelta::minutes(19 * 60 + 15)
        );
    }

    #[test]
    fn earliest_and_latest_go_by_local_time_of_day() {
        let shifts = [
            shift((local(19, 9, 10), Some(local(19, 18, 5))), &[]),
            shift((local(20, 7, 52), Some(local(20, 16, 0))), &[]),
            // A night shift: the latest clock-in, and the earliest clock-out, the next
            // morning -- time of day, not instant, decides.
            shift((local(22, 22, 0), Some(local(23, 6, 0))), &[]),
        ];
        let stats = weekly(week(), &shifts, &[], local(25, 12, 0), &zone());

        assert_eq!(stats.earliest_start, Some(local(20, 7, 52)));
        assert_eq!(stats.latest_start, Some(local(22, 22, 0)));
        assert_eq!(stats.earliest_end, Some(local(23, 6, 0)));
        assert_eq!(stats.latest_end, Some(local(19, 18, 5)));
        // The night shift counts on Thursday, the day it began.
        assert_eq!(stats.days_worked, 3);
    }

    #[test]
    fn a_running_shift_counts_up_to_now_and_has_no_clock_out() {
        let shifts = [
            shift((local(19, 8, 0), Some(local(19, 16, 0))), &[]),
            shift(
                (local(20, 8, 0), None),
                &[
                    (local(20, 10, 0), Some(local(20, 10, 15))),
                    (local(20, 12, 0), None),
                ],
            ),
        ];
        let stats = weekly(week(), &shifts, &[], local(20, 12, 30), &zone());

        assert!(stats.running);
        // Tuesday so far: 4h30m elapsed, 45m of breaks, one of them still running.
        assert_eq!(stats.break_time, TimeDelta::minutes(45));
        assert_eq!(stats.worked, TimeDelta::hours(8) + TimeDelta::minutes(225));
        assert_eq!(stats.earliest_end, Some(local(19, 16, 0)));
        assert_eq!(stats.latest_end, Some(local(19, 16, 0)));
        assert_eq!(
            stats.latest_start,
            Some(local(20, 8, 0)),
            "a tie on the clock goes to the later day"
        );
    }
}
