use cargo_bridgerton::Bridgerton;
use clap::Parser;
use std::{ffi::OsString, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "cargo-bridgerton",
    bin_name = "cargo bridgerton",
    version,
    about
)]
struct Cli {
    #[command(subcommand)]
    command: Bridgerton,
}

fn main() -> ExitCode {
    // Invoked as `cargo bridgerton ...` the first argument is the subcommand name itself.
    let mut args: Vec<OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg == "bridgerton") {
        args.remove(1);
    }
    match Cli::parse_from(args).command.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
