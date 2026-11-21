//! Command-line launch flags for the Linux GTK4 shell.

/// Parsed CLI options for `crosspaste-linux`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchOptions {
    /// Start the service host without immediately presenting the history window.
    pub start_minimized: bool,
    /// Print the detected Linux session capabilities to stdout and exit without opening GTK.
    pub probe_session: bool,
    /// Print CLI usage information and exit.
    pub show_help: bool,
}

impl LaunchOptions {
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut options = Self::default();
        for arg in args {
            match arg.as_ref().to_ascii_lowercase().as_str() {
                "--minimize" => options.start_minimized = true,
                "--probe-session" => options.probe_session = true,
                "-h" | "--help" => options.show_help = true,
                _ => {}
            }
        }
        options
    }

    pub fn usage() -> &'static str {
        "Usage: crosspaste-linux [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --minimize        Start the service host without opening the history window\n\
         \x20 --probe-session   Print detected Linux session capabilities and exit\n\
         \x20 -h, --help        Show this help message"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_flags_case_insensitively() {
        let opts = LaunchOptions::parse(["crosspaste-linux", "--MINIMIZE", "--probe-session"]);
        assert!(opts.start_minimized);
        assert!(opts.probe_session);
        assert!(!opts.show_help);
    }

    #[test]
    fn defaults_to_false_and_ignores_unknown_flags() {
        let opts = LaunchOptions::parse(["crosspaste-linux", "--unknown"]);
        assert_eq!(opts, LaunchOptions::default());
    }

    #[test]
    fn parses_help_short_and_long() {
        assert!(LaunchOptions::parse(["crosspaste-linux", "-h"]).show_help);
        assert!(LaunchOptions::parse(["crosspaste-linux", "--help"]).show_help);
    }
}
