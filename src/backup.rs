//! `disc backup`: keeps a disc as an ISO on the NAS, without touching the library.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Args;

use crate::disc::{DiscName, backup_name, check_backup, iso_name, remove_backup};
use crate::nas::{Nas, media};
use crate::ship::{self, Backup, Sent};
use crate::state;

#[derive(Args)]
pub struct Options {
    /// `MakeMKV` backups: folders of Blu-rays, made with "Decrypt video files" ticked, or .iso
    /// files of DVDs
    #[arg(required = true, value_name = "BACKUP")]
    folders: Vec<PathBuf>,

    /// The NAS, as ssh knows it
    #[arg(long, default_value = "nas")]
    host: String,
}

pub fn run(options: &Options) -> Result<()> {
    // Look at them all before starting on any.
    let mut backups = Vec::new();
    for folder in &options.folders {
        let folder = fs::canonicalize(folder)
            .with_context(|| format!("couldn't open {}", folder.display()))?;
        let name = backup_name(&folder)
            .with_context(|| format!("{} is no folder or .iso", folder.display()))?;
        let format = check_backup(&folder).with_context(|| format!("can't use {name}"))?;
        // Bonus discs of a box set have no year, so any name will do here.
        if let Some(parsed) = DiscName::parse(&name) {
            parsed.check_format(format)?;
        }
        backups.push(Backup {
            iso: iso_name(&name, format),
            folder,
            format,
        });
    }
    let nas = Nas::find(&options.host);
    let tools = state::tools()?;
    let work = state::folder()?.join("isos");
    fs::create_dir_all(&work)?;
    ship::stay_awake();

    let mut done = Vec::new();
    for backup in backups {
        let sent = ship::send_backup(&nas, &tools, &work, &backup)?;
        done.push((backup, sent));
    }
    let paths = done
        .iter()
        .filter(|(_, sent)| *sent == Sent::Checked)
        .flat_map(|(backup, _)| ship::backup_paths(&backup.iso))
        .collect();
    nas.fix_permissions(&tools, &[(format!("{}/backup", media()), paths)])?;
    for (backup, sent) in done {
        if sent == Sent::Checked {
            remove_backup(&backup.folder)?;
            fs::remove_file(work.join(format!("{}.sha256", backup.iso)))?;
            println!("Done: {}", backup.iso);
        } else {
            println!("Kept {}", backup.folder.display());
        }
    }
    Ok(())
}
