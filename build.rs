//! `sqlx::migrate!` embeds `migrations/` at compile time, but Cargo does not know that and
//! would keep a stale copy when only a migration changes.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
