//! `disc`: turn `MakeMKV` disc backups into ISOs and a tidy Jellyfin library on the NAS.

mod add;
mod ask;
mod choice;
mod disc;
mod draft;
mod extras;
mod library;
mod makemkv;
mod suggest;
mod text;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Name what's on a movie's or show's discs, and add it to the library
    Add(add::Add),
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Add(options) => add::run(&options),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("disc: {error:#}");
            ExitCode::FAILURE
        }
    }
}
