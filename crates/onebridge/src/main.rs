//! `onebridge`: CLI entry point. Assembly, config, jobs and lifecycle live in this crate.

#![cfg_attr(test, allow(clippy::unwrap_used))]

mod cli;
mod config;
mod doctor;
mod home;
mod import;
mod jobs;
mod notify;
mod schedule;
mod serve;

use std::process::ExitCode;

use clap::Parser;
use cli::{Cli, Command, KeyCommand};

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let argv0 = args.next().unwrap_or_default();
    if cli::is_agyp(&argv0) {
        eprintln!("agy commands arrive in M4");
        return ExitCode::from(2);
    }

    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("onebridge: {e:#}");
            ExitCode::FAILURE
        }
    }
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
        } => import::run_cli(&cli, &from, dry_run, path),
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
