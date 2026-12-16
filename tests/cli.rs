//! The `mhr` command run as a person would, against a database in a temporary folder.

use std::io::Write;
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

struct Cli {
    dir: TempDir,
}

impl Cli {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("create temp dir"),
        }
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        let database = self.dir.path().join("mhr.db");
        let mut child = Command::new(env!("CARGO_BIN_EXE_mhr"))
            .args(args)
            .env(
                "MHR_DATABASE_URL",
                format!("sqlite://{}?mode=rwc", database.display()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start mhr");
        // A command that stops before reading its input closes the pipe, which is fine here.
        let _ = child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(input.as_bytes());
        child.wait_with_output().expect("wait for mhr")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn register_works_on_a_new_database() {
    let output = Cli::new().run(
        &["register"],
        "Max\nMustermann\n1990-05-17\nP-0001\nmax@example.de\n\n",
    );

    assert!(output.status.success(), "{output:?}");
    assert!(
        stdout(&output).contains("Registered Max Mustermann as #1"),
        "{output:?}"
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn clockin_on_a_new_database_says_to_register() {
    let output = Cli::new().run(&["clockin"], "");

    assert!(!output.status.success(), "{output:?}");
    let message = stderr(&output);
    assert!(message.contains("run `mhr register` first"), "{message}");
    assert!(!message.contains("migrat"), "{message}");
}

#[test]
fn db_info_does_not_migrate() {
    let cli = Cli::new();

    for _ in 0..2 {
        let output = cli.run(&["db", "info"], "");
        assert!(output.status.success(), "{output:?}");
        assert!(
            stdout(&output).contains("pending 0001 initial schema"),
            "{output:?}"
        );
    }
}

#[test]
fn db_migrate_still_works_by_hand() {
    let cli = Cli::new();

    let first = cli.run(&["db", "migrate"], "");
    assert!(
        stdout(&first).contains("applied 0001 initial schema"),
        "{first:?}"
    );

    let second = cli.run(&["db", "migrate"], "");
    assert!(stdout(&second).contains("Already up to date"), "{second:?}");
}
