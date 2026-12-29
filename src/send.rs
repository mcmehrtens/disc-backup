//! `disc send`: moves folders that are already sorted into the library.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::iso;
use crate::nas::{Nas, media};
use crate::ship;
use crate::state;
use crate::text::is_apostrophe;

#[derive(Args)]
pub struct Options {
    /// Folders named like in the library: "Some Film (2024) [tmdbid-123]"
    #[arg(required = true, value_name = "FOLDER")]
    folders: Vec<PathBuf>,

    /// They're shows, not movies
    #[arg(long)]
    shows: bool,

    /// The NAS, as ssh knows it
    #[arg(long, default_value = "nas")]
    host: String,
}

pub fn run(options: &Options) -> Result<()> {
    let kind = if options.shows { "shows" } else { "movies" };
    let mut folders = Vec::new();
    for folder in &options.folders {
        let folder = fs::canonicalize(folder)
            .with_context(|| format!("couldn't open {}", folder.display()))?;
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        if !name.contains(") [tmdbid-") || !name.ends_with(']') {
            bail!("\"{name}\" isn't named like \"Some Film (2024) [tmdbid-123]\"");
        }
        let inside = iso::files(&folder)?.into_keys();
        for path in inside.map(|path| Path::new(&*name).join(path)) {
            if path.to_string_lossy().contains(is_apostrophe) {
                bail!("rename {}, because it has an apostrophe", path.display());
            }
        }
        let newest = iso::newest_change(&folder)?;
        let age = SystemTime::now().duration_since(newest);
        if age.is_ok_and(|age| age < Duration::from_mins(1)) {
            bail!(
                "something in \"{name}\" changed less than a minute ago; is it still being written?"
            );
        }
        folders.push(folder);
    }
    let nas = Nas::find(&options.host);
    let tools = state::tools()?;
    ship::stay_awake();

    let mut staged = Vec::new();
    for folder in &folders {
        println!("\nSending {}", folder.display());
        staged.push(nas.send_library(&tools, kind, folder)?);
    }
    let paths = staged.iter().map(|staged| staged.path.clone()).collect();
    nas.fix_permissions(&tools, &[(format!("{}/{kind}", media()), paths)])?;
    for (folder, staged) in folders.iter().zip(&staged) {
        nas.publish(&tools, staged)?;
        fs::remove_dir_all(folder)?;
    }
    Ok(())
}
