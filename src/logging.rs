//! Plain-text session logs.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// An open log file for one session. Lines are flushed as they are written,
/// so the log is complete even if the client crashes.
#[derive(Debug)]
pub struct SessionLog {
    path: PathBuf,
    writer: BufWriter<File>,
}

impl SessionLog {
    /// Creates `<dir>/<name>_<UTC timestamp>.log`.
    pub fn create(dir: &Path, name: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}_{}.log", file_safe(name), timestamp_now()));
        let mut writer = BufWriter::new(File::create(&path)?);
        writeln!(
            writer,
            "# MUDforge log for {name}, started {} UTC",
            timestamp_now()
        )?;
        writer.flush()?;
        Ok(Self { path, writer })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        writeln!(self.writer, "{line}")?;
        self.writer.flush()
    }
}

/// Keeps letters, digits, `-`, `_` and `.`; everything else becomes `_`.
pub fn file_safe(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.trim_matches(['_', '.']).is_empty() {
        "session".into()
    } else {
        safe
    }
}

/// `YYYY-MM-DD_HH-MM-SS` in UTC.
pub fn timestamp_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_timestamp(seconds)
}

fn format_timestamp(unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    let rest = unix_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}_{:02}-{:02}-{:02}",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Days since 1970-01-01 to (year, month, day); Howard Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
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
    fn timestamps() {
        assert_eq!(format_timestamp(0), "1970-01-01_00-00-00");
        assert_eq!(format_timestamp(951_782_400), "2000-02-29_00-00-00");
        assert_eq!(format_timestamp(1_796_083_199), "2026-11-30_23-59-59");
    }

    #[test]
    fn safe_file_names() {
        assert_eq!(file_safe("aardmud.org:23"), "aardmud.org_23");
        assert_eq!(file_safe("My MUD/../x"), "My_MUD_.._x");
        assert_eq!(file_safe("../"), "session");
    }

    #[test]
    fn writes_lines() {
        let dir = std::env::temp_dir().join(format!("mudforge-log-{}", std::process::id()));
        let mut log = SessionLog::create(&dir, "test").unwrap();
        log.write_line("hello").unwrap();
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(text.starts_with("# MUDforge log for test"));
        assert!(text.ends_with("hello\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
