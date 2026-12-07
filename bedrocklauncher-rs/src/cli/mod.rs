//! Command line front end.
//!
//! The original launcher accepted a handful of start-up switches; this module implements the same
//! switches plus the maintenance commands a launcher needs (`list`, `install`, `launch`, `status`).
//! Everything returns a [`CommandOutput`] instead of printing, so the behaviour is unit-testable
//! and the binary only has to forward the text to stdout/stderr.

pub mod commands;
pub mod session;

pub use commands::run;

use std::path::PathBuf;

use crate::util::text::StartupArguments;

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Cli {
    pub startup: StartupArguments,
    /// `list`, `install`, `launch`, `status`, `profiles`, `refresh`, `cache`, `paths`.
    pub command: Option<Command>,
    /// Data folder override (`--data <dir>`).
    pub data_directory: Option<PathBuf>,
    pub portable: Option<bool>,
    /// `--log-level <level>`.
    pub log_level: Option<crate::log::Level>,
    pub offline: bool,
    pub yes: bool,
}

/// Sub-commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    List {
        channel: Option<crate::model::VersionType>,
    },
    Install {
        version: String,
        profile: Option<String>,
        installation: Option<String>,
    },
    Launch {
        profile: Option<String>,
        installation: Option<String>,
        editor: bool,
    },
    /// Downloads the package of a version into `<data>/downloads` without installing it.
    Download {
        version: String,
    },
    Status,
    Profiles,
    Refresh,
    Cache {
        clear: bool,
    },
    Paths,
    Version,
}

/// Text produced by a command.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandOutput {
    pub stdout: Vec<String>,
    pub stderr: Vec<String>,
    pub code: i32,
    /// Set by `exit`, so a session can tell "the user asked to quit" apart from an ordinary
    /// command result.
    pub finished: bool,
}

impl CommandOutput {
    pub fn new() -> CommandOutput {
        CommandOutput::default()
    }

    pub fn line(mut self, text: impl Into<String>) -> CommandOutput {
        self.stdout.push(text.into());
        self
    }

    pub fn error(mut self, text: impl Into<String>) -> CommandOutput {
        self.stderr.push(text.into());
        self.code = 1;
        self
    }

    /// Marks the session as finished (`exit`/`quit`); nothing is printed for it.
    pub fn finish(mut self) -> CommandOutput {
        self.finished = true;
        self.code = 0;
        self
    }

    pub fn text(&self) -> String {
        self.stdout.join("\n")
    }

    pub fn error_text(&self) -> String {
        self.stderr.join("\n")
    }
}

/// Help text for the whole program.
pub fn help_text() -> String {
    let mut text = String::new();
    text.push_str(&format!("{}\n\n", crate::version_line()));
    text.push_str(
        "Usage:\n  bedrocklauncher [options] [command]\n\
         \n\
         Started without a command (for example by double-clicking the .exe) the launcher opens\n\
         an interactive session and keeps the window open. Type a command there, or 'exit'.\n\
         \n\
         Options:\n\
           --help                 Show this help\n\
           --version              Print the launcher version\n\
           --console              Also print diagnostics to stderr\n\
           --nowindow             Do not open the interactive window (print and exit)\n\
           --data <dir>           Use <dir> as the data folder for this run\n\
           --portable             Keep the data folder next to the executable\n\
           --offline              Do not contact the network\n\
           --log-level <level>    trace, debug, info, warn\n\
           --yes                  Answer yes to confirmation prompts\n\n\
         Commands:\n\
           list [--releases|--betas|--previews]   List known Minecraft versions\n\
           install <version>                      Download and install a version\n\
           download <version>                     Download the package into <data>/downloads\n\
           launch [<profile> <installation>]      Launch the game\n\
           profiles                               Show profiles and installations\n\
           status                                 Show a short overview\n\
           refresh                                Refresh the GDK version catalogue\n\
           cache --clear                          Delete the remote document cache\n\
           paths                                  Print the folders the launcher uses\n\n\
         Start-up switches kept from the original launcher:\n\
           --editor                               Launch Creator Tools\n\
           --launch <profile> <installation>      Same as the launch command\n\
           --closeOnLaunch / --keepOpenOnLaunch   Window behaviour after --launch\n",
    );
    text
}

impl Cli {
    /// Parses `args` (without the executable name).
    pub fn parse<I, S>(args: I) -> Result<Cli, String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let args: Vec<String> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_owned())
            .collect();
        let mut cli = Cli::default();
        let mut positional: Vec<String> = Vec::new();
        let mut index = 0;

        while index < args.len() {
            let argument = args[index].as_str();
            match argument {
                "--help" | "-h" | "/?" => cli.startup.help = true,
                "--version" | "-V" => {
                    cli.command = Some(Command::Version);
                }
                "--console" => cli.startup.show_console = true,
                "--nowindow" => cli.startup.no_window = true,
                "--editor" => cli.startup.editor = true,
                "--closeOnLaunch" => cli.startup.close_on_launch = true,
                "--keepOpenOnLaunch" => cli.startup.keep_open_on_launch = true,
                "--offline" => cli.offline = true,
                "--yes" | "-y" => cli.yes = true,
                "--portable" => cli.portable = Some(true),
                "--no-portable" => cli.portable = Some(false),
                "--launch" => {
                    let profile = args
                        .get(index + 1)
                        .ok_or_else(|| "--launch needs a profile name".to_owned())?;
                    let installation = args
                        .get(index + 2)
                        .ok_or_else(|| "--launch needs an installation name".to_owned())?;
                    cli.command = Some(Command::Launch {
                        profile: Some(profile.clone()),
                        installation: Some(installation.clone()),
                        editor: cli.startup.editor,
                    });
                    index += 2;
                }
                "--data" => {
                    let directory = args
                        .get(index + 1)
                        .ok_or_else(|| "--data needs a directory".to_owned())?;
                    cli.data_directory = Some(PathBuf::from(directory));
                    index += 1;
                }
                "--log-level" => {
                    let level = args
                        .get(index + 1)
                        .ok_or_else(|| "--log-level needs a level".to_owned())?;
                    cli.log_level = Some(
                        crate::log::Level::parse(level)
                            .ok_or_else(|| format!("'{level}' is not a log level"))?,
                    );
                    index += 1;
                }
                "--releases" => positional.push("--releases".to_owned()),
                "--betas" => positional.push("--betas".to_owned()),
                "--previews" => positional.push("--previews".to_owned()),
                "--clear" => positional.push("--clear".to_owned()),
                other if other.starts_with('-') => {
                    return Err(format!("unknown option '{other}', try --help"))
                }
                other => positional.push(other.to_owned()),
            }
            index += 1;
        }

        // `--help` wins over any command and keeps the positional words out of the way.
        if cli.startup.help {
            cli.command = None;
            return Ok(cli);
        }

        if cli.command.is_none() {
            cli.command = Cli::command_from_positional(&positional)?;
        }

        if let Some(Command::Launch { editor, .. }) = &mut cli.command {
            *editor = *editor || cli.startup.editor;
        }

        Ok(cli)
    }

    fn command_from_positional(positional: &[String]) -> Result<Option<Command>, String> {
        let Some(name) = positional.first() else {
            return Ok(None);
        };
        let rest = &positional[1..];
        match name.as_str() {
            "list" => {
                let channel = if rest.iter().any(|flag| flag == "--releases") {
                    Some(crate::model::VersionType::Release)
                } else if rest.iter().any(|flag| flag == "--betas") {
                    Some(crate::model::VersionType::Beta)
                } else if rest.iter().any(|flag| flag == "--previews") {
                    Some(crate::model::VersionType::Preview)
                } else {
                    None
                };
                Ok(Some(Command::List { channel }))
            }
            "install" => {
                let version = rest
                    .first()
                    .ok_or_else(|| "install needs a version (see 'list')".to_owned())?;
                Ok(Some(Command::Install {
                    version: version.clone(),
                    profile: rest.get(1).cloned(),
                    installation: rest.get(2).cloned(),
                }))
            }
            "download" => {
                let version = rest
                    .first()
                    .ok_or_else(|| "download needs a version (see 'list')".to_owned())?;
                Ok(Some(Command::Download {
                    version: version.clone(),
                }))
            }
            "launch" => Ok(Some(Command::Launch {
                profile: rest.first().cloned(),
                installation: rest.get(1).cloned(),
                editor: false,
            })),
            "status" => Ok(Some(Command::Status)),
            "profiles" => Ok(Some(Command::Profiles)),
            "refresh" => Ok(Some(Command::Refresh)),
            "paths" => Ok(Some(Command::Paths)),
            "version" => Ok(Some(Command::Version)),
            "cache" => Ok(Some(Command::Cache {
                clear: rest.iter().any(|flag| flag == "--clear"),
            })),
            other => Err(format!("unknown command '{other}', try --help")),
        }
    }

    /// The launch target described by the command line, if any.
    pub fn launch_target(&self) -> Option<(Option<String>, Option<String>, bool)> {
        match &self.command {
            Some(Command::Launch {
                profile,
                installation,
                editor,
            }) => Some((profile.clone(), installation.clone(), *editor)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VersionType;

    #[test]
    fn parses_startup_switches() {
        let cli = Cli::parse(["--console", "--nowindow", "--editor"]).unwrap();
        assert!(cli.startup.show_console);
        assert!(cli.startup.no_window);
        assert!(cli.startup.editor);
        assert!(cli.command.is_none());
    }

    #[test]
    fn parses_the_original_launch_switch() {
        let cli = Cli::parse(["--launch", "Main", "Latest Release", "--editor"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Launch {
                profile: Some("Main".to_owned()),
                installation: Some("Latest Release".to_owned()),
                editor: true
            })
        );
        assert_eq!(
            cli.launch_target(),
            Some((
                Some("Main".to_owned()),
                Some("Latest Release".to_owned()),
                true
            ))
        );
    }

    #[test]
    fn parses_commands() {
        let cli = Cli::parse(["list", "--previews"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::List {
                channel: Some(VersionType::Preview)
            })
        );
        let cli = Cli::parse(["install", "1.21.120.4"]).unwrap();
        match cli.command {
            Some(Command::Install { version, .. }) => assert_eq!(version, "1.21.120.4"),
            other => panic!("unexpected {other:?}"),
        }
        let cli = Cli::parse(["cache", "--clear"]).unwrap();
        assert_eq!(cli.command, Some(Command::Cache { clear: true }));
        assert_eq!(Cli::parse(["paths"]).unwrap().command, Some(Command::Paths));
        assert_eq!(
            Cli::parse(["version"]).unwrap().command,
            Some(Command::Version)
        );
    }

    #[test]
    fn parses_options() {
        let cli = Cli::parse([
            "--data",
            "/tmp/x",
            "--portable",
            "--offline",
            "--log-level",
            "debug",
        ])
        .unwrap();
        assert_eq!(cli.data_directory, Some(PathBuf::from("/tmp/x")));
        assert_eq!(cli.portable, Some(true));
        assert!(cli.offline);
        assert_eq!(cli.log_level, Some(crate::log::Level::Debug));
    }

    #[test]
    fn rejects_invalid_input() {
        assert!(Cli::parse(["--nope"]).is_err());
        assert!(Cli::parse(["bogus"]).is_err());
        assert!(Cli::parse(["install"]).is_err());
        assert!(Cli::parse(["--data"]).is_err());
        assert!(Cli::parse(["--log-level", "loud"]).is_err());
        assert!(Cli::parse(["--launch"]).is_err());
    }

    #[test]
    fn help_mentions_every_command() {
        let text = help_text();
        for command in [
            "list", "install", "launch", "profiles", "status", "refresh", "cache", "paths",
        ] {
            assert!(text.contains(command), "help is missing {command}");
        }
    }

    #[test]
    fn outputs_accumulate() {
        let output = CommandOutput::new().line("a").line("b").error("bad");
        assert_eq!(output.text(), "a\nb");
        assert_eq!(output.code, 1);
        assert_eq!(output.error_text(), "bad");
    }
}
