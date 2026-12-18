//! What the server does with a bug: it writes it down and goes on. A panic
//! in what one key, one git answer or one frame does is caught there, so it
//! costs that one thing and not every agent, as tmux's server never takes
//! its panes down for one command gone wrong.

use std::{
    backtrace::Backtrace,
    fs::{self, OpenOptions},
    io::Write,
    panic::{self, AssertUnwindSafe},
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

/// A log past this size is moved aside to `log.old` when the server starts.
const LONGEST: u64 = 1 << 20;

/// `$XDG_STATE_HOME/vilu/log`, else `~/.local/state/vilu/log`: the bugs the
/// server hit, kept across restarts to be reported.
pub fn log() -> Option<PathBuf> {
    Some(crate::state::folder()?.join("log"))
}

/// Write every panic to the log, with where it happened, as well as where
/// panics go anyway.
pub fn install() {
    if let Some(log) = log()
        && fs::metadata(&log).is_ok_and(|meta| meta.len() > LONGEST)
    {
        let _ = fs::rename(&log, log.with_extension("old"));
    }
    let before = panic::take_hook();
    // Where the last panic was: the same bug hit again, as by every frame,
    // is written once.
    let last = Mutex::new(String::new());
    panic::set_hook(Box::new(move |info| {
        before(info);
        let place = info.location().map(ToString::to_string).unwrap_or_default();
        if let Ok(mut last) = last.lock() {
            if *last == place {
                return;
            }
            last.clone_from(&place);
        }
        let Some(log) = log() else {
            return;
        };
        if let Some(dir) = log.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let thread = std::thread::current();
        let text = format!(
            "--- {} vilu {}, thread {}\n{info}\n{}\n",
            now(),
            env!("CARGO_PKG_VERSION"),
            thread.name().unwrap_or("unnamed"),
            Backtrace::force_capture()
        );
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&log) {
            let _ = file.write_all(text.as_bytes());
        }
    }));
}

/// Run `f`; `None` if it panicked, which the hook has written down.
pub fn guard<T>(f: impl FnOnce() -> T) -> Option<T> {
    panic::catch_unwind(AssertUnwindSafe(f)).ok()
}

/// What a person is told when something they did hit a bug.
pub fn told() -> String {
    match log() {
        Some(log) => format!("vilu hit a bug and went on; it is in {}", log.display()),
        None => "vilu hit a bug and went on".into(),
    }
}

/// The time now, in UTC, as `2026-12-18 17:50:48`.
fn now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    let (year, month, day) = civil(days as i64);
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The date `days` after 1970-01-01, by Howard Hinnant's `civil_from_days`.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_is_caught_and_what_did_not_panic_is_kept() {
        assert_eq!(guard(|| 2 + 2), Some(4));
        assert_eq!(guard(|| -> u8 { panic!("a bug") }), None);
    }

    #[test]
    fn days_are_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(11_016), (2000, 2, 29));
        assert_eq!(civil(20_805), (2026, 12, 18));
    }
}
