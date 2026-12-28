use crate::config;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_SIZE_BYTES: u64 = 2 * 1024 * 1024;

static LOGGER_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

pub fn logs_dir() -> Result<PathBuf, String> {
    let dir = config::config_dir()?.join("logs");
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("Failed to create logs directory: {}", e))?;
    }
    Ok(dir)
}

pub fn init() {
    let resolved = logs_dir().ok().map(|dir| dir.join("devpanel.log"));
    let lock = LOGGER_PATH.get_or_init(|| Mutex::new(resolved));
    if let Ok(mut guard) = lock.lock()
        && guard.is_none()
    {
        *guard = logs_dir().ok().map(|dir| dir.join("devpanel.log"));
    }
    info("app", "DevPanel logger initialized");
}

pub fn log(level: &str, target: &str, message: &str) {
    let clean_msg = message.replace(['\r', '\n'], " ");
    let line = format!("{} [{}] [{}] {}", format_utc_now(), level, target, clean_msg);

    if let Some(lock) = LOGGER_PATH.get()
        && let Ok(guard) = lock.lock()
        && let Some(ref path) = *guard
    {
        let _ = write_log_to_path(path, MAX_LOG_SIZE_BYTES, &line);
        return;
    }

    if let Ok(dir) = logs_dir() {
        let path = dir.join("devpanel.log");
        let _ = write_log_to_path(&path, MAX_LOG_SIZE_BYTES, &line);
    }
}

pub fn info(target: &str, message: &str) {
    log("INFO", target, message);
}

pub fn warn(target: &str, message: &str) {
    log("WARN", target, message);
}

pub fn error(target: &str, message: &str) {
    log("ERROR", target, message);
}

fn rotated_log_path(log_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.1", log_path.to_string_lossy()))
}

fn write_log_to_path(log_path: &Path, max_bytes: u64, line: &str) -> std::io::Result<()> {
    if let Some(parent) = log_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent)?;
    }

    if let Ok(meta) = fs::metadata(log_path)
        && meta.len() >= max_bytes
    {
        let backup = rotated_log_path(log_path);
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(log_path, &backup);
    }

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    writeln!(file, "{}", line)?;
    Ok(())
}

fn format_utc_now() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;

    // Howard Hinnant's civil-from-days conversion (days since 1970-01-01)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, m, d, hour, min, sec, millis
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_rotates_log_file() {
        let dir = std::env::temp_dir().join(format!(
            "devpanel-logger-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let log_path = dir.join("devpanel.log");
        let backup_path = rotated_log_path(&log_path);

        for i in 0..8 {
            write_log_to_path(&log_path, 96, &format!("2026-01-01T00:00:00.000Z [INFO] line-{}", i))
                .expect("write log line");
        }

        assert!(log_path.exists());
        assert!(backup_path.exists());
        let current = fs::read_to_string(&log_path).expect("read active log");
        let rotated = fs::read_to_string(&backup_path).expect("read rotated log");
        assert!(current.contains("line-7"));
        assert!(!rotated.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
