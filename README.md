# mhr-cli

Track your working hours from the command line, and see how they compare with what your
contract asks for. The package is called `mhr-cli`; the command you type is `mhr`.

```
$ mhr clockin
Clocked in at 08:30.

$ mhr clockout
Clocked out at 16:30.
Worked 7h 15m (45m break).
```

With mhr you can:

- clock in and out, and record your breaks
- add times you forgot to record
- keep your work contracts, full-time or part-time, in one place
- see each week whether you worked more or less than agreed

mhr is at an early stage and currently works for **one person per installation**.
Your data stays in a file on your own computer.

## Install

Both options need [Rust](https://rustup.rs), and both give you the `mhr` command.

**With cargo (recommended):**

```bash
cargo install mhr-cli
```

**From source:**

```bash
git clone https://github.com/Teagum/mhr.git
cd mhr
cargo install --path .
```

## Set up

You only need to do this once:

```bash
mhr register        # enter your name and details
mhr contract add    # enter your contract
```

`register` and `contract add` ask one question at a time. If an answer isn't valid, you are
asked again for that answer only. You can type dates as `1990-05-17` or `17.05.1990`.

For the contract, enter your hours as a percentage of full time, such as `100` or `65`. mhr
works out your weekly hours from that. Full time is 38.5 hours a week unless you enter
something else.

## Every day

| When you… | Run |
|---|---|
| start work | `mhr clockin` |
| go on a break | `mhr break start` |
| come back | `mhr break end` |
| finish work | `mhr clockout` |
| want to know how long you've been working | `mhr shift` |

### Forgot to clock in or out?

Add the actual time with `-t`, in 24-hour format:

```bash
mhr clockin -t 08:15
mhr clockout -t 17:00
```

This works for breaks too. If you forgot to clock out yesterday, `mhr clockout -t 17:00` today
still ends the shift at 17:00 yesterday. The time has to be in the past.

## Your week

`mhr stats` shows the current week. Add `--ago 1` for last week, `--ago 2` for the week before,
and so on.

```
$ mhr stats --ago 1
Week 50 of 2026 (Mon 7 Dec - Sun 13 Dec 2026).

Worked       25h 45m on 4 days (4 shifts)
Contracts    #1    65 %  25.03 h/week  5/5 days  25.03 h
Target       25.03 h
Difference   +43m

Mean per day 6h 26m worked, 37m break
Clock-in     earliest 08:00 (Wed), latest 08:30 (Tue)
Clock-out    earliest 14:45 (Thu), latest 16:15 (Mon)
```

**Target** is what your contract asks for, and **Difference** is how far above or below it you
are. Monthly and daily reports aren't available yet.

## Your contracts

`mhr contract list` shows all your contracts and marks the current ones with `*`. If you have
more than one job, add a contract for each and mhr adds up the hours.

The vacation days shown are an estimate, so check your actual contract for the exact number.

## Good to know

- **Where is my data?** Run `mhr db info` to see the file. Copy that file to make a backup.
- **How do I update?** Run `cargo install mhr-cli` again. If your data needs updating, mhr does it
  the next time you use it and saves a copy of the old file next to it first.
- **Need help with a command?** Add `--help`, for example `mhr clockout --help`.
