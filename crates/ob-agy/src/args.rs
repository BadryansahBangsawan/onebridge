//! Argument parsing, a direct port of agyp's small hand-written parser.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, Result};
use crate::suggest::{ALL_COMMAND_NAMES, command_aliases};

#[derive(Debug, Clone, Default)]
pub struct ParsedArgs {
    pub command: String,
    /// Positional arguments after the command.
    pub positional: Vec<String>,
    /// `--foo` boolean flags, without the dashes.
    pub flags: BTreeSet<String>,
    /// `--label x` style options.
    pub options: BTreeMap<String, String>,
    /// Everything after a bare `--`, forwarded to agy untouched.
    pub passthrough: Vec<String>,
}

impl ParsedArgs {
    pub fn has_flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }

    pub fn option(&self, name: &str) -> Option<&str> {
        self.options.get(name).map(String::as_str)
    }
}

const VALUE_OPTIONS: [&str; 2] = ["label", "email"];

fn is_label_command(command: &str) -> bool {
    let aliases = command_aliases();
    let primary = aliases.get(command).copied().unwrap_or(command);
    primary == "login" || primary == "adopt"
}

pub fn parse_args(argv: &[String]) -> Result<ParsedArgs> {
    let separator = argv.iter().position(|arg| arg == "--");
    let (own, passthrough) = match separator {
        Some(at) => (&argv[..at], argv[at + 1..].to_vec()),
        None => (argv, Vec::new()),
    };

    let mut flags = BTreeSet::new();
    let mut options = BTreeMap::new();
    let mut positional = Vec::new();

    let mut index = 0;
    while index < own.len() {
        let arg = &own[index];
        if arg == "-h" {
            flags.insert("help".to_string());
        } else if arg == "-d" {
            flags.insert("default-browser".to_string());
        } else if let Some(name) = arg.strip_prefix("--") {
            let (option_name, inline_value) = match name.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (name, None),
            };
            if VALUE_OPTIONS.contains(&option_name) {
                let value = match inline_value {
                    Some(value) => value.to_string(),
                    None => {
                        index += 1;
                        own.get(index).cloned().unwrap_or_default()
                    }
                };
                if value.is_empty() {
                    return Err(Error::user(format!("--{option_name} needs a value")));
                }
                options.insert(option_name.to_string(), value);
            } else if matches!(option_name, "browser" | "system-browser" | "no-guest") {
                flags.insert("default-browser".to_string());
            } else {
                flags.insert(option_name.to_string());
            }
        } else {
            positional.push(arg.clone());
        }
        index += 1;
    }

    let mut command = positional
        .first()
        .map(|arg| arg.to_ascii_lowercase())
        .unwrap_or_else(|| "help".to_string());
    let mut remaining = if positional.is_empty() {
        Vec::new()
    } else {
        positional[1..].to_vec()
    };

    // `<label> login` / `<label> adopt` normalizes to command `login` plus a label.
    if positional.len() >= 2 && !ALL_COMMAND_NAMES.contains(&command.as_str()) {
        let candidate = positional[1].to_ascii_lowercase();
        if is_label_command(&candidate) {
            command = candidate;
            if !options.contains_key("label") {
                options.insert("label".to_string(), positional[0].clone());
            }
            remaining = positional[2..].to_vec();
        }
    }

    // `login <label>` takes the positional label when --label was not given.
    if is_label_command(&command) && !options.contains_key("label") && !remaining.is_empty() {
        options.insert("label".to_string(), remaining.remove(0));
    }

    Ok(ParsedArgs {
        command,
        positional: remaining,
        flags,
        options,
        passthrough,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn splits_command_positional_flags_and_passthrough() {
        let parsed = parse_args(&args(&[
            "run",
            "work",
            "--force",
            "--",
            "--verbose",
            "debug",
        ]))
        .expect("parse");
        assert_eq!(parsed.command, "run");
        assert_eq!(parsed.positional, vec!["work"]);
        assert!(parsed.has_flag("force"));
        assert_eq!(parsed.passthrough, vec!["--verbose", "debug"]);
    }

    #[test]
    fn reads_label_as_a_value_option() {
        let parsed = parse_args(&args(&["login", "--label", "personal"])).expect("parse");
        assert_eq!(parsed.option("label"), Some("personal"));
        assert!(!parsed.has_flag("label"));
        assert!(parsed.positional.is_empty());
    }

    #[test]
    fn parses_equals_syntax() {
        let parsed = parse_args(&args(&["login", "--label=work"])).expect("parse");
        assert_eq!(parsed.option("label"), Some("work"));
    }

    #[test]
    fn rejects_label_without_a_value() {
        assert!(parse_args(&args(&["login", "--label"])).is_err());
        assert!(parse_args(&args(&["login", "--label="])).is_err());
    }

    #[test]
    fn defaults_to_help() {
        assert_eq!(parse_args(&[]).expect("parse").command, "help");
        assert!(parse_args(&args(&["-h"])).expect("parse").has_flag("help"));
    }

    #[test]
    fn normalizes_case_and_positional_labels() {
        assert_eq!(
            parse_args(&args(&["STATUS"])).expect("parse").command,
            "status"
        );
        let after = parse_args(&args(&["login", "pa"])).expect("parse");
        assert_eq!(after.command, "login");
        assert_eq!(after.option("label"), Some("pa"));
        assert!(after.positional.is_empty());
        for command in ["login", "adopt", "save"] {
            let before = parse_args(&args(&["pa", command])).expect("parse");
            assert_eq!(before.command, command);
            assert_eq!(before.option("label"), Some("pa"));
        }
        let explicit = parse_args(&args(&["login", "--label", "explicit", "pa"])).expect("parse");
        assert_eq!(explicit.option("label"), Some("explicit"));
        let known = parse_args(&args(&["use", "pa"])).expect("parse");
        assert_eq!(known.command, "use");
        assert_eq!(known.positional, vec!["pa"]);
        assert_eq!(known.option("label"), None);
    }
}
