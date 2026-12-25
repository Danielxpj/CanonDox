//! `canondox`: descarga y control de cámaras Canon desde la terminal.
mod args;
mod client;
mod commands;
mod failure;
mod format;
mod help;
mod interrupt;
mod options;
mod output;
mod parse;
mod plan;
mod progress;
mod select;
#[cfg(test)]
mod testing;
mod values;

use clap::{FromArgMatches, error::ErrorKind};
use failure::{Failure, OK, Outcome, USAGE};
use interrupt::Interrupt;
use output::{Output, note};
use std::process::ExitCode;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    let result = match help::command()
        .try_get_matches()
        .and_then(|matches| args::Cli::from_arg_matches(&matches))
    {
        Ok(cli) => execute(cli),
        Err(error) => usage(&error),
    };
    ExitCode::from(match result {
        Ok(code) => code,
        Err(failure) => {
            if !failure.message.is_empty() {
                note(&format!("Error: {failure}"));
            }
            failure.code
        }
    })
}

fn execute(cli: args::Cli) -> Outcome {
    init_log(cli.global.verbose);
    let interrupt = Interrupt::install()?;
    let out = Output::stdout(cli.global.json);
    commands::run(cli, out, interrupt)
}

fn usage(error: &clap::Error) -> Outcome {
    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let rendered = error.render();
            let mut out = Output::stdout(false);
            let text = if out.terminal && std::env::var_os("NO_COLOR").is_none() {
                rendered.ansi().to_string()
            } else {
                rendered.to_string()
            };
            out.text(&help::translate(&text))?;
            Ok(OK)
        }
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            note(&help::translate(&error.render().to_string()));
            Ok(USAGE)
        }
        _ => Err(Failure::usage(help::explain(error))),
    }
}

fn init_log(verbose: u8) {
    let default = match verbose {
        0 => "error",
        1 => "canondox=info,canondox_core=info,warn",
        2 => "canondox=debug,canondox_core=debug,info",
        _ => "trace",
    };
    let filter = std::env::var("CANONDOX_LOG")
        .ok()
        .and_then(|value| EnvFilter::try_new(value).ok())
        .unwrap_or_else(|| EnvFilter::new(default));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(std::io::stderr)
        .log_internal_errors(false)
        .try_init();
}
