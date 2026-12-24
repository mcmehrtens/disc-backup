//! `disc`: turn `MakeMKV` disc backups into ISOs and a tidy Jellyfin library on the NAS.

use clap::Parser;

#[derive(Parser)]
#[command(version, about, arg_required_else_help = true)]
struct Cli {}

fn main() {
    Cli::parse();
}
