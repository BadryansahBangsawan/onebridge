//! Command line surface (PRD §5.2, §5.12).

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Clone, Debug, Parser)]
#[command(
    name = "onebridge",
    version,
    about = "One binary, one dashboard for every AI bridge"
)]
pub struct Cli {
    /// Override `ONEBRIDGE_HOST`.
    #[arg(long, global = true)]
    pub host: Option<String>,
    /// Override `ONEBRIDGE_PORT`.
    #[arg(long, global = true)]
    pub port: Option<u16>,
    /// Override `ONEBRIDGE_HOME`.
    #[arg(long, global = true)]
    pub home: Option<PathBuf>,
    /// Override `ONEBRIDGE_ADMIN_KEY`.
    #[arg(long = "admin-key", global = true)]
    pub admin_key: Option<String>,
    /// Override `ONEBRIDGE_TZ`.
    #[arg(long, global = true)]
    pub tz: Option<String>,
    /// Override `ONEBRIDGE_PROVIDERS` (comma separated).
    #[arg(long, global = true)]
    pub providers: Option<String>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Clone, Debug, Subcommand)]
pub enum Command {
    /// Start the daemon. This is also what `onebridge` with no subcommand does.
    Serve,
    /// Run the start sequence without opening the port and report each step.
    Doctor,
    /// Master key commands.
    Key {
        #[command(subcommand)]
        cmd: KeyCommand,
    },
    /// API key commands.
    Keys {
        #[command(subcommand)]
        cmd: KeysCommand,
    },
    /// Account commands.
    Accounts {
        #[command(subcommand)]
        cmd: AccountsCommand,
    },
    /// Import accounts from the old bridges (PRD §9 step 1).
    Import {
        /// Source to read: gsb, freecode, freepi, commandcode, agy or all.
        #[arg(long, default_value = "all")]
        from: String,
        /// Report what would change without writing to the database.
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// Scan this directory instead of the default state directories.
        #[arg(long)]
        path: Option<PathBuf>,
        /// Import gsb accounts as active. Only after gemini-stealth-bridge is stopped: two
        /// rotators on one cookie jar log the account out.
        #[arg(long)]
        activate: bool,
    },
    /// Log in to a provider through the local OneBridge instance (PRD §5.6.3).
    Login {
        /// Provider id: gemini, antigravity, freepi, freecode or commandcode.
        provider: String,
        /// Save the account on this peer instead of this instance (peer id or name).
        #[arg(long)]
        peer: Option<String>,
        /// Account label the dashboard shows.
        #[arg(long)]
        label: Option<String>,
        /// Account group.
        #[arg(long)]
        group: Option<String>,
        /// Egress proxy for the login and the receiving host's verification.
        #[arg(long = "proxy-url")]
        proxy_url: Option<String>,
    },
    /// The agy profile manager (macOS only), same arguments as `agyp`.
    Agy {
        /// Passed to `ob_agy::run_cli` as written.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the version.
    Version,
}

#[derive(Clone, Debug, Subcommand)]
pub enum KeyCommand {
    /// Write the master key to a new 0600 file. Refuses to overwrite.
    Export { file: PathBuf },
}

#[derive(Clone, Debug, Subcommand)]
pub enum KeysCommand {
    List,
    Create {
        name: String,
        /// Repeatable: `pool`, `group:<g>`, `account:<id>`, `mcp`, `mcp:admin`.
        #[arg(long = "scope", required = true)]
        scopes: Vec<String>,
    },
    Revoke {
        id: String,
    },
}

#[derive(Clone, Debug, Subcommand)]
pub enum AccountsCommand {
    List,
}

impl Cli {
    /// `onebridge` with no subcommand serves.
    pub fn command_or_serve(&self) -> Command {
        self.command.clone().unwrap_or(Command::Serve)
    }
}

/// `agy` is still the old CLI; the real commands land with the `ob-agy` port (M4).
pub fn is_agyp(argv0: &std::ffi::OsStr) -> bool {
    std::path::Path::new(argv0)
        .file_name()
        .is_some_and(|name| name == "agyp")
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn no_subcommand_means_serve() {
        let cli = Cli::parse_from(["onebridge"]);
        assert!(matches!(cli.command_or_serve(), Command::Serve));
    }

    #[test]
    fn flags_are_global() {
        let cli = Cli::parse_from(["onebridge", "doctor", "--host", "0.0.0.0", "--port", "9999"]);
        assert_eq!(cli.host.as_deref(), Some("0.0.0.0"));
        assert_eq!(cli.port, Some(9999));
        assert!(matches!(cli.command_or_serve(), Command::Doctor));
    }

    #[test]
    fn keys_create_takes_repeated_scopes() {
        let cli = Cli::parse_from([
            "onebridge",
            "keys",
            "create",
            "laptop",
            "--scope",
            "pool",
            "--scope",
            "mcp",
        ]);
        match cli.command_or_serve() {
            Command::Keys {
                cmd: KeysCommand::Create { name, scopes },
            } => {
                assert_eq!(name, "laptop");
                assert_eq!(scopes, ["pool", "mcp"]);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn import_takes_source_dry_run_and_path() {
        let cli = Cli::parse_from([
            "onebridge",
            "import",
            "--from",
            "freepi",
            "--dry-run",
            "--path",
            "/tmp/old",
        ]);
        match cli.command_or_serve() {
            Command::Import {
                from,
                dry_run,
                path,
                activate,
            } => {
                assert_eq!(from, "freepi");
                assert!(dry_run);
                assert!(!activate);
                assert_eq!(path.as_deref(), Some(std::path::Path::new("/tmp/old")));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let cli = Cli::parse_from(["onebridge", "import", "--from", "gsb", "--activate"]);
        match cli.command_or_serve() {
            Command::Import { activate, .. } => assert!(activate),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn agy_takes_its_arguments_verbatim() {
        let cli = Cli::parse_from(["onebridge", "agy", "use", "--all", "--force"]);
        match cli.command_or_serve() {
            Command::Agy { args } => assert_eq!(args, ["use", "--all", "--force"]),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn login_takes_provider_and_target_options() {
        let cli = Cli::parse_from([
            "onebridge",
            "login",
            "gemini",
            "--peer",
            "bbserver",
            "--label",
            "work",
            "--group",
            "main",
            "--proxy-url",
            "http://127.0.0.1:8080",
        ]);
        match cli.command_or_serve() {
            Command::Login {
                provider,
                peer,
                label,
                group,
                proxy_url,
            } => {
                assert_eq!(provider, "gemini");
                assert_eq!(peer.as_deref(), Some("bbserver"));
                assert_eq!(label.as_deref(), Some("work"));
                assert_eq!(group.as_deref(), Some("main"));
                assert_eq!(proxy_url.as_deref(), Some("http://127.0.0.1:8080"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn agyp_argv0_is_detected() {
        assert!(is_agyp(std::ffi::OsStr::new("/usr/local/bin/agyp")));
        assert!(!is_agyp(std::ffi::OsStr::new("onebridge")));
    }
}
