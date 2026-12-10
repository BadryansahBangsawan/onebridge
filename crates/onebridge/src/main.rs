//! `onebridge`: CLI entry point. Assembly, config, jobs and lifecycle live in this crate.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod cli;
mod config;
mod doctor;
mod home;
mod import;
mod jobs;
mod login;
mod mcp_hooks;
mod notify;
mod r2;
mod schedule;
mod serve;
mod tunnel;

use std::process::ExitCode;

use clap::Parser;
use cli::{Cli, Command, KeyCommand};

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let argv0 = args.next().unwrap_or_default();
    if cli::is_agyp(&argv0) {
        let args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        return run_agy(args);
    }

    // Before clap and config: a release that fails on either still counts its start.
    if let Some(code) = serve::start_check() {
        return code;
    }
    let cli = Cli::parse();
    if let Some(Command::Agy { args }) = &cli.command {
        return run_agy(args.clone());
    }
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("onebridge: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// `onebridge agy …` and an `agyp` symlink both land here. agyp is macOS-only because it
/// drives the macOS Keychain and the Chrome guest profile (PRD §5.7).
fn run_agy(args: Vec<String>) -> ExitCode {
    if !cfg!(target_os = "macos") {
        eprintln!("onebridge agy: the agy profile manager is macOS-only");
        return ExitCode::from(2);
    }
    ExitCode::from(ob_agy::run_cli(args, ob_agy::CliEnv::from_process()) as u8)
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command_or_serve() {
        Command::Version => {
            println!("onebridge {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Serve => {
            init_tracing();
            runtime()?.block_on(serve::run(&cli))
        }
        Command::Doctor => {
            init_tracing();
            doctor::run_cli(&cli)
        }
        Command::Key {
            cmd: KeyCommand::Export { file },
        } => serve::export_key(&cli, &file),
        Command::Keys { cmd } => serve::keys(&cli, cmd),
        Command::Accounts { cmd } => serve::accounts(&cli, cmd),
        Command::Import {
            from,
            dry_run,
            path,
            activate,
        } => import::run_cli(&cli, &from, dry_run, path, activate),
        Command::Login { .. } => {
            init_tracing();
            login::run(&cli, login::args_from(cli.command_or_serve()))
        }
        // Dispatched in `main` before the runtime starts.
        Command::Agy { .. } => Ok(()),
    }
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(Into::into)
}

fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
