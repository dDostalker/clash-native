//! Panic diagnostics must not depend on the core, the UI or their locks.
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 64 * 1024;

#[derive(serde::Serialize)]
struct Report<'a> {
    unix_ms: u128,
    version: &'static str,
    os: &'static str,
    thread: &'static str,
    cause: &'static str,
    file: &'a str,
    line: u32,
    column: u32,
}

impl<'a> Report<'a> {
    fn new(thread: &str, message: &str, file: &'a str, line: u32, column: u32) -> Self {
        // Never copy panic text, arbitrary thread names, or absolute build paths.
        let thread = match thread {
            "main" => "main",
            "network-watchdog" => "watchdog",
            "core-worker" => "worker",
            "clash-core" => "core",
            "tokio-runtime-worker" => "tokio",
            _ => "other",
        };
        let cause = if message.starts_with("index out of bounds") {
            "bounds"
        } else if message.starts_with("called `Result::unwrap()`") {
            "unwrap_error"
        } else if message.starts_with("called `Option::unwrap()`") {
            "unwrap_none"
        } else if message.starts_with("assertion ") {
            "assertion"
        } else if message.contains("with overflow") {
            "overflow"
        } else {
            "panic"
        };
        let file = file
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| {
                name.ends_with(".rs")
                    && name.len() <= 96
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            })
            .unwrap_or("unknown");
        Self {
            unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            thread,
            cause,
            file,
            line,
            column,
        }
    }
}

fn record(dir: &Path, report: &Report<'_>) -> core_model::Result<()> {
    // Do not wait on another panicking thread or another instance.
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("crash.lock"))?;
    lock.try_lock().map_err(core_model::CoreError::other)?;
    let path = dir.join("crash.jsonl");
    let mut bytes = Vec::new();
    if let Ok(meta) = fs::symlink_metadata(&path)
        && meta.is_file()
        && meta.len() <= LIMIT as u64
    {
        File::open(&path)?
            .take(LIMIT as u64)
            .read_to_end(&mut bytes)?;
        if !bytes.ends_with(b"\n") {
            bytes.clear();
        }
    }
    serde_json::to_writer(&mut bytes, report).map_err(core_model::CoreError::other)?;
    bytes.push(b'\n');
    let mut start = bytes.len().saturating_sub(LIMIT);
    while start > 0 && start < bytes.len() && bytes[start - 1] != b'\n' {
        start += 1;
    }
    config_store::write_atomic(&path, &bytes[start..])
}

pub fn install(dir: std::path::PathBuf) {
    std::panic::set_hook(Box::new(move |info| {
        let (file, line, column) = info
            .location()
            .map(|l| (l.file(), l.line(), l.column()))
            .unwrap_or_default();
        let report = Report::new(
            std::thread::current().name().unwrap_or_default(),
            info.payload_as_str().unwrap_or_default(),
            file,
            line,
            column,
        );
        let saved = record(&dir, &report).is_ok();
        // The default hook would print the original payload, including any credentials.
        let _ = writeln!(
            std::io::stderr().lock(),
            "panic [{}] {} at {}:{}:{} (recorded: {})",
            report.thread,
            report.cause,
            report.file,
            report.line,
            report.column,
            saved
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sensitive_inputs_never_reach_disk() {
        let dir = tempfile::tempdir().unwrap();
        let report = Report::new(
            "secret-node",
            "called `Result::unwrap()` on an `Err` value: https://secret",
            r"C:\Users\secret\src\worker.rs",
            71,
            4,
        );
        record(dir.path(), &report).unwrap();
        let bytes = fs::read_to_string(dir.path().join("crash.jsonl")).unwrap();
        assert!(!bytes.contains("secret"));
        assert!(bytes.contains("unwrap_error") && bytes.contains("worker.rs"));
    }

    #[test]
    fn bounded_file_keeps_complete_newest_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash.jsonl");
        fs::write(&path, b"{}\n".repeat(LIMIT / 3)).unwrap();
        record(dir.path(), &Report::new("main", "test", "main.rs", 42, 3)).unwrap();
        let bytes = fs::read_to_string(path).unwrap();
        assert!(bytes.len() <= LIMIT && bytes.ends_with('\n'));
        let mut last = serde_json::Value::Null;
        for line in bytes.lines() {
            last = serde_json::from_str(line).unwrap();
        }
        assert_eq!(last["line"], 42);
    }
}
