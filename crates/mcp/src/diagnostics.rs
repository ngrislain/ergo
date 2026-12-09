//! Opt-in bridge diagnostics, separate from the MCP transport.
use anyhow::{Context, Result, ensure};
use std::{
    fmt,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

enum Output {
    Stderr,
    File(Mutex<Option<File>>),
}

static OUTPUT: OnceLock<Output> = OnceLock::new();

/// Configure diagnostics once, before starting the bridge's worker threads.
/// A file enables diagnostics and receives new records without truncation.
pub(crate) fn configure(verbose: bool, path: Option<&Path>) -> Result<()> {
    let output = if let Some(path) = path {
        let context = || format!("Open MCP log file {}", path.display());
        match path.metadata() {
            Ok(metadata) => ensure!(metadata.is_file(), "{}: expected a regular file", context()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(context),
        }
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path).with_context(context)?;
        ensure!(
            file.metadata()?.is_file(),
            "{}: expected a regular file",
            context()
        );
        Output::File(Mutex::new(Some(file)))
    } else if verbose {
        Output::Stderr
    } else {
        return Ok(());
    };
    ensure!(
        OUTPUT.set(output).is_ok(),
        "MCP diagnostics already configured"
    );
    Ok(())
}

/// Write one diagnostic record. Callers supply fixed event names and sanitized
/// metadata; never pass payloads, credentials, URLs, or raw error messages.
pub(crate) fn debug(message: fmt::Arguments<'_>) {
    let Some(output) = OUTPUT.get() else {
        return;
    };
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let pid = std::process::id();
    let line = format!("{timestamp} pid={pid} {message}\n");
    match output {
        Output::Stderr => {
            let _ = io::stderr().lock().write_all(line.as_bytes());
        }
        Output::File(file) => {
            let Ok(mut file) = file.lock() else {
                return;
            };
            if let Some(log) = file.as_mut()
                && log.write_all(line.as_bytes()).is_err()
            {
                *file = None;
                let _ = writeln!(
                    io::stderr().lock(),
                    "ergo-mcp: log file write failed; verbose logging stopped"
                );
            }
        }
    }
}
