//! `disc`: turn `MakeMKV` disc backups into ISOs and a tidy Jellyfin library on the NAS.

mod add;
mod ask;
mod backup;
mod case;
mod choice;
mod disc;
mod draft;
mod dvd;
mod extras;
mod iso;
mod known;
mod library;
mod makemkv;
mod nas;
mod playlist;
mod rip;
mod send;
mod ship;
mod state;
mod suggest;
mod text;
mod tools;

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
    /// Copy the disc in the drive to this Mac, with its video decrypted by `MakeMKV`
    Rip(rip::Options),
    /// Name what's on a movie's or show's discs, and add it to the library
    Add(add::Add),
    /// Keep discs as ISOs on the NAS, without adding them to the library
    Backup(backup::Options),
    /// Move folders that are already sorted into the library
    Send(send::Options),
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Rip(options) => rip::run(&options),
        Command::Add(options) => add::run(&options),
        Command::Backup(options) => backup::run(&options),
        Command::Send(options) => send::run(&options),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("disc: {error:#}");
            ExitCode::FAILURE
        }
    }
}
