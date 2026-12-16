//! `mhr` -- terminal front end for the mhr library.
//!
//! Each functional module of the system gets one subcommand. This file should stay thin:
//! argument parsing, prompting and printing only, with the work itself in the library.

use std::io::{self, BufRead, Write};

use anyhow::Context;
use chrono::{DateTime, Local, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use clap::{ArgGroup, Args, Parser, Subcommand};
use mhr::contracts::{self, Centihours, Contract, Contracts, NewContract};
use mhr::db::{Update, config};
use mhr::stats::{self, Week, WeeklyStats};
use mhr::time::{Shift, TimeEntries, local_datetime, next_occurrence};
use mhr::users::{Invalid, NewUser, Users, validate};
use mhr::{Boundary, Db, Error};

#[derive(Debug, Parser)]
#[command(name = "mhr", version, about = "Modular human resource system")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Inspect and migrate the mhr database
    Db {
        #[command(subcommand)]
        command: DbCommand,
    },
    /// Register a new user
    Register,

    /// Start a shift
    #[command(name = "clockin", alias = "clock-in")]
    Clockin {
        #[command(flatten)]
        at: At,
    },

    /// End the current shift
    #[command(name = "clockout", alias = "clock-out")]
    Clockout {
        #[command(flatten)]
        at: At,
    },

    /// Show the shift in progress
    Shift,

    /// Take a break during the current shift
    Break {
        #[command(subcommand)]
        command: BreakCommand,
    },

    /// Record and list work-time contracts
    Contract {
        #[command(subcommand)]
        command: ContractCommand,
    },

    /// Work-time statistics: worked time against the contracts, means, start and end times
    Stats(StatsArgs),
}

/// `mhr stats`: which span to report on. Only the week exists so far.
#[derive(Debug, Args)]
#[command(group(ArgGroup::new("scope").args(["weekly", "monthly", "daily"])))]
struct StatsArgs {
    /// Report on a week, Monday to Sunday (the default)
    #[arg(short, long)]
    weekly: bool,
    /// Report on a month (not implemented yet)
    #[arg(short, long)]
    monthly: bool,
    /// Report on a day (not implemented yet)
    #[arg(short, long)]
    daily: bool,
    /// Go back this many weeks: 0 is this week, 1 is last week
    #[arg(long, value_name = "N", default_value_t = 0)]
    ago: u32,
}

impl StatsArgs {
    /// The week to report on, counted back from `today` -- or an error for a scope that is
    /// not built yet, decided before anything is read.
    fn week(&self, today: NaiveDate) -> anyhow::Result<Week> {
        anyhow::ensure!(!self.monthly, "monthly stats are not implemented yet");
        anyhow::ensure!(!self.daily, "daily stats are not implemented yet");
        Week::containing(today)
            .earlier(self.ago)
            .with_context(|| format!("{} weeks ago is before the calendar begins", self.ago))
    }
}

#[derive(Debug, Subcommand)]
enum ContractCommand {
    /// Record a new contract
    Add,
    /// List every contract, marking those in force today
    List,
}

#[derive(Debug, Subcommand)]
enum BreakCommand {
    /// Begin a break
    Start {
        #[command(flatten)]
        at: At,
    },
    /// Return from a break
    End {
        #[command(flatten)]
        at: At,
    },
}

/// `--time HH:MM`, shared by every command that records a moment.
#[derive(Debug, Args)]
struct At {
    /// Record this time instead of now, as 24-hour HH:MM (e.g. 08:15). Clocking in, it
    /// means today; otherwise the first such time after the shift or break began, so a
    /// shift left open overnight can be closed on the day it really ended
    #[arg(short, long, value_parser = parse_clock_time)]
    time: Option<NaiveTime>,
}

/// What a recorded time is read against: the start of the shift or break it belongs to.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    at: DateTime<Utc>,
    boundary: Boundary,
}

/// Longer than any shift or break, so an anchor this old means something was left open.
const LEFT_OPEN: TimeDelta = TimeDelta::hours(24);

impl At {
    /// The instant to record: now, or the typed time read against `anchor` -- today when
    /// there is none, which is clocking in.
    fn resolve(&self, anchor: Option<Anchor>) -> anyhow::Result<DateTime<Utc>> {
        let now = Utc::now();
        match self.time {
            Some(time) => backdate(time, anchor.map(|a| a.at), now, &Local),
            None => {
                if let Some(anchor) = anchor {
                    left_open(anchor, now)?;
                }
                Ok(now)
            }
        }
    }

    /// Whether the time was typed rather than read off the clock, which decides how an
    /// out-of-order time is explained.
    fn typed(&self) -> bool {
        self.time.is_some()
    }
}

#[derive(Debug, Subcommand)]
enum DbCommand {
    /// Apply any migrations that have not run yet
    Migrate,
    /// Show the database location and its migration state
    Info,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Db { command } => run_db(command).await,
        Command::Register => run_register().await,
        Command::Clockin { at } => run_clockin(at).await,
        Command::Clockout { at } => run_clockout(at).await,
        Command::Shift => run_shift().await,
        Command::Break { command } => run_break(command).await,
        Command::Contract { command } => run_contract(command).await,
        Command::Stats(args) => run_stats(args).await,
    }
}

async fn run_db(command: DbCommand) -> anyhow::Result<()> {
    let url = config::resolve_url()?;
    let db = Db::connect(&url)
        .await
        .with_context(|| format!("connecting to {}", config::describe(&url)))?;

    match command {
        DbCommand::Migrate => {
            let pending: Vec<_> = db
                .migration_status()
                .await?
                .into_iter()
                .filter(|m| !m.applied)
                .collect();

            if pending.is_empty() {
                println!("Already up to date: {}", config::describe(&url));
            } else {
                let update = db.update(Utc::now()).await.context("applying migrations")?;
                if let Some(notice) = update_notice(&update) {
                    eprintln!("{notice}");
                }
                println!("Migrated {}:", config::describe(&url));
                for m in &pending {
                    println!("  applied {:04} {}", m.version, m.description);
                }
            }
        }
        DbCommand::Info => {
            println!("Database: {}", config::describe(&url));
            println!("Set {} to point mhr elsewhere.", config::DATABASE_URL_ENV);
            println!("\nMigrations:");
            for m in db.migration_status().await? {
                let mark = if m.applied { "applied" } else { "pending" };
                println!("  {mark} {:04} {}", m.version, m.description);
            }
        }
    }

    db.close().await;
    Ok(())
}

/// Prompt for a new user and store them.
async fn run_register() -> anyhow::Result<()> {
    let url = config::resolve_url()?;
    let db = Db::connect(&url)
        .await
        .with_context(|| format!("connecting to {}", config::describe(&url)))?;
    ensure_migrated(&db, &url).await?;

    let stdin = io::stdin();
    let new_user = prompt_for_user(
        &mut stdin.lock(),
        &mut io::stdout(),
        Local::now().date_naive(),
    )?;

    let user = Users::new(&db).insert(&new_user).await?;
    db.close().await;

    println!(
        "\nRegistered {} as #{} (personnel number {}).",
        user.full_name(),
        user.id,
        user.personnel_number
    );
    Ok(())
}

/// Create or update the database before a command uses it, saying so if a copy was saved.
///
/// Comes before any prompting: on a server it refuses instead, and nobody should fill in a
/// form whose answers cannot be stored.
async fn ensure_migrated(db: &Db, url: &str) -> anyhow::Result<()> {
    let update = match db.make_ready(Utc::now()).await {
        Err(Error::PendingMigrations { count }) => anyhow::bail!(
            "{} has {count} migration(s) still to apply. Run `mhr db migrate` first.",
            config::describe(url),
        ),
        result => result?,
    };
    if let Some(notice) = update_notice(&update) {
        eprintln!("{notice}");
    }
    Ok(())
}

/// What to tell the user about an update: only where the copy of their data is.
fn update_notice(update: &Update) -> Option<String> {
    match update {
        Update::Updated {
            backup: Some(backup),
        } => Some(format!(
            "Updated the database. The previous version is saved as {}.",
            backup.display()
        )),
        Update::None | Update::Created | Update::Updated { backup: None } => None,
    }
}

fn prompt_for_user<R: BufRead, W: Write>(
    input: &mut R,
    output: &mut W,
    today: NaiveDate,
) -> anyhow::Result<NewUser> {
    // Struct fields are evaluated in the order written, which is the order asked.
    Ok(NewUser {
        given_name: ask(input, output, "First name", None, validate::given_name)?,
        family_name: ask(input, output, "Surname", None, validate::family_name)?,
        date_of_birth: ask(input, output, "Date of birth", Some("YYYY-MM-DD"), |s| {
            validate::date_of_birth(s, today)
        })?,
        personnel_number: ask(
            input,
            output,
            "Personnel number",
            None,
            validate::personnel_number,
        )?,
        email: ask(input, output, "Email address", None, validate::email)?,
        phone: ask(
            input,
            output,
            "Phone number",
            Some("optional"),
            validate::phone,
        )?,
    })
}

/// Ask for one field, repeating until the answer validates.
///
/// Re-prompting per field means a typo costs one line rather than the whole form.
fn ask<R, W, T>(
    input: &mut R,
    output: &mut W,
    label: &str,
    hint: Option<&str>,
    validate: impl Fn(&str) -> Result<T, Invalid>,
) -> anyhow::Result<T>
where
    R: BufRead,
    W: Write,
{
    let prompt = match hint {
        Some(hint) => format!("{label} ({hint}): "),
        None => format!("{label}: "),
    };

    loop {
        write!(output, "{prompt}")?;
        output.flush()?;

        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            anyhow::bail!("input ended before a value for '{label}' was given");
        }

        match validate(&line) {
            Ok(value) => return Ok(value),
            Err(problem) => writeln!(output, "  {problem}")?,
        }
    }
}

/// Connect, migrate-check, and find who we are recording for -- the opening move of every
/// command that touches a person's data.
async fn current_context() -> anyhow::Result<(Db, mhr::users::User)> {
    let url = config::resolve_url()?;
    let db = Db::connect(&url)
        .await
        .with_context(|| format!("connecting to {}", config::describe(&url)))?;
    ensure_migrated(&db, &url).await?;
    let user = Users::new(&db).current().await?;
    Ok((db, user))
}

async fn run_clockin(at: At) -> anyhow::Result<()> {
    let (db, user) = current_context().await?;
    let entry = TimeEntries::new(&db)
        .clock_in(&user, at.resolve(None)?)
        .await
        .map_err(|e| explain(e, at.typed()))?;
    db.close().await;

    println!("Clocked in at {}.", clock(entry.started_at));
    Ok(())
}

/// Resolve `--time HH:MM`: the first such time after `since`, or today's when there is no
/// `since` to read it against.
///
/// A time still to come is refused: it is almost always a typo, and recording one would put
/// whatever comes next -- the clock-out, the end of the break -- before it. The exception is
/// a time that only lies ahead because it rolled over to the day after `since`: the person
/// meant `since`'s own day, so that is returned, and the repository refuses it naming the
/// moment it precedes -- "07:00 is before the shift started at 08:00" says what is wrong.
fn backdate<Tz: TimeZone>(
    time: NaiveTime,
    since: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    zone: &Tz,
) -> anyhow::Result<DateTime<Utc>> {
    let resolved = match since {
        None => local_datetime(now.with_timezone(zone).date_naive(), time, zone)?,
        Some(since) => next_occurrence(since, time, zone)?,
    };
    if resolved <= now {
        return Ok(resolved);
    }

    if let Some(since) = since {
        let since_day = since.with_timezone(zone).date_naive();
        if resolved.with_timezone(zone).date_naive() != since_day {
            return Ok(local_datetime(since_day, time, zone)?);
        }
    }
    anyhow::bail!(
        "{} is still to come; `--time` records a time that has already passed",
        time.format("%H:%M")
    )
}

/// Refuse to record *now* against something opened more than a day ago.
///
/// Nobody works a day without a break, so this is a shift or break left open by mistake;
/// recording now would quietly book the whole gap. With `--time` the typed time is read
/// against the anchor, which is what puts it on the right day.
fn left_open(anchor: Anchor, now: DateTime<Utc>) -> anyhow::Result<()> {
    anyhow::ensure!(
        now - anchor.at <= LEFT_OPEN,
        "{} {}, more than a day ago; give the time it really happened with `--time HH:MM`",
        anchor.boundary,
        moment(anchor.at, now),
    );
    Ok(())
}

/// A 24-hour wall clock time: "08:15", "14:56", "3:14".
fn parse_clock_time(raw: &str) -> Result<NaiveTime, String> {
    let value = raw.trim();
    NaiveTime::parse_from_str(value, "%H:%M")
        .map_err(|_| format!("'{value}' is not a 24-hour time like 08:15 or 14:56"))
}

async fn run_clockout(at: At) -> anyhow::Result<()> {
    let (db, user) = current_context().await?;
    let entries = TimeEntries::new(&db);
    let open = entries
        .open_shift(&user)
        .await?
        .ok_or(Error::NotClockedIn)?;

    let shift = entries
        .clock_out(&user, at.resolve(Some(shift_anchor(&open)))?)
        .await
        .map_err(|e| explain(e, at.typed()))?;
    db.close().await;

    let now = Utc::now();
    let ended = shift.entry.ended_at.expect("a closed shift has an end");
    println!("Clocked out {}.", moment(ended, now));
    println!("{}", summarise(&shift, now));
    Ok(())
}

async fn run_break(command: BreakCommand) -> anyhow::Result<()> {
    let (db, user) = current_context().await?;
    let entries = TimeEntries::new(&db);
    let open = entries
        .open_shift(&user)
        .await?
        .ok_or(Error::NotClockedIn)?;

    match command {
        BreakCommand::Start { at } => {
            let taken = entries
                .start_break(&user, at.resolve(Some(shift_anchor(&open)))?)
                .await
                .map_err(|e| explain(e, at.typed()))?;
            db.close().await;
            println!("Break started {}.", moment(taken.started_at, Utc::now()));
        }
        BreakCommand::End { at } => {
            let running = open.open_break().ok_or(Error::NotOnBreak)?;
            let anchor = Anchor {
                at: running.started_at,
                boundary: Boundary::BreakStarted,
            };
            let taken = entries
                .end_break(&user, at.resolve(Some(anchor))?)
                .await
                .map_err(|e| explain(e, at.typed()))?;
            db.close().await;
            let ended = taken.ended_at.expect("a closed break has an end");
            let length = taken.duration().expect("a closed break has a length");
            println!(
                "Break ended {}. ({})",
                moment(ended, Utc::now()),
                humanize(length)
            );
        }
    }
    Ok(())
}

/// Clocking out and starting a break are both read against the start of the shift, not
/// its last break: a time typed inside an earlier break then stays on the shift's day and
/// is refused as overlapping, instead of rolling over to the next day.
fn shift_anchor(shift: &Shift) -> Anchor {
    Anchor {
        at: shift.entry.started_at,
        boundary: Boundary::ShiftStarted,
    }
}

async fn run_shift() -> anyhow::Result<()> {
    let (db, user) = current_context().await?;
    let shift = TimeEntries::new(&db).open_shift(&user).await?;
    db.close().await;

    // Asking and finding nothing is an answer, not a failure: exit 0 either way.
    match shift {
        None => println!("Not clocked in."),
        Some(shift) => print!("{}", describe(&shift, Utc::now())),
    }
    Ok(())
}

/// The full picture of a shift in progress.
fn describe(shift: &Shift, now: DateTime<Utc>) -> String {
    let mut out = format!("Clocked in {}.\n", moment(shift.entry.started_at, now));

    if !shift.breaks.is_empty() {
        out.push_str("\nBreaks:\n");
        for taken in &shift.breaks {
            let (end, length) = match taken.ended_at {
                Some(end) => (clock(end), end - taken.started_at),
                None => ("ongoing".to_string(), now - taken.started_at),
            };
            out.push_str(&format!(
                "  {} - {:<7}  {}\n",
                clock(taken.started_at),
                end,
                humanize(length)
            ));
        }
    }

    let breaks = shift.break_time(now);
    out.push('\n');
    if breaks.is_zero() {
        out.push_str(&format!("On shift {}.\n", humanize(shift.elapsed(now))));
    } else {
        out.push_str(&format!(
            "On shift {}, worked {} ({} break).\n",
            humanize(shift.elapsed(now)),
            humanize(shift.worked(now)),
            humanize(breaks)
        ));
    }
    out
}

/// "Worked 8h 18m (30m break)." -- the breaks clause only when there were any.
fn summarise(shift: &Shift, now: DateTime<Utc>) -> String {
    let breaks = shift.break_time(now);

    if breaks.is_zero() {
        format!("Worked {}.", humanize(shift.worked(now)))
    } else {
        format!(
            "Worked {} ({} break).",
            humanize(shift.worked(now)),
            humanize(breaks)
        )
    }
}

async fn run_contract(command: ContractCommand) -> anyhow::Result<()> {
    let (db, user) = current_context().await?;
    let contracts = Contracts::new(&db);

    match command {
        ContractCommand::Add => {
            let stdin = io::stdin();
            let new_contract = prompt_for_contract(&mut stdin.lock(), &mut io::stdout())?;
            let contract = contracts.insert(&user, &new_contract).await?;
            db.close().await;
            println!(
                "\nRecorded contract #{}: {}.",
                contract.id,
                terms(&contract)
            );
        }
        ContractCommand::List => {
            let all = contracts.for_user(&user).await?;
            db.close().await;
            print!("{}", list(&all, Local::now().date_naive()));
        }
    }
    Ok(())
}

fn prompt_for_contract<R: BufRead, W: Write>(
    input: &mut R,
    output: &mut W,
) -> anyhow::Result<NewContract> {
    let start_date = ask(
        input,
        output,
        "Start date",
        Some("YYYY-MM-DD"),
        contracts::validate::start_date,
    )?;
    let end_date = ask(
        input,
        output,
        "End date",
        Some("blank if open-ended"),
        |s| contracts::validate::end_date(s, start_date),
    )?;
    let factor = ask(
        input,
        output,
        "Factor",
        Some("percent of full time"),
        contracts::validate::factor,
    )?;
    let full_time_hours = ask(
        input,
        output,
        "Full-time hours per week",
        Some(&format!("default {}", contracts::FULL_TIME_HOURS)),
        contracts::validate::full_time_hours,
    )?;
    let full_time_vacation_days = ask(
        input,
        output,
        "Full-time vacation days per year",
        Some(&format!("default {}", contracts::FULL_TIME_VACATION_DAYS)),
        contracts::validate::full_time_vacation_days,
    )?;

    Ok(NewContract {
        start_date,
        end_date,
        factor,
        full_time_hours,
        full_time_vacation_days,
    })
}

/// "65 % from 2026-11-01, open-ended: 25.03 h/week, 20 vacation days/year"
fn terms(contract: &Contract) -> String {
    let period = match contract.end_date {
        Some(end) => format!("from {} to {end}", contract.start_date),
        None => format!("from {}, open-ended", contract.start_date),
    };
    format!(
        "{} % {period}: {} h/week, {} vacation days/year",
        contract.factor, contract.weekly_hours, contract.vacation_days
    )
}

/// Every contract on its own line, those in force on `today` marked, and their hours summed
/// -- contracts can overlap, so what is owed this week is the total over all of them.
fn list(all: &[Contract], today: NaiveDate) -> String {
    if all.is_empty() {
        return "No contracts recorded.\n".to_string();
    }

    let mut out = String::new();
    for contract in all {
        let marker = if contract.is_active_on(today) {
            '*'
        } else {
            ' '
        };
        out.push_str(&format!(
            "{marker} #{:<3} {}\n",
            contract.id,
            terms(contract)
        ));
    }

    let active: Vec<_> = all.iter().filter(|c| c.is_active_on(today)).collect();
    let hours: Centihours = active.iter().map(|c| c.weekly_hours).sum();
    out.push('\n');
    match active.len() {
        0 => out.push_str("No contract is in force today.\n"),
        1 => out.push_str(&format!("* in force today: {hours} h/week.\n")),
        n => out.push_str(&format!(
            "* in force today: {n} contracts, {hours} h/week in all.\n"
        )),
    }
    out
}

async fn run_stats(args: StatsArgs) -> anyhow::Result<()> {
    let week = args.week(Local::now().date_naive())?;
    let (db, user) = current_context().await?;
    let (from, to) = week.bounds(&Local)?;
    let shifts = TimeEntries::new(&db)
        .shifts_started_between(&user, from, to)
        .await?;
    let contracts = Contracts::new(&db).for_user(&user).await?;
    db.close().await;

    let stats = stats::weekly(week, &shifts, &contracts, Utc::now(), &Local);
    print!("{}", report(&stats));
    Ok(())
}

/// Column width of the labels down the left of the report.
const LABEL: usize = 13;

/// The week at a glance: worked against owed, then what a typical day looked like.
fn report(stats: &WeeklyStats) -> String {
    let week = stats.week;
    let mut out = format!(
        "Week {} of {} ({} - {})",
        week.number(),
        week.year(),
        week.monday().format("%a %-d %b"),
        week.sunday().format("%a %-d %b %Y"),
    );
    if stats.running {
        out.push_str(", a shift still running");
    }
    out.push_str(".\n\n");

    if stats.shifts == 0 {
        out.push_str("No shifts recorded this week.\n");
    } else {
        out.push_str(&format!(
            "{:<LABEL$}{} on {} ({})\n",
            "Worked",
            humanize(stats.worked),
            count(stats.days_worked, "day"),
            count(stats.shifts, "shift"),
        ));
    }

    if stats.contracts.is_empty() {
        out.push_str("No contract in force this week.\n");
    } else {
        for (i, share) in stats.contracts.iter().enumerate() {
            let label = if i == 0 { "Contracts" } else { "" };
            let contract = &share.contract;
            out.push_str(&format!(
                "{label:<LABEL$}#{:<3} {:>3} % {:>6} h/week  {}/5 days {:>6} h\n",
                contract.id,
                contract.factor,
                contract.weekly_hours.to_string(),
                share.days_in_force,
                share.hours.to_string(),
            ));
        }
        out.push_str(&format!("{:<LABEL$}{} h\n", "Target", stats.target));
        out.push_str(&format!(
            "{:<LABEL$}{}\n",
            "Difference",
            signed(stats.difference())
        ));
    }

    if let (Some(worked), Some(taken)) = (stats.mean_worked, stats.mean_break) {
        let breaks = if taken.is_zero() {
            "no break".to_string()
        } else {
            format!("{} break", humanize(taken))
        };
        out.push('\n');
        out.push_str(&format!(
            "{:<LABEL$}{} worked, {breaks}\n",
            "Mean per day",
            humanize(worked)
        ));
        out.push_str(&format!(
            "{:<LABEL$}{}\n",
            "Clock-in",
            range(stats.earliest_start, stats.latest_start)
        ));
        out.push_str(&format!(
            "{:<LABEL$}{}\n",
            "Clock-out",
            range(stats.earliest_end, stats.latest_end)
        ));
    }
    out
}

/// "earliest 07:52 (Tue), latest 09:10 (Thu)", or "none yet" while every shift is running.
fn range(earliest: Option<DateTime<Utc>>, latest: Option<DateTime<Utc>>) -> String {
    let on_day = |at: DateTime<Utc>| at.with_timezone(&Local).format("%H:%M (%a)").to_string();
    match (earliest, latest) {
        (Some(earliest), Some(latest)) => {
            format!("earliest {}, latest {}", on_day(earliest), on_day(latest))
        }
        _ => "none yet".to_string(),
    }
}

/// "1 day", "4 days".
fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// A difference with its sign: "+1h 41m", "-45m", "±0m" within a minute either way.
/// `humanize` alone cannot do this: it reads anything not positive as "less than a minute".
fn signed(difference: TimeDelta) -> String {
    match difference.num_minutes() {
        0 => "±0m".to_string(),
        m if m > 0 => format!("+{}", humanize(difference)),
        _ => format!("-{}", humanize(difference.abs())),
    }
}

/// Re-render the errors that carry a bare UTC timestamp, so the reader sees their own clock.
/// The library deliberately does no formatting; this is the front end's half of that.
///
/// `typed` says whether the time came from `--time`. An out-of-order time then means the
/// person typed the wrong one; otherwise the system clock itself went backwards, which is
/// nobody's mistake and needs a different sentence.
fn explain(err: Error, typed: bool) -> anyhow::Error {
    match err {
        Error::AlreadyClockedIn { since } => {
            anyhow::anyhow!("already clocked in since {}", clock(since))
        }
        Error::AlreadyOnBreak { since } => {
            anyhow::anyhow!("already on a break that started at {}", clock(since))
        }
        Error::OpenBreak { since } => anyhow::anyhow!(
            "still on a break that started at {}; run `mhr break end` first",
            clock(since)
        ),
        Error::TooEarly {
            at,
            limit,
            boundary,
        } if typed => anyhow::anyhow!("{} is before {boundary} at {}", clock(at), clock(limit)),
        Error::TooEarly {
            at,
            limit,
            boundary,
        } => anyhow::anyhow!(
            "the clock reads {}, which is before {boundary} at {}; check the system time",
            clock(at),
            clock(limit)
        ),
        other => other.into(),
    }
}

/// A UTC instant as a local wall clock time.
fn clock(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%H:%M").to_string()
}

/// A UTC instant as a local time with the day said whenever it is not today's: "at 17:00",
/// "yesterday at 17:00", "on Mon 12 Oct at 17:00". A time read against a shift left open can
/// land on an earlier day, and the reply is where the person sees which one it was.
fn moment(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let local = at.with_timezone(&Local);
    let today = now.with_timezone(&Local).date_naive();
    let time = local.format("%H:%M");

    if local.date_naive() == today {
        format!("at {time}")
    } else if today.pred_opt() == Some(local.date_naive()) {
        format!("yesterday at {time}")
    } else {
        format!("on {} at {time}", local.format("%a %-d %b"))
    }
}

/// A duration as people say it: "8h 18m", "30m", "8h".
fn humanize(length: TimeDelta) -> String {
    let minutes = length.num_minutes();
    if minutes <= 0 {
        return "less than a minute".to_string();
    }
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 9, 22).unwrap()
    }

    fn run(answers: &str) -> anyhow::Result<(NewUser, String)> {
        let mut input = io::Cursor::new(answers.as_bytes().to_vec());
        let mut output = Vec::new();
        let user = prompt_for_user(&mut input, &mut output, today())?;
        Ok((user, String::from_utf8(output).expect("utf-8")))
    }

    #[test]
    fn only_an_update_with_a_backup_is_announced() {
        assert_eq!(update_notice(&Update::None), None);
        assert_eq!(update_notice(&Update::Created), None);
        assert_eq!(update_notice(&Update::Updated { backup: None }), None);
        assert_eq!(
            update_notice(&Update::Updated {
                backup: Some("/data/mhr-20261216T122033Z.db.bak".into())
            })
            .as_deref(),
            Some(
                "Updated the database. The previous version is saved as \
                 /data/mhr-20261216T122033Z.db.bak."
            )
        );
    }

    #[test]
    fn asks_for_every_field_in_order() {
        let (user, shown) =
            run("Max\nMustermann\n1990-05-17\nP-0001\nmax@example.de\n+49 30 123456\n")
                .expect("all answers valid");

        assert_eq!(user.given_name, "Max");
        assert_eq!(user.family_name, "Mustermann");
        assert_eq!(
            user.date_of_birth,
            NaiveDate::from_ymd_opt(1990, 5, 17).unwrap()
        );
        assert_eq!(user.personnel_number, "P-0001");
        assert_eq!(user.email, "max@example.de");
        assert_eq!(user.phone.as_deref(), Some("+49 30 123456"));

        let labels: Vec<_> = [
            "First name",
            "Surname",
            "Date of birth",
            "Personnel number",
            "Email address",
            "Phone number",
        ]
        .iter()
        .map(|l| {
            shown
                .find(l)
                .unwrap_or_else(|| panic!("{l} was never asked for"))
        })
        .collect();
        assert!(
            labels.windows(2).all(|w| w[0] < w[1]),
            "asked out of order: {shown}"
        );
        assert!(
            shown.contains("Phone number (optional)"),
            "phone should be marked optional"
        );
    }

    #[test]
    fn repeats_a_question_until_the_answer_is_usable() {
        let (user, shown) =
            run("\nMax\nMustermann\nyesterday\n1990-05-17\nP-0001\nnonsense\nmax@example.de\n\n")
                .expect("eventually valid");

        assert_eq!(
            user.given_name, "Max",
            "the blank first name was not accepted"
        );
        assert_eq!(
            user.date_of_birth,
            NaiveDate::from_ymd_opt(1990, 5, 17).unwrap()
        );
        assert_eq!(user.email, "max@example.de");
        assert_eq!(user.phone, None, "a blank phone number ends the form");

        assert!(
            shown.contains("cannot be empty"),
            "no reason given: {shown}"
        );
        assert!(shown.contains("not a date"), "no reason given: {shown}");
        assert!(shown.contains("has no @"), "no reason given: {shown}");
    }

    #[test]
    fn clock_times_are_read_in_24_hour_form() {
        let at = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();

        assert_eq!(parse_clock_time("08:15"), Ok(at(8, 15)));
        assert_eq!(parse_clock_time("14:56"), Ok(at(14, 56)));
        assert_eq!(parse_clock_time("00:00"), Ok(at(0, 0)));
        assert_eq!(parse_clock_time("23:59"), Ok(at(23, 59)));
        assert_eq!(
            parse_clock_time("3:14"),
            Ok(at(3, 14)),
            "a bare hour is fine"
        );
        assert_eq!(
            parse_clock_time(" 8:15 "),
            Ok(at(8, 15)),
            "surrounding space is trimmed"
        );
    }

    #[test]
    fn times_that_are_not_times_are_rejected_with_an_example() {
        for bad in [
            "25:00",
            "14:60",
            "1456",
            "2:30pm",
            "",
            "half eight",
            "14:56:30",
        ] {
            let err = parse_clock_time(bad).expect_err(&format!("{bad:?} should be rejected"));
            assert!(
                err.contains("08:15"),
                "the message should show the shape: {err}"
            );
        }
    }

    /// A break as `(start, end)` in (hour, minute); `None` end means still running.
    type BreakSpec = ((u32, u32), Option<(u32, u32)>);

    /// Build an open shift from wall-clock hours and minutes, interpreted as UTC. The
    /// rendered local times therefore move with the test machine's timezone, so these
    /// assert on structure and durations rather than on clock text.
    fn shift_at(started: (u32, u32), breaks: &[BreakSpec]) -> Shift {
        use mhr::time::{Break, TimeEntry};

        let stamp = |(h, m): (u32, u32)| {
            NaiveDate::from_ymd_opt(2026, 9, 22)
                .unwrap()
                .and_hms_opt(h, m, 0)
                .unwrap()
                .and_utc()
        };

        Shift {
            entry: TimeEntry {
                id: 1,
                user_id: 1,
                started_at: stamp(started),
                ended_at: None,
                created_at: String::new(),
                updated_at: String::new(),
            },
            breaks: breaks
                .iter()
                .enumerate()
                .map(|(i, (from, to))| Break {
                    id: i as i64 + 1,
                    time_entry_id: 1,
                    started_at: stamp(*from),
                    ended_at: to.map(stamp),
                    created_at: String::new(),
                    updated_at: String::new(),
                })
                .collect(),
        }
    }

    fn now_at(h: u32, m: u32) -> DateTime<Utc> {
        NaiveDate::from_ymd_opt(2026, 9, 22)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
            .and_utc()
    }

    #[test]
    fn a_shift_without_breaks_reports_only_how_long_it_has_run() {
        let shown = describe(&shift_at((8, 15), &[]), now_at(11, 35));

        assert!(shown.starts_with("Clocked in "), "got: {shown}");
        assert!(shown.contains("On shift 3h 20m."), "got: {shown}");
        assert!(!shown.contains("Breaks:"), "no breaks, no section: {shown}");
        assert!(
            !shown.contains("break)"),
            "worked equals elapsed, so do not repeat it"
        );
    }

    #[test]
    fn a_shift_lists_its_breaks_and_nets_them_off() {
        let shift = shift_at(
            (8, 15),
            &[((10, 0), Some((10, 15))), ((12, 30), Some((13, 0)))],
        );
        let shown = describe(&shift, now_at(17, 3));

        assert!(shown.contains("Breaks:"), "got: {shown}");
        assert_eq!(
            shown.matches(" - ").count(),
            2,
            "one line per break: {shown}"
        );
        assert!(shown.contains("15m"), "got: {shown}");
        assert!(shown.contains("30m"), "got: {shown}");
        assert!(
            shown.contains("On shift 8h 48m, worked 8h 3m (45m break)."),
            "got: {shown}"
        );
    }

    #[test]
    fn a_break_in_progress_is_marked_and_counted_up_to_now() {
        let shift = shift_at((8, 15), &[((10, 0), Some((10, 15))), ((12, 30), None)]);
        let shown = describe(&shift, now_at(13, 0));

        assert!(
            shown.contains("ongoing"),
            "the running break is marked: {shown}"
        );
        // 15m finished + 30m still running.
        assert!(
            shown.contains("On shift 4h 45m, worked 4h (45m break)."),
            "got: {shown}"
        );
    }

    #[test]
    fn an_out_of_order_time_is_blamed_on_the_right_thing() {
        let err = || Error::TooEarly {
            at: now_at(12, 0),
            limit: now_at(12, 30),
            boundary: mhr::Boundary::BreakStarted,
        };

        let typed = explain(err(), true).to_string();
        assert!(
            typed.contains("is before the break started at"),
            "got: {typed}"
        );
        assert!(
            !typed.contains("system time"),
            "a typo is not a clock fault: {typed}"
        );

        let clock_fault = explain(err(), false).to_string();
        assert!(
            clock_fault.starts_with("the clock reads"),
            "got: {clock_fault}"
        );
        assert!(
            clock_fault.contains("check the system time"),
            "got: {clock_fault}"
        );
    }

    /// Local wall-clock time at +02:00 on September `day`, as a UTC instant.
    fn berlin(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 9, day).unwrap();
        local_datetime(date, NaiveTime::from_hms_opt(h, m, 0).unwrap(), &zone).unwrap()
    }

    fn typed(
        time: &str,
        since: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> anyhow::Result<DateTime<Utc>> {
        let zone = chrono::FixedOffset::east_opt(2 * 3600).unwrap();
        backdate(parse_clock_time(time).unwrap(), since, now, &zone)
    }

    #[test]
    fn a_shift_left_open_overnight_closes_on_the_day_it_began() {
        let started = berlin(21, 8, 0);
        let now = berlin(22, 9, 30);

        assert_eq!(
            typed("17:00", Some(started), now).unwrap(),
            berlin(21, 17, 0)
        );
    }

    #[test]
    fn a_night_shift_ends_the_morning_after() {
        let started = berlin(21, 22, 0);
        let now = berlin(22, 7, 0);

        assert_eq!(
            typed("06:00", Some(started), now).unwrap(),
            berlin(22, 6, 0)
        );
    }

    #[test]
    fn a_time_before_the_anchor_today_is_left_for_the_repository_to_refuse() {
        // Rolling 07:00 over to tomorrow would make it "still to come", which is not the
        // mistake: it is before the shift began, and returning it as such lets that be said.
        let started = berlin(22, 8, 0);
        let now = berlin(22, 12, 0);

        assert_eq!(
            typed("07:00", Some(started), now).unwrap(),
            berlin(22, 7, 0)
        );
    }

    #[test]
    fn a_time_still_to_come_is_refused() {
        let now = berlin(22, 12, 0);

        let err = typed("17:00", Some(berlin(22, 8, 0)), now).expect_err("later today");
        assert!(err.to_string().contains("still to come"), "got: {err}");

        let err = typed("17:00", None, now).expect_err("clocking in later today");
        assert!(err.to_string().contains("still to come"), "got: {err}");
    }

    #[test]
    fn clocking_in_reads_the_time_as_today() {
        assert_eq!(
            typed("08:15", None, berlin(22, 12, 0)).unwrap(),
            berlin(22, 8, 15)
        );
    }

    #[test]
    fn recording_now_against_something_open_for_over_a_day_is_refused() {
        let anchor = |at| Anchor {
            at,
            boundary: Boundary::ShiftStarted,
        };
        let now = berlin(22, 9, 0);

        assert!(
            left_open(anchor(berlin(21, 17, 0)), now).is_ok(),
            "a night shift is fine"
        );

        let err = left_open(anchor(berlin(21, 8, 0)), now).expect_err("25 hours");
        let err = err.to_string();
        assert!(err.starts_with("the shift started "), "got: {err}");
        assert!(err.contains("--time"), "should say how to fix it: {err}");
    }

    #[test]
    fn durations_read_the_way_people_say_them() {
        assert_eq!(humanize(TimeDelta::minutes(30)), "30m");
        assert_eq!(humanize(TimeDelta::hours(8)), "8h");
        assert_eq!(humanize(TimeDelta::minutes(498)), "8h 18m");
        assert_eq!(humanize(TimeDelta::seconds(30)), "less than a minute");
        assert_eq!(humanize(TimeDelta::zero()), "less than a minute");
    }

    #[test]
    fn the_summary_mentions_breaks_only_when_there_were_some() {
        use mhr::time::{Break, TimeEntry};

        let started = NaiveDate::from_ymd_opt(2026, 9, 22)
            .unwrap()
            .and_hms_opt(8, 15, 0)
            .unwrap()
            .and_utc();
        let entry = TimeEntry {
            id: 1,
            user_id: 1,
            started_at: started,
            ended_at: Some(started + TimeDelta::minutes(528)),
            created_at: String::new(),
            updated_at: String::new(),
        };

        let later = started + TimeDelta::hours(24);
        let without = Shift {
            entry: entry.clone(),
            breaks: vec![],
        };
        assert_eq!(summarise(&without, later), "Worked 8h 48m.");

        let with = Shift {
            entry,
            breaks: vec![Break {
                id: 1,
                time_entry_id: 1,
                started_at: started + TimeDelta::hours(4),
                ended_at: Some(started + TimeDelta::hours(4) + TimeDelta::minutes(30)),
                created_at: String::new(),
                updated_at: String::new(),
            }],
        };
        assert_eq!(summarise(&with, later), "Worked 8h 18m (30m break).");
    }

    #[test]
    fn running_out_of_input_is_an_error_rather_than_a_loop() {
        let err = run("Max\nMustermann\n").expect_err("input ends mid-form");
        assert!(
            err.to_string().contains("Date of birth"),
            "should name the unanswered field: {err}"
        );
    }

    fn contract_form(answers: &str) -> anyhow::Result<(NewContract, String)> {
        let mut input = io::Cursor::new(answers.as_bytes().to_vec());
        let mut output = Vec::new();
        let contract = prompt_for_contract(&mut input, &mut output)?;
        Ok((contract, String::from_utf8(output).expect("utf-8")))
    }

    #[test]
    fn blank_answers_take_the_full_time_defaults() {
        let (contract, shown) = contract_form("2026-11-01\n\n65\n\n\n").expect("valid");

        assert_eq!(
            contract.start_date,
            NaiveDate::from_ymd_opt(2026, 11, 1).unwrap()
        );
        assert_eq!(contract.end_date, None);
        assert_eq!(contract.factor, 65);
        assert_eq!(contract.full_time_hours, contracts::FULL_TIME_HOURS);
        assert_eq!(
            contract.full_time_vacation_days,
            contracts::FULL_TIME_VACATION_DAYS
        );
        assert!(
            shown.contains("(default 38.50)"),
            "default not offered: {shown}"
        );
        assert!(
            shown.contains("(default 30)"),
            "default not offered: {shown}"
        );
    }

    #[test]
    fn the_contract_form_asks_again_after_a_bad_answer() {
        let (contract, shown) =
            contract_form("2026-11-01\n2026-10-01\n2027-10-31\n150\n65 %\n40\n28\n")
                .expect("eventually valid");

        assert_eq!(
            contract.end_date,
            Some(NaiveDate::from_ymd_opt(2027, 10, 31).unwrap())
        );
        assert_eq!(contract.factor, 65);
        assert_eq!(contract.full_time_hours, Centihours(4000));
        assert_eq!(contract.full_time_vacation_days, 28);
        assert!(
            shown.contains("before the contract starts"),
            "no reason given: {shown}"
        );
        assert!(shown.contains("from 1 to 100"), "no reason given: {shown}");
    }

    fn stored(id: i64, factor: u8, start: (u32, u32), end: Option<(u32, u32)>) -> Contract {
        let date = |(m, d)| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        Contract {
            id,
            user_id: 1,
            start_date: date(start),
            end_date: end.map(date),
            factor,
            full_time_hours: contracts::FULL_TIME_HOURS,
            weekly_hours: contracts::weekly_hours(contracts::FULL_TIME_HOURS, factor),
            full_time_vacation_days: 30,
            vacation_days: contracts::vacation_days(30, factor),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn a_contract_is_described_with_what_follows_from_its_factor() {
        assert_eq!(
            terms(&stored(3, 65, (11, 1), None)),
            "65 % from 2026-11-01, open-ended: 25.03 h/week, 20 vacation days/year"
        );
        assert_eq!(
            terms(&stored(4, 50, (1, 1), Some((6, 30)))),
            "50 % from 2026-01-01 to 2026-06-30: 19.25 h/week, 15 vacation days/year"
        );
    }

    #[test]
    fn the_list_marks_and_totals_the_contracts_in_force_today() {
        let all = [
            stored(1, 100, (1, 1), Some((6, 30))),
            stored(2, 65, (7, 1), None),
            stored(3, 20, (9, 1), Some((12, 31))),
        ];
        let shown = list(&all, today());

        let marked: Vec<_> = shown.lines().filter(|l| l.starts_with("* #")).collect();
        assert_eq!(marked.len(), 2, "{shown}");
        assert!(marked[0].starts_with("* #2"), "{shown}");
        assert!(marked[1].starts_with("* #3"), "{shown}");
        // 25.03 + 7.70: overlapping contracts add up.
        assert!(
            shown.contains("2 contracts, 32.73 h/week in all"),
            "{shown}"
        );

        assert_eq!(list(&[], today()), "No contracts recorded.\n");
        assert!(list(&all[..1], today()).contains("No contract is in force today"));
    }

    fn stats_for(args: &[&str]) -> anyhow::Result<StatsArgs> {
        let cli = Cli::try_parse_from([&["mhr", "stats"], args].concat())?;
        match cli.command {
            Command::Stats(stats) => Ok(stats),
            other => panic!("parsed as {other:?}"),
        }
    }

    #[test]
    fn stats_are_weekly_unless_another_scope_is_asked_for() {
        let monday = NaiveDate::from_ymd_opt(2026, 9, 21).unwrap();

        let week = stats_for(&[]).unwrap().week(today()).unwrap();
        assert_eq!(week.monday(), monday);
        let week = stats_for(&["-w"]).unwrap().week(today()).unwrap();
        assert_eq!(week.monday(), monday);
        let week = stats_for(&["--weekly", "--ago", "2"]).unwrap();
        assert_eq!(
            week.week(today()).unwrap().monday(),
            NaiveDate::from_ymd_opt(2026, 9, 7).unwrap()
        );

        for (flag, scope) in [("-m", "monthly"), ("-d", "daily")] {
            let err = stats_for(&[flag]).unwrap().week(today()).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("{scope} stats are not implemented yet")
            );
        }
    }

    #[test]
    fn only_one_stats_scope_at_a_time() {
        assert!(stats_for(&["-w", "-m"]).is_err());
        assert!(stats_for(&["--monthly", "--daily"]).is_err());
    }

    #[test]
    fn a_difference_carries_its_sign() {
        assert_eq!(signed(TimeDelta::minutes(101)), "+1h 41m");
        assert_eq!(signed(-TimeDelta::minutes(45)), "-45m");
        assert_eq!(
            signed(-TimeDelta::hours(38) - TimeDelta::minutes(30)),
            "-38h 30m"
        );
        assert_eq!(signed(TimeDelta::seconds(-59)), "±0m");
        assert_eq!(signed(TimeDelta::zero()), "±0m");
    }

    #[test]
    fn the_weekly_report_sets_worked_time_against_the_contracts() {
        let week = Week::containing(today());
        let shifts = [
            shift_at((8, 0), &[((12, 0), Some((12, 30)))]),
            shift_at((9, 0), &[]),
        ];
        let contracts = [stored(2, 65, (7, 1), None), stored(3, 20, (9, 23), None)];
        let stats = stats::weekly(week, &shifts, &contracts, now_at(16, 30), &chrono::Utc);
        let shown = report(&stats);

        assert!(shown.starts_with("Week 39 of 2026 ("), "got: {shown}");
        assert!(shown.contains("a shift still running"), "got: {shown}");
        // 8h + 7h30m, both counted to now and on the same day.
        assert!(
            shown.contains("15h 30m on 1 day (2 shifts)"),
            "got: {shown}"
        );
        assert!(
            shown.contains("#2    65 %  25.03 h/week  5/5 days  25.03 h"),
            "got: {shown}"
        );
        // From Wednesday: 7.70 x 3/5.
        assert!(
            shown.contains("#3    20 %   7.70 h/week  3/5 days   4.62 h"),
            "got: {shown}"
        );
        assert!(shown.contains("Target       29.65 h"), "got: {shown}");
        // 15h 30m - 29h 39m.
        assert!(shown.contains("Difference   -14h 9m"), "got: {shown}");
        assert!(shown.contains("15h 30m worked, 30m break"), "got: {shown}");
        assert!(shown.contains("Clock-out    none yet"), "got: {shown}");
    }

    #[test]
    fn an_empty_week_says_so_and_still_shows_what_is_owed() {
        let week = Week::containing(today());
        let contracts = [stored(1, 100, (1, 1), None)];
        let shown = report(&stats::weekly(
            week,
            &[],
            &contracts,
            now_at(12, 0),
            &chrono::Utc,
        ));

        assert!(
            shown.contains("No shifts recorded this week."),
            "got: {shown}"
        );
        assert!(shown.contains("Target       38.50 h"), "got: {shown}");
        assert!(shown.contains("Difference   -38h 30m"), "got: {shown}");
        assert!(!shown.contains("Mean"), "nothing to average: {shown}");

        let shown = report(&stats::weekly(week, &[], &[], now_at(12, 0), &chrono::Utc));
        assert!(
            shown.contains("No contract in force this week."),
            "got: {shown}"
        );
        assert!(
            !shown.contains("Difference"),
            "nothing to compare with: {shown}"
        );
    }
}
