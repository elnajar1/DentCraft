//! Records the build date (UTC) and short git commit hash for the About dialog.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rerun-if-changed=build.rs");

    watch_git_head();

    let date = build_date_utc();
    let hash = git_short_hash().unwrap_or_else(|| "unknown".to_owned());

    println!("cargo:rustc-env=DENTCRAFT_BUILD_DATE={date}");
    println!("cargo:rustc-env=DENTCRAFT_GIT_HASH={hash}");
}

/// Emits `cargo:rerun-if-changed` directives for the current worktree's `HEAD`,
/// the branch ref it points to (or its nearest existing ancestor directory when
/// the ref is currently packed), and `packed-refs`, so Cargo reruns this script
/// whenever `HEAD` moves across commits or branches (including after `git gc` /
/// `git pack-refs` and in git worktrees sharing a `CARGO_TARGET_DIR`).
fn watch_git_head() {
    let Some(head_path) = git_path("HEAD") else {
        return;
    };
    emit_rerun_if_exists(&head_path);
    if let Ok(contents) = std::fs::read_to_string(&head_path)
        && let Some(reference) = contents.trim().strip_prefix("ref:")
    {
        let reference = reference.trim();
        if !reference.is_empty()
            && let Some(ref_path) = git_path(reference)
        {
            emit_rerun_for_path_or_ancestor(&ref_path);
        }
    }
    if let Some(packed_refs) = git_path("packed-refs") {
        emit_rerun_if_exists(&packed_refs);
    }
}

fn git_path(name: &str) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--git-path", name])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        Some(path)
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(path))
    }
}

fn emit_rerun_if_exists(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// Emits `cargo:rerun-if-changed` for `path` if it exists, or otherwise for its
/// nearest existing ancestor directory so creating a new loose ref file after
/// `git pack-refs` still invalidates the build script.
fn emit_rerun_for_path_or_ancestor(path: &Path) {
    for candidate in path.ancestors() {
        if candidate.exists() {
            println!("cargo:rerun-if-changed={}", candidate.display());
            return;
        }
    }
}

fn build_date_utc() -> String {
    let secs = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|d| d.as_secs())
        })
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Converts days since 1970-01-01 to `(year, month, day)` in the proleptic Gregorian calendar
/// (Howard Hinnant's algorithm, public domain).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

fn git_short_hash() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let hash = String::from_utf8(output.stdout).ok()?;
    let trimmed = hash.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}
