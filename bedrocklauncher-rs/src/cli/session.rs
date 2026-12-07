//! Interactive session for a double-clicked launcher.
//!
//! The Windows artifact is a console program. Started with a command (`bedrocklauncher list`) it
//! behaves like any other CLI and exits. Started *without* one, which is what a double-click does,
//! it shows an overview and keeps the window open for further commands. Without this the window
//! opened and closed again immediately, which looks exactly like a crash.
//!
//! The session only reads lines and forwards them to [`crate::cli::run`], so it stays testable: the
//! tests drive it with an in-memory input and capture the printed text.

use std::io::{BufRead, Write};

use crate::cli::{self, Cli, CommandOutput};

use super::commands::Context;

/// Reads command lines and prints their output until `exit`, `quit` or end of input.
///
/// Returns the exit code of the last command, which is what a scripted caller wants to see.
pub fn run_interactive<R: BufRead, W: Write>(
    context: &Context<'_>,
    mut input: R,
    mut output: W,
) -> std::io::Result<i32> {
    // `//` so the same text is a comment for cmd.exe as well.
    let _ = writeln!(
        output,
        "{} - type 'help' for the commands and 'exit' to close this window.",
        crate::version_line()
    );

    let mut last_code = 0;
    loop {
        // The prompt is written before the read, so the window is never blank while waiting.
        let _ = write!(output, "\nbedrocklauncher> ");
        let _ = output.flush();

        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            // End of input (a pipe ran out, or the user pressed Ctrl+Z then Enter).
            let _ = writeln!(output);
            return Ok(last_code);
        }

        let words = split_words(&line);
        if words.is_empty() {
            continue;
        }

        let result = dispatch(context, &words);
        for text in &result.stdout {
            let _ = writeln!(output, "{text}");
        }
        for text in &result.stderr {
            let _ = writeln!(output, "error: {text}");
        }
        last_code = result.code;
        if result.finished {
            let _ = writeln!(output, "Closing. The window can be closed now.");
            return Ok(last_code);
        }
    }
}

/// A built-in command that ends the session.
fn is_exit(words: &[String]) -> bool {
    matches!(
        words[0].to_ascii_lowercase().as_str(),
        "exit" | "quit" | ":q"
    )
}

fn dispatch(context: &Context<'_>, words: &[String]) -> CommandOutput {
    if is_exit(words) {
        return CommandOutput::new().finish();
    }
    // Typing `help` inside the session is friendlier than sending the user to `--help`.
    if words[0].eq_ignore_ascii_case("help") {
        return CommandOutput::new().line(cli::help_text());
    }
    match Cli::parse(words) {
        Ok(cli) => cli::run(&cli, context),
        Err(message) => CommandOutput::new().error(message),
    }
}

/// Splits a line into words, honouring double quotes so paths with spaces work.
pub fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut open = false;
    for character in line.trim().chars() {
        match character {
            '"' => {
                quoted = !quoted;
                open = true;
            }
            character if character.is_whitespace() && !quoted => {
                if open {
                    words.push(std::mem::take(&mut current));
                    open = false;
                }
            }
            character => {
                current.push(character);
                open = true;
            }
        }
    }
    if open {
        words.push(current);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::process::ScriptedRunner;

    fn session(input: &str) -> String {
        let runner = ScriptedRunner::new();
        let root = std::env::temp_dir().join(format!(
            "bedrocklauncher-session-{}-{}",
            std::process::id(),
            input.len()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let context = Context::new(&root, &runner, None);
        let mut out = Vec::new();
        run_interactive(&context, input.as_bytes(), &mut out).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn splitting_words_keeps_quoted_paths_together() {
        assert_eq!(
            split_words(r#"install 1.21 "C:\some dir\file.appx"  "#),
            vec!["install", "1.21", r"C:\some dir\file.appx"]
        );
        assert!(split_words("   ").is_empty());
    }

    #[test]
    fn the_session_runs_commands_and_stays_open_until_exit() {
        let printed = session("version\nstatus\nexit\n");
        assert!(printed.contains("bedrocklauncher>"), "{printed}");
        // `version` printed once, the prompt is repeated after every command, and the welcome
        // line carries the version too.
        assert_eq!(
            printed.matches(crate::version_line().as_str()).count(),
            3,
            "{printed}"
        );
        assert!(printed.contains("Data folder:"), "{printed}");
        assert!(printed.contains("Closing."), "{printed}");
    }

    #[test]
    fn end_of_input_closes_the_session() {
        let printed = session("version\n");
        assert!(printed.contains(&crate::version_line()), "{printed}");
    }

    #[test]
    fn help_and_unknown_commands_are_handled_in_the_session() {
        let printed = session("help\nbogus --nope\nquit\n");
        assert!(printed.contains("Usage:"), "{printed}");
        assert!(printed.contains("error: unknown"), "{printed}");
        assert!(printed.contains("Closing."), "{printed}");
    }
}
