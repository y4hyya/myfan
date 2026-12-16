use std::process::ExitCode;

use clap::Parser;
use myfan::cli::{self, Cli, Cmd};
use myfan::{selftest, tui};

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.cmd {
        Some(Cmd::Status) => cli::status(),
        Some(Cmd::Reset) => cli::reset(),
        Some(Cmd::Selftest { fan, rpm, seconds }) => selftest::run(*fan, *rpm, *seconds),
        None => tui::run(&cli),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("myfan: {e:#}");
            ExitCode::FAILURE
        }
    }
}
