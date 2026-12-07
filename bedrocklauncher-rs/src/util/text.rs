//! Text helpers: identifiers, version strings, CLI argument parsing and simple CSV.

use crate::error::{Error, Result};

/// Reported architecture of the running machine, matching the strings used by the catalogs
/// (`x64`, `x86`, `arm64`).
pub fn current_architecture() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    {
        "x64"
    }
    #[cfg(target_arch = "x86")]
    {
        "x86"
    }
    #[cfg(target_arch = "aarch64")]
    {
        "arm64"
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")))]
    {
        "unknown"
    }
}

/// Normalises an architecture label. `amd64`, `x86_64` and `win64` all mean `x64`.
pub fn normalize_architecture(value: &str) -> String {
    let trimmed = value.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "amd64" | "x86_64" | "x64" | "win64" => "x64".to_owned(),
        "i386" | "i686" | "x86" | "win32" => "x86".to_owned(),
        "arm64" | "aarch64" => "arm64".to_owned(),
        "arm" => "arm".to_owned(),
        "neutral" | "anycpu" | "any cpu" => "neutral".to_owned(),
        _ => trimmed,
    }
}

/// True when a package built for `package_arch` can run on `host_arch`.
/// `neutral` packages run everywhere; `x86` also runs on `x64`.
pub fn architecture_is_compatible(host_arch: &str, package_arch: &str) -> bool {
    let host = normalize_architecture(host_arch);
    let package = normalize_architecture(package_arch);
    if package == "neutral" || package == host {
        return true;
    }
    host == "x64" && package == "x86"
}

/// True when the architecture label names a game package architecture.
pub fn is_game_architecture(value: &str) -> bool {
    matches!(
        normalize_architecture(value).as_str(),
        "x64" | "x86" | "arm64" | "arm"
    )
}

/// A dotted numeric version such as `1.21.120.4`, ordering correctly (`1.10 > 1.9`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct VersionNumber {
    parts: [u64; 4],
}

impl VersionNumber {
    pub fn new(parts: [u64; 4]) -> Self {
        VersionNumber { parts }
    }

    /// Parses a *complete* four-part version (`major.minor.patch.revision`).
    pub fn parse(text: &str) -> Option<VersionNumber> {
        let trimmed = text.trim();
        let mut parts = [0u64; 4];
        let mut count = 0;
        for piece in trimmed.split('.') {
            if count == 4 || piece.is_empty() || !piece.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            parts[count] = piece.parse().ok()?;
            count += 1;
        }
        if count != 4 {
            return None;
        }
        Some(VersionNumber { parts })
    }

    /// Parses the Minecraft version prefix of a longer string, e.g.
    /// `1.21.120.4 (Beta build 5)` -> `1.21.120.4`. Mirrors the C# `MinecraftVersion` regex,
    /// which accepts one to four dot-separated groups and pads the rest with zeroes, so
    /// `1.21.50` and the minimum `1.21.50` compare equal.
    pub fn parse_prefix(text: &str) -> Option<VersionNumber> {
        let mut parts = [0u64; 4];
        let mut groups = 0;
        for piece in text.trim().split('.') {
            // The last group may be followed by anything (`1.21.120.4 (Beta)`, `1.21.120.4-preview`).
            let digits: String = piece.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            if digits.is_empty() || groups == 4 {
                break;
            }
            parts[groups] = digits.parse().ok()?;
            groups += 1;
        }
        if groups == 0 {
            return None;
        }
        Some(VersionNumber { parts })
    }

    pub fn parts(&self) -> [u64; 4] {
        self.parts
    }

    pub fn major(&self) -> u64 {
        self.parts[0]
    }
}

impl std::fmt::Display for VersionNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}",
            self.parts[0], self.parts[1], self.parts[2], self.parts[3]
        )
    }
}

/// Windows batch launcher arguments, parsed where available and passed through otherwise.
///
/// The C# launcher accepted `--console`, `--help`, `--nowindow`, `--editor`, `--launch
/// <profile> <installation>`, `--closeOnLaunch` and `--keepOpenOnLaunch`, and treated anything
/// else as an invalid argument. This parser keeps that contract but never exits the process: it
/// returns the parsed command and lets the entry point decide what to do, and the comparison is
/// case-sensitive exactly like the original `switch` statement.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StartupArguments {
    pub show_console: bool,
    pub no_window: bool,
    pub editor: bool,
    pub close_on_launch: bool,
    pub keep_open_on_launch: bool,
    pub help: bool,
    /// `--launch <profile> <installation>` payload.
    pub launch: Option<(String, String)>,
}

impl StartupArguments {
    /// Parses `args` (the process arguments, without the executable name).
    pub fn parse<I, S>(args: I) -> Result<StartupArguments>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let args: Vec<String> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_owned())
            .collect();
        let mut parsed = StartupArguments::default();
        let mut index = 0;

        while index < args.len() {
            let argument = args[index].as_str();
            match argument {
                "--console" => parsed.show_console = true,
                "--help" | "-h" | "/?" => parsed.help = true,
                "--nowindow" => parsed.no_window = true,
                "--editor" => parsed.editor = true,
                "--closeOnLaunch" => parsed.close_on_launch = true,
                "--keepOpenOnLaunch" => parsed.keep_open_on_launch = true,
                "--launch" => {
                    let profile = args.get(index + 1).ok_or_else(|| {
                        Error::invalid("--launch needs a profile name and an installation name")
                    })?;
                    let installation = args.get(index + 2).ok_or_else(|| {
                        Error::invalid("--launch needs an installation name after the profile name")
                    })?;
                    if profile.is_empty() || installation.is_empty() {
                        return Err(Error::invalid("--launch names must not be empty"));
                    }
                    parsed.launch = Some((profile.clone(), installation.clone()));
                    index += 2;
                }
                other => {
                    return Err(Error::invalid(format!(
                        "unknown argument '{other}', try --help"
                    )))
                }
            }
            index += 1;
        }

        Ok(parsed)
    }

    /// Help text shown for `--help`.
    pub fn help_text() -> &'static str {
        "BedrockLauncher - unofficial Minecraft Bedrock launcher (Rust edition)\n\
         \n\
         Usage: bedrocklauncher [options]\n\
         \n\
         Options:\n\
           --console                       Show the launcher console\n\
           --help                          Show the available arguments\n\
           --nowindow                      Do not open the launcher window\n\
           --editor                        Launch the Creator Tools editor instead of the game\n\
           --launch <profile> <install>    Launch the named installation of a profile\n\
           --closeOnLaunch                 Close the launcher after --launch\n\
           --keepOpenOnLaunch              Keep the launcher open after --launch\n"
    }
}

/// Splits a comma separated value, trimming entries and dropping empty ones.
pub fn split_csv(text: &str) -> Vec<String> {
    text.split(',')
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_owned())
        .collect()
}

/// Joins values with `, `.
pub fn join_csv<S: AsRef<str>>(values: &[S]) -> String {
    values
        .iter()
        .map(|value| value.as_ref())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Replaces the characters Windows forbids in file and folder names.
pub fn sanitize_file_name(name: &str) -> String {
    const INVALID: [char; 9] = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let mut out: String = name
        .chars()
        .map(|ch| {
            if INVALID.contains(&ch) || (ch as u32) < 0x20 {
                '_'
            } else {
                ch
            }
        })
        .collect();
    // Windows also rejects names ending in a space or a dot.
    while out.ends_with(' ') || out.ends_with('.') {
        out.pop();
    }
    if out.is_empty() {
        out.push('_');
    }
    out
}

/// Truncates `text` to `width` characters, adding an ellipsis when it was shortened.
pub fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn architectures_normalise() {
        assert_eq!(normalize_architecture("AMD64"), "x64");
        assert_eq!(normalize_architecture("AArch64"), "arm64");
        assert_eq!(normalize_architecture(" win32 "), "x86");
        assert!(is_game_architecture("X64"));
        assert!(!is_game_architecture("neutral"));
    }

    #[test]
    fn compatibility_rules() {
        assert!(architecture_is_compatible("x64", "x64"));
        assert!(architecture_is_compatible("x64", "x86"));
        assert!(architecture_is_compatible("x64", "neutral"));
        assert!(!architecture_is_compatible("x86", "x64"));
        assert!(!architecture_is_compatible("arm64", "x64"));
        assert!(architecture_is_compatible("arm64", "arm64"));
    }

    #[test]
    fn versions_compare_numerically() {
        let a = VersionNumber::parse("1.9.0.0").unwrap();
        let b = VersionNumber::parse("1.10.0.0").unwrap();
        assert!(a < b);
        assert!(VersionNumber::parse("1.2.3").is_none());
        assert_eq!(
            VersionNumber::parse("1.2.3.4 ").unwrap().to_string(),
            "1.2.3.4"
        );
        assert!(VersionNumber::parse("1..3.4").is_none());
        assert!(VersionNumber::parse("1.2.3.x").is_none());
    }

    #[test]
    fn version_prefixes_follow_the_csharp_regex() {
        let parsed = VersionNumber::parse_prefix("1.21.120.4 (Beta)").unwrap();
        assert_eq!(parsed, VersionNumber::new([1, 21, 120, 4]));
        // Leading text is not allowed.
        assert!(VersionNumber::parse_prefix("v1.21.120.4").is_none());
        // Short forms are padded: `1.21` compares below `1.21.50`.
        assert_eq!(
            VersionNumber::parse_prefix("1.21"),
            Some(VersionNumber::new([1, 21, 0, 0]))
        );
        assert_eq!(
            VersionNumber::parse_prefix("1.21.50"),
            Some(VersionNumber::new([1, 21, 50, 0]))
        );
        assert!(VersionNumber::parse_prefix("").is_none());
    }

    #[test]
    fn startup_arguments_parse() {
        let parsed =
            StartupArguments::parse(["--console", "--launch", "Main", "Latest Release"]).unwrap();
        assert!(parsed.show_console);
        assert_eq!(
            parsed.launch.unwrap(),
            ("Main".to_owned(), "Latest Release".to_owned())
        );

        let parsed = StartupArguments::parse(["--closeOnLaunch", "--editor"]).unwrap();
        assert!(parsed.close_on_launch);
        assert!(parsed.editor);

        assert!(StartupArguments::parse(["--launch", "Main"]).is_err());
        assert!(StartupArguments::parse(["--bogus"]).is_err());
        // Case-sensitive, like the original switch statement.
        assert!(StartupArguments::parse(["--CLOSEONLAUNCH"]).is_err());
        assert!(StartupArguments::help_text().contains("--launch"));
    }

    #[test]
    fn sanitising_and_truncating() {
        assert_eq!(sanitize_file_name("a/b:c*?"), "a_b_c__");
        assert_eq!(sanitize_file_name("trailing. "), "trailing");
        assert_eq!(sanitize_file_name(""), "_");
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello", 4), "hel…");
        assert_eq!(truncate("hello", 0), "");
    }

    #[test]
    fn csv_helpers() {
        assert_eq!(split_csv(" a, b ,,c "), vec!["a", "b", "c"]);
        assert_eq!(join_csv(&["a", "b"]), "a, b");
    }
}
