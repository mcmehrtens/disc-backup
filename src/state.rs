//! Where `disc` keeps its own files: `~/Movies/disc`.

use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::tools::Tools;

pub fn movies() -> Result<PathBuf> {
    let home = std::env::home_dir().context("couldn't find your home folder")?;
    Ok(home.join("Movies"))
}

pub fn folder() -> Result<PathBuf> {
    Ok(movies()?.join("disc"))
}

pub fn tools() -> Result<Tools> {
    Tools::unpack(&folder()?.join(".tools"))
}
