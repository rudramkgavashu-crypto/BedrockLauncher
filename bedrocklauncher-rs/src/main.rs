//! `bedrocklauncher` binary.
//!
//! Parses the command line, installs a network transport and runs the requested command. All of
//! the actual behaviour lives in the library so it can be tested without a process.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use bedrocklauncher::cli::{self, Cli};
use bedrocklauncher::net::http::{HttpResponse, Transport};
use bedrocklauncher::system::SystemRunner;
use bedrocklauncher::{log, Error, Result};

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
        return stay_if_double_clicked();
    }

    let executable_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));

    let runner = SystemRunner::new();
    let transport = CurlTransport;
    let context = cli::commands::Context::new(&executable_dir, &runner, Some(&transport));

    // Without a command the launcher was most likely double-clicked in Explorer. Windows then
    // opens a console window that closes as soon as the process exits, so the two lines below
    // would flash past. Opening a session keeps the window alive and usable.
    if interactive_requested(&cli) {
        let installed = install_interrupt_ignore();
        let code = match cli::session::run_interactive(
            &context,
            std::io::stdin().lock(),
            std::io::stdout(),
        ) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("error: could not read the command line: {error}");
                1
            }
        };
        restore_interrupt(installed);
        return exit_code(code);
    }

    let output = cli::run(&cli, &context);

    for line in &output.stdout {
        println!("{line}");
    }
    for line in &output.stderr {
        eprintln!("error: {line}");
    }

    exit_code(output.code)
}

/// A non-zero result has always meant exit code 1 for this launcher.
fn exit_code(code: i32) -> ExitCode {
    if code == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// True when no sub-command was given, so there is nothing for the window to print and close on.
fn interactive_requested(cli: &Cli) -> bool {
    cli.command.is_none()
        && cli.startup.launch.is_none()
        && !cli.startup.no_window
        && std::io::stdin().is_terminal()
}

/// Reads confirmation for `--help` on a double-click; a pipe keeps the old behaviour.
fn stay_if_double_clicked() -> ExitCode {
    if std::io::stdin().is_terminal() {
        pause();
    }
    ExitCode::SUCCESS
}

/// Waits for Enter so the window does not vanish while the user is reading.
fn pause() {
    print!("\nPress Enter to close this window... ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

/// Ctrl+C in an interactive session should close the window quietly instead of tripping the
/// default handler, which would print an error and exit before we can say goodbye.
#[cfg(windows)]
fn install_interrupt_ignore() -> bool {
    // WINAPI: TRUE as BOOL, CTRL_C_EVENT as DWORD.
    unsafe { SetConsoleCtrlHandler(Some(ignore_ctrl_c), 1) != 0 }
}

#[cfg(windows)]
unsafe extern "system" fn ignore_ctrl_c(event: u32) -> i32 {
    if event == 0 {
        // CTRL_C_EVENT (0) and CTRL_BREAK_EVENT (1) both arrive here on a console.
        return 1;
    }
    0
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SetConsoleCtrlHandler(
        handler: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
}

#[cfg(not(windows))]
fn install_interrupt_ignore() -> bool {
    false
}

#[cfg(windows)]
fn restore_interrupt(installed: bool) {
    if installed {
        unsafe {
            SetConsoleCtrlHandler(Some(ignore_ctrl_c), 0);
        }
    }
}

#[cfg(not(windows))]
fn restore_interrupt(_installed: bool) {}
