//! Integration test for the missing-date policy: files without capture
//! metadata fall back to their modification time. The default `mtime` policy
//! interprets the mtime as local wall time, `mtime-utc` as UTC, and
//! "--missing-date skip" opts out of the fallback entirely.

mod common;

use std::fs::{File, FileTimes};
use std::time::{Duration, SystemTime};

use common::{media_count, run_with_env, worked_fixture};

/// Expected destination path (below the date root) for the default local-mtime
/// policy on an mtime of 1_400_000_000. On Unix, `TZ=Australia/Melbourne` is
/// honored, so the expectation is fixed: 2014-05-14 02:53:20 (AEST, +10).
#[cfg(not(windows))]
fn expected_local_target() -> String {
    "2014/05_May/2014-05-14/2014-05-14 02.53.20.png".to_string()
}

/// On Windows, `chrono::Local` uses the native system timezone and ignores
/// `TZ`, so compute the expected target the same way the CLI does.
#[cfg(windows)]
fn expected_local_target() -> String {
    use chrono::{Datelike, Local, TimeZone, Timelike};

    const MONTH_ABBRS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let dt = Local
        .timestamp_opt(1_400_000_000, 0)
        .single()
        .expect("valid local timestamp");
    let year = dt.format("%Y").to_string();
    let month = dt.format("%m").to_string();
    let day = dt.format("%d").to_string();
    let month_abbr = MONTH_ABBRS[(dt.month().clamp(1, 12) - 1) as usize];
    format!(
        "{year}/{month}_{month_abbr}/{year}-{month}-{day}/{year}-{month}-{day} {:02}.{:02}.{:02}.png",
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

#[test]
fn default_mtime_fallback_and_skip_opt_out() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("card");
    std::fs::create_dir(&source).unwrap();
    // A textured PNG without capture metadata, pinned to 2014-05-13 16:53:20
    // UTC, which is 2014-05-14 02:53:20 in Australia/Melbourne (AEST, +10).
    let unknown = source.join("unknown.png");
    std::fs::copy(worked_fixture("worked_import/card/unknown.png"), &unknown).unwrap();
    let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_400_000_000);
    File::options()
        .write(true)
        .open(&unknown)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();
    let log = root.join("default.log");
    let (source_str, log_str) = (source.to_str().unwrap(), log.to_str().unwrap());
    const TZ: &str = "Australia/Melbourne";

    // 1. Default policy: the undated file imports via the local-time mtime
    //    fallback. On Unix that is the fixed Melbourne time below; on Windows
    //    it is whatever the native system timezone produces for that mtime.
    let expected_local_target = expected_local_target();
    let dest = root.join("Events");
    let out = run_with_env(
        &[source_str, dest.to_str().unwrap(), "--log-file", log_str],
        &[("TZ", TZ)],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let copy_needle = format!("COPY unknown.png -> {expected_local_target} [mtime-local]");
    for needle in [
        copy_needle.as_str(),
        "Scanned: 1  Transferred: 1  Would transfer: 0",
        "Missing date: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "run 1 missing {needle:?}:\n{stdout}"
        );
    }
    let target = dest.join(&expected_local_target);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        std::fs::read(&unknown).unwrap()
    );

    // 2. "--missing-date mtime-utc" interprets the mtime as UTC.
    let dest2 = root.join("EventsUtc");
    let out = run_with_env(
        &[
            source_str,
            dest2.to_str().unwrap(),
            "--missing-date",
            "mtime-utc",
        ],
        &[("TZ", TZ)],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "COPY unknown.png -> 2014/05_May/2014-05-13/2014-05-13 16.53.20.png [mtime-utc]",
        "Missing date: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "run 2 missing {needle:?}:\n{stdout}"
        );
    }
    let target = dest2.join("2014/05_May/2014-05-13/2014-05-13 16.53.20.png");
    assert_eq!(
        std::fs::read(&target).unwrap(),
        std::fs::read(&unknown).unwrap()
    );

    // 3. Explicit opt-out: "--missing-date skip" skips the undated file.
    let dest3 = root.join("EventsSkip");
    let out = run_with_env(
        &[
            source_str,
            dest3.to_str().unwrap(),
            "--missing-date",
            "skip",
        ],
        &[("TZ", TZ)],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "SKIP unknown.png [missing-date]",
        "Scanned: 1  Transferred: 0",
    ] {
        assert!(
            stdout.contains(needle),
            "run 3 missing {needle:?}:\n{stdout}"
        );
    }
    if dest3.exists() {
        assert_eq!(media_count(&dest3).unwrap(), 0);
    }
}
