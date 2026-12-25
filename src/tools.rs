//! The scripts that `disc` hands work to. They're built into the program, so an installed
//! `disc` never runs with the wrong version of them.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Result;

pub struct Tools {
    /// Builds and checks UDF 2.50 images.
    pub mkbdiso: PathBuf,
    /// Sets the owner and permissions of new files on the NAS.
    pub nas_fix_perms: PathBuf,
    /// Keeps new library folders out of sight until they're complete.
    pub nas_stage: PathBuf,
}

impl Tools {
    pub fn unpack(folder: &Path) -> Result<Self> {
        fs::create_dir_all(folder)?;
        let write = |name: &str, text: &str| -> Result<PathBuf> {
            let path = folder.join(name);
            fs::write(&path, text)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(path)
        };
        Ok(Self {
            mkbdiso: write("mkbdiso", include_str!("../mkbdiso"))?,
            nas_fix_perms: write("nas-fix-perms", include_str!("../nas-fix-perms"))?,
            nas_stage: write("nas-stage", include_str!("../nas-stage"))?,
        })
    }
}
