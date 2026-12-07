//! `bedrocklauncher` binary.
//!
//! Parses the command line, installs a network transport and runs the requested command. All of
//! the actual behaviour lives in the library so it can be tested without a process.

use std::path::PathBuf;
use std::process::ExitCode;

use bedrocklauncher::cli::{self, Cli, Command};
use bedrocklauncher::net::http::{HttpResponse, Transport};
use bedrocklauncher::system::SystemRunner;
use bedrocklauncher::{log, Error, ErrorKind, Result};

/// HTTP transport backed by the platform's `curl`, which Windows 10+ ships.
///
/// Using the system tool keeps the crate free of a TLS dependency (and of vendored OpenSSL).
#[derive(Debug, Default, Clone, Copy)]
struct CurlTransport;

impl Transport for CurlTransport {
    fn fetch(&self, url: &str) -> Result<HttpResponse> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(Error::network(format!("'{url}' is not an http(s) URL")));
        }

        let output = std::process::Command::new("curl")
            .args([
                "--silent",
                "--show-error",
                "--location",
                "--fail",
                "--max-time",
                "120",
                "--dump-header",
                "-",
                url,
            ])
            .output()
            .map_err(|error| {
                Error::io(
                    "curl is required to download; it ships with Windows 10 and later",
                    error,
                )
            })?;

        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(Error::network(format!(
                "curl failed for {}: {}",
                url,
                if message.is_empty() {
                    "unknown error"
                } else {
                    &message
                }
            )));
        }

        // With --dump-header the headers are printed first, then a blank line and the body.
        let raw = output.stdout;
        let split = find_header_end(&raw);
        let (header_bytes, body) = match split {
            Some(index) => (&raw[..index], raw[index..].to_vec()),
            None => (&[][..], raw),
        };
        let headers_text = String::from_utf8_lossy(header_bytes).replace("\r\n", "\n");
        // Keep the final header block: redirects print one block per hop.
        let last_block = headers_text
            .split("\n\n")
            .filter(|block| block.trim_start().starts_with("HTTP/"))
            .last()
            .unwrap_or("");
        let mut lines = last_block.lines();
        let status_line = lines.next().unwrap_or("");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);

        let mut headers = std::collections::BTreeMap::new();
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }

        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// Byte offset of the body: right after the blank line that ends the final header block.
///
/// Works on raw bytes (never on a lossy string) because package downloads are binary and must not
/// be shifted by UTF-8 replacement characters. Redirects make curl print one header block per hop,
/// so the last block wins.
fn find_header_end(raw: &[u8]) -> Option<usize> {
    const SEPARATOR: &[u8] = b"\r\n\r\n";
    const STATUS_PREFIX: &[u8] = b"HTTP/";
    let mut search_from = 0;
    let mut body_start = None;
    while search_from + SEPARATOR.len() <= raw.len() {
        let window = &raw[search_from..];
        let relative = match window
            .windows(SEPARATOR.len())
            .position(|slice| slice == SEPARATOR)
        {
            Some(relative) => relative,
            None => break,
        };
        let end = search_from + relative + SEPARATOR.len();
        body_start = Some(end);
        search_from = end;
        // A body that starts with "HTTP/" would be mistaken for another header block; that is
        // exceedingly unlikely for the JSON and package payloads the launcher requests.
        if !raw[end..].starts_with(STATUS_PREFIX) {
            break;
        }
    }
    body_start
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let cli = match Cli::parse(&args) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("error: {message}");
            eprintln!();
            eprintln!("{}", cli::help_text());
            return ExitCode::from(2);
        }
    };

    if let Some(level) = cli.log_level {
        log::set_level(level);
    }
    if !cli.startup.show_console {
        log::set_quiet(true);
    }

    if cli.startup.help {
        println!("{}", cli::help_text());
        return ExitCode::SUCCESS;
    }

    let executable_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));

    let runner = SystemRunner::new();
    let transport = CurlTransport;
    let context = cli::commands::Context::new(&executable_dir, &runner, Some(&transport));
    let output = cli::run(&cli, &context);

    for line in &output.stdout {
        println!("{line}");
    }
    for line in &output.stderr {
        eprintln!("error: {line}");
    }

    if output.code == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// True when the command line asks for the windowed UI (no command, no `--nowindow`, no
/// `--help`/`--version`).
#[allow(dead_code)]
pub fn wants_window(cli: &Cli) -> bool {
    cli.command.is_none() && !cli.startup.no_window && !cli.startup.help
}

/// Human readable error category, used in the `error:` prefix.
#[allow(dead_code)]
pub fn describe_error(error: &Error) -> String {
    match error.kind() {
        ErrorKind::Network => format!("network problem: {error}"),
        ErrorKind::Io => format!("file problem: {error}"),
        ErrorKind::NotFound => format!("not found: {error}"),
        _ => error.to_string(),
    }
}

/// True for commands that install something.
#[allow(dead_code)]
pub fn is_install_command(command: &Option<Command>) -> bool {
    matches!(command, Some(Command::Install { .. }))
}
