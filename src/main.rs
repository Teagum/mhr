//! `mhr` -- terminal front end for the mhr library.
//!
//! Each functional module of the system gets one subcommand. This file should stay thin:
//! argument parsing, prompting and printing only, with the work itself in the library.

use std::io::{self, BufRead, Write};

use anyhow::Context;
use chrono::{Local, NaiveDate};
use clap::{Parser, Subcommand};
use mhr::db::config;
use mhr::users::{validate, Invalid, NewUser, Users};
use mhr::Db;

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
                db.migrate().await.context("applying migrations")?;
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

/// Refuse to prompt for six fields when the write could not land anyway.
async fn ensure_migrated(db: &Db, url: &str) -> anyhow::Result<()> {
    let pending = db
        .migration_status()
        .await?
        .into_iter()
        .filter(|m| !m.applied)
        .count();

    anyhow::ensure!(
        pending == 0,
        "{} has {pending} migration(s) still to apply. Run `mhr db migrate` first.",
        config::describe(url),
    );
    Ok(())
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
        phone: ask(input, output, "Phone number", Some("optional"), validate::phone)?,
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
    fn asks_for_every_field_in_order() {
        let (user, shown) = run("Max\nMustermann\n1990-05-17\nP-0001\nmax@example.de\n+49 30 123456\n")
            .expect("all answers valid");

        assert_eq!(user.given_name, "Max");
        assert_eq!(user.family_name, "Mustermann");
        assert_eq!(user.date_of_birth, NaiveDate::from_ymd_opt(1990, 5, 17).unwrap());
        assert_eq!(user.personnel_number, "P-0001");
        assert_eq!(user.email, "max@example.de");
        assert_eq!(user.phone.as_deref(), Some("+49 30 123456"));

        let labels: Vec<_> = ["First name", "Surname", "Date of birth", "Personnel number", "Email address", "Phone number"]
            .iter()
            .map(|l| shown.find(l).unwrap_or_else(|| panic!("{l} was never asked for")))
            .collect();
        assert!(labels.windows(2).all(|w| w[0] < w[1]), "asked out of order: {shown}");
        assert!(shown.contains("Phone number (optional)"), "phone should be marked optional");
    }

    #[test]
    fn repeats_a_question_until_the_answer_is_usable() {
        let (user, shown) = run(
            "\nMax\nMustermann\nyesterday\n1990-05-17\nP-0001\nnonsense\nmax@example.de\n\n",
        )
        .expect("eventually valid");

        assert_eq!(user.given_name, "Max", "the blank first name was not accepted");
        assert_eq!(user.date_of_birth, NaiveDate::from_ymd_opt(1990, 5, 17).unwrap());
        assert_eq!(user.email, "max@example.de");
        assert_eq!(user.phone, None, "a blank phone number ends the form");

        assert!(shown.contains("cannot be empty"), "no reason given: {shown}");
        assert!(shown.contains("not a date"), "no reason given: {shown}");
        assert!(shown.contains("has no @"), "no reason given: {shown}");
    }

    #[test]
    fn running_out_of_input_is_an_error_rather_than_a_loop() {
        let err = run("Max\nMustermann\n").expect_err("input ends mid-form");
        assert!(
            err.to_string().contains("Date of birth"),
            "should name the unanswered field: {err}"
        );
    }
}
