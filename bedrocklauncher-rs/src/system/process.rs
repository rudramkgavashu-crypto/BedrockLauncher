//! Child process execution behind a trait, so the package manager can be tested without Windows.

use std::path::Path;
use std::process::Command;

use crate::error::{Error, Result};

/// Captured result of a child process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl ProcessOutput {
    pub fn success(&self) -> bool {
        self.status == 0
    }

    /// The most useful error text: stderr when present, stdout otherwise.
    pub fn failure_message(&self) -> String {
        let stderr = self.stderr.trim();
        let stdout = self.stdout.trim();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            "no output"
        };
        format!("exit code {}: {}", self.status, detail)
    }
}

/// Runs programs.
pub trait CommandRunner: Send + Sync {
    /// Runs `program` with `args` and returns the captured output. A non-zero exit status is
    /// *not* an error here: callers decide whether the status matters.
    fn run(&self, program: &str, args: &[String]) -> Result<ProcessOutput>;

    /// Starts `program` detached from the launcher (used to open folders and URLs).
    fn spawn_detached(&self, program: &str, args: &[String]) -> Result<()>;
}

/// Executes real processes.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl SystemRunner {
    pub fn new() -> SystemRunner {
        SystemRunner
    }

    fn command(program: &str, args: &[String]) -> Command {
        let mut command = Command::new(program);
        command.args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // Do not flash a console window for background helpers.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }
}

impl CommandRunner for SystemRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<ProcessOutput> {
        let output = Self::command(program, args)
            .output()
            .map_err(|error| Error::io(format!("could not run {program}"), error))?;
        Ok(ProcessOutput {
            status: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn spawn_detached(&self, program: &str, args: &[String]) -> Result<()> {
        Self::command(program, args)
            .spawn()
            .map(|_| ())
            .map_err(|error| Error::process(format!("could not start {program}: {error}")))
    }
}

/// A runner that records commands and replays canned results - used by the unit tests.
#[derive(Debug, Default)]
pub struct ScriptedRunner {
    inner: std::sync::Mutex<ScriptedState>,
}

#[derive(Debug, Default)]
struct ScriptedState {
    invocations: Vec<(String, Vec<String>)>,
    responses: Vec<(String, ProcessOutput)>,
}

impl ScriptedRunner {
    pub fn new() -> ScriptedRunner {
        ScriptedRunner::default()
    }

    /// Records a result for any invocation whose program contains `needle`.
    pub fn respond(&self, needle: &str, output: ProcessOutput) {
        if let Ok(mut state) = self.inner.lock() {
            state.responses.push((needle.to_owned(), output));
        }
    }

    /// Convenience: a successful invocation with the given stdout.
    pub fn respond_ok(&self, needle: &str, stdout: &str) {
        self.respond(
            needle,
            ProcessOutput {
                status: 0,
                stdout: stdout.to_owned(),
                stderr: String::new(),
            },
        );
    }

    pub fn respond_fail(&self, needle: &str, stderr: &str) {
        self.respond(
            needle,
            ProcessOutput {
                status: 1,
                stdout: String::new(),
                stderr: stderr.to_owned(),
            },
        );
    }

    /// Every (program, args) pair in call order.
    pub fn invocations(&self) -> Vec<(String, Vec<String>)> {
        self.inner
            .lock()
            .map(|state| state.invocations.clone())
            .unwrap_or_default()
    }

    pub fn was_called_with(&self, needle: &str) -> bool {
        self.invocations().iter().any(|(program, args)| {
            program.contains(needle) || args.iter().any(|arg| arg.contains(needle))
        })
    }
}

impl CommandRunner for ScriptedRunner {
    fn run(&self, program: &str, args: &[String]) -> Result<ProcessOutput> {
        let mut state = self
            .inner
            .lock()
            .map_err(|_| Error::process("the scripted runner is poisoned"))?;
        state.invocations.push((program.to_owned(), args.to_vec()));

        let haystack = format!("{} {}", program, args.join(" "));
        // Later responses win, so a test can override an earlier rule.
        for (needle, output) in state.responses.iter().rev() {
            if haystack.contains(needle.as_str()) {
                return Ok(output.clone());
            }
        }
        Ok(ProcessOutput {
            status: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }

    fn spawn_detached(&self, program: &str, args: &[String]) -> Result<()> {
        if let Ok(mut state) = self.inner.lock() {
            state.invocations.push((program.to_owned(), args.to_vec()));
        }
        Ok(())
    }
}

/// Runs a PowerShell script and returns its stdout, treating a non-zero exit as an error.
pub fn run_powershell(runner: &dyn CommandRunner, script: &str) -> Result<String> {
    let output = runner.run(
        "powershell",
        &[
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-ExecutionPolicy".to_owned(),
            "Bypass".to_owned(),
            "-Command".to_owned(),
            script.to_owned(),
        ],
    )?;
    if output.success() {
        Ok(output.stdout)
    } else {
        Err(Error::process(format!(
            "PowerShell failed: {}",
            output.failure_message()
        )))
    }
}

/// Splits a command line into arguments the way `CommandLineToArgvW` does, including the
/// backslash rules: a run of `2n` backslashes before a quote produces `n` backslashes and toggles
/// quoting, while `2n+1` backslashes produce `n` backslashes and a literal quote.
pub fn split_command_line(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut started = false;
    let mut index = 0;

    while index < chars.len() {
        let ch = chars[index];

        if ch == '\\' {
            // Count the whole run of backslashes.
            let mut backslashes = 0;
            while index < chars.len() && chars[index] == '\\' {
                backslashes += 1;
                index += 1;
            }
            if index < chars.len() && chars[index] == '"' {
                // 2n backslashes + quote  -> n backslashes + quote toggles quoting
                // 2n+1 backslashes + quote -> n backslashes + literal quote
                for _ in 0..backslashes / 2 {
                    current.push('\\');
                }
                if backslashes % 2 == 1 {
                    current.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
                started = true;
                index += 1;
                continue;
            }
            for _ in 0..backslashes {
                current.push('\\');
            }
            started = true;
            continue;
        }

        match ch {
            '"' => {
                in_quotes = !in_quotes;
                started = true;
                index += 1;
            }
            ch if ch.is_whitespace() && !in_quotes => {
                if started || !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
                index += 1;
            }
            ch => {
                current.push(ch);
                started = true;
                index += 1;
            }
        }
    }

    if started || !current.is_empty() {
        args.push(current);
    }
    args
}

/// True when `path` exists (thin wrapper that reads better at call sites).
pub fn path_exists(path: impl AsRef<Path>) -> bool {
    path.as_ref().exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_runner_records_and_replays() {
        let runner = ScriptedRunner::new();
        runner.respond_ok("Get-AppxPackage", "Name\nMicrosoft.MinecraftUWP\n");
        let output = runner
            .run(
                "powershell",
                &["-Command".to_owned(), "Get-AppxPackage".to_owned()],
            )
            .unwrap();
        assert!(output.success());
        assert!(output.stdout.contains("Minecraft"));
        assert!(runner.was_called_with("Get-AppxPackage"));

        runner.respond_fail("Add-AppxPackage", "denied");
        let output = runner
            .run(
                "powershell",
                &["-Command".to_owned(), "Add-AppxPackage x".to_owned()],
            )
            .unwrap();
        assert!(!output.success());
        assert_eq!(output.failure_message(), "exit code 1: denied");
    }

    #[test]
    fn run_powershell_maps_failures() {
        let runner = ScriptedRunner::new();
        runner.respond_fail("boom", "kaput");
        let error = run_powershell(&runner, "boom").unwrap_err();
        assert_eq!(error.kind(), crate::error::ErrorKind::Process);
        assert!(error.to_string().contains("kaput"));
    }

    #[test]
    fn command_lines_are_split_like_windows() {
        assert_eq!(split_command_line("a b  c"), vec!["a", "b", "c"]);
        assert_eq!(split_command_line("\"a b\" c"), vec!["a b", "c"]);
        assert_eq!(
            split_command_line("--launch \"My Profile\" \"Latest Release\""),
            vec!["--launch", "My Profile", "Latest Release"]
        );
        assert_eq!(split_command_line(""), Vec::<String>::new());
        assert_eq!(split_command_line("a\\\"b"), vec!["a\"b"]);
        assert_eq!(split_command_line("a\\\\\"b\""), vec!["a\\b"]);
        assert_eq!(
            split_command_line("C:\\Games\\Minecraft"),
            vec!["C:\\Games\\Minecraft"]
        );
        assert_eq!(split_command_line("a \"\" b"), vec!["a", "", "b"]);
    }

    #[test]
    fn process_output_status_helpers() {
        let output = ProcessOutput {
            status: 0,
            stdout: "hi".into(),
            stderr: String::new(),
        };
        assert!(output.success());
        let failure = ProcessOutput {
            status: 2,
            stdout: String::new(),
            stderr: String::new(),
        };
        assert_eq!(failure.failure_message(), "exit code 2: no output");
    }
}
