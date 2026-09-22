//! `mhr` -- terminal front end for the mhr library.
//!
//! Each functional module of the system gets one subcommand. This file should stay thin:
//! argument parsing, prompting and printing only, with the work itself in the library.

use anyhow::Context;
use clap::{Parser, Subcommand};
use mhr::db::config;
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
        Command::Register => {
            println!("`mhr register` is not implemented yet.");
            Ok(())
        }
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
