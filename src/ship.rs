//! The long part: ripping, building ISOs, and getting everything to the NAS.
//!
//! Every step leaves something behind that says it's done, so running the same command again
//! goes on from where it stopped. Nothing local is deleted until its copy on the NAS has been
//! checked and published.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

use anyhow::{Context, Result, bail};

use crate::ask;
use crate::disc::{Format, backup_path, remove_backup};
use crate::draft::Item;
use crate::extras::Kind;
use crate::iso;
use crate::library::Shelf;
use crate::makemkv::{self, Source, clock};
use crate::nas::{Nas, Staged, media};
use crate::suggest::{Disc, Library};
use crate::text::{join_name, quote};
use crate::tools::Tools;

/// Free space to leave alone, on top of what's needed.
const SPARE: u64 = 5_000_000_000;

/// Keeps the Mac awake until this program ends.
pub fn stay_awake() {
    // Not worth stopping for if it fails.
    _ = Command::new("caffeinate")
        .args(["-i", "-w", &process::id().to_string()])
        .stdin(Stdio::null())
        .spawn();
}

/// A backup folder on its way to becoming an ISO on the NAS.
pub struct Backup {
    pub folder: PathBuf,
    pub iso: String,
    pub format: Format,
}

/// What happened to a backup.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// This program built it and the NAS has checked it, so the folder isn't needed anymore.
    Checked,
    /// The NAS had one already. The folder here may differ from it.
    WasThere,
}

fn free_space(folder: &Path) -> Result<u64> {
    let disk = rustix::fs::statvfs(folder)?;
    Ok(disk.f_bavail * disk.f_frsize)
}

/// Builds one ISO in `work`, sends it, and has the NAS check it.
pub fn send_backup(nas: &Nas, tools: &Tools, work: &Path, backup: &Backup) -> Result<Sent> {
    let local = work.join(&backup.iso);
    let local_sums = join_name(&local, ".sha256");
    let ours = fs::read_to_string(&local_sums).ok();
    let ours = ours
        .as_deref()
        .and_then(|text| text.split_whitespace().next());
    if let Some(theirs) = nas.backup_checksum(&backup.iso)? {
        // The ISO is removed once the NAS has checked it, but its checksum stays.
        if ours == Some(theirs.as_str()) && !local.exists() {
            return Ok(Sent::Checked);
        }
        if ours != Some(theirs.as_str()) {
            println!(
                "{} is on the NAS already, so it's left as it is",
                backup.iso
            );
            return Ok(Sent::WasThere);
        }
    }
    println!("\nMaking {}", backup.iso);
    iso::build(&backup.folder, backup.format, &local, tools)?;
    println!("Working out its checksum");
    let sums = iso::write_checksum(&local)?;
    println!("Sending it to the NAS");
    nas.send_backup(&local, &sums)?;
    fs::remove_file(&local)?;
    Ok(Sent::Checked)
}

/// The empty folders that every movie and season has, ready for extras.
fn make_layout(shelf: &Shelf, root: &Path, items: &[Item]) -> Result<()> {
    let mut parents = Vec::new();
    match shelf.library {
        Library::Movies => parents.push(root.join(&shelf.folder)),
        Library::Shows => {
            for item in items {
                // folder/Season 01/episode.mkv
                let mut parts = item.path.split('/');
                if let (Some(_), Some(season), Some(_), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                {
                    parents.push(root.join(&shelf.folder).join(season));
                }
            }
        }
    }
    for parent in parents {
        for kind in Kind::ALL {
            fs::create_dir_all(parent.join(kind.folder()))?;
        }
    }
    Ok(())
}

/// Where the film's link leads. It's relative, so it works on the NAS, in Jellyfin's container
/// and over the network alike.
pub fn link_target(iso: &str) -> String {
    format!("../../backup/{iso}")
}

pub struct Job<'a> {
    pub nas: &'a Nas,
    pub tools: &'a Tools,
    pub shelf: &'a Shelf,
    pub discs: &'a [Disc],
    pub items: &'a [Item],
    /// Where the backup folders are.
    pub root: &'a Path,
    /// Whether these are the ISOs on the NAS, so there's nothing to make, send or delete.
    pub from_nas: bool,
    /// This title's own folder for unfinished work.
    pub state: &'a Path,
}

impl Job<'_> {
    fn local(&self, path: &str) -> PathBuf {
        self.state.join("new").join(path)
    }

    /// The MKVs of films that will play from an ISO instead.
    fn replaced(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|item| item.from_iso)
            .filter_map(|item| Some(format!("{}.mkv", item.path.strip_suffix(".iso")?)))
            .filter(|mkv| self.shelf.has(mkv))
            .collect()
    }

    fn check_space(&self, to_rip: &[&Item]) -> Result<()> {
        let mut needed = SPARE;
        for item in to_rip {
            if !self.local(&item.path).exists() {
                needed += self.discs[item.disc].titles[item.title].bytes;
            }
        }
        // ISOs are made one at a time, and removed once sent.
        let mut largest = 0;
        for disc in self.discs.iter().filter(|_| !self.from_nas) {
            largest = largest.max(iso::backup_size(&backup_path(self.root, &disc.folder))?);
        }
        needed += largest;
        let free = free_space(self.state)?;
        if free < needed {
            bail!(
                "this needs {} GB of free space, and there's {} GB",
                needed / 1_000_000_000,
                free / 1_000_000_000
            );
        }
        Ok(())
    }

    pub fn run(&self) -> Result<()> {
        let replaced = self.replaced();
        for mkv in &replaced {
            println!("\nThe library has this film as an MKV, which the ISO replaces:\n  {mkv}");
            let answer = ask::ask("Delete the MKV once the ISO is in place? [y/N]")?;
            if !answer.eq_ignore_ascii_case("y") {
                bail!("stopped. To keep the MKV, change film to film-mkv in the draft");
            }
        }
        stay_awake();
        let new: Vec<_> = self
            .items
            .iter()
            .filter(|item| !self.shelf.has(&item.path))
            .collect();
        let to_rip: Vec<_> = new.iter().copied().filter(|item| !item.from_iso).collect();
        self.check_space(&to_rip)?;

        for (i, item) in to_rip.iter().enumerate() {
            let disc = &self.discs[item.disc];
            let title = &disc.titles[item.title];
            let name = item.path.rsplit('/').next().unwrap_or_default();
            println!(
                "Ripping {} of {}: {name} ({})",
                i + 1,
                to_rip.len(),
                clock(title.seconds)
            );
            makemkv::rip(
                &Source::with_parts(&backup_path(self.root, &disc.folder))?,
                title,
                &self.local(&item.path),
            )?;
        }

        let isos = self.state.join("isos");
        fs::create_dir_all(&isos)?;
        let mut sent = Vec::new();
        for disc in self.discs.iter().filter(|_| !self.from_nas) {
            let backup = Backup {
                folder: backup_path(self.root, &disc.folder),
                iso: disc.iso(),
                format: disc.name.format.context("no disc format")?,
            };
            let outcome = send_backup(self.nas, self.tools, &isos, &backup)?;
            sent.push((backup, outcome));
        }

        let staged = if new.is_empty() {
            None
        } else {
            Some(self.stage(&new)?)
        };
        let backups = sent
            .iter()
            .filter(|(_, outcome)| *outcome == Sent::Checked)
            .flat_map(|(backup, _)| backup_paths(&backup.iso))
            .collect();
        let library = staged.iter().map(|staged| staged.path.clone()).collect();
        self.nas.fix_permissions(
            self.tools,
            &[
                (format!("{}/backup", media()), backups),
                (
                    format!("{}/{}", media(), self.shelf.library.folder()),
                    library,
                ),
            ],
        )?;
        if let Some(staged) = &staged {
            self.nas.publish(self.tools, staged)?;
        }
        self.remove_replaced(&replaced)?;
        self.clean_up(&sent)
    }

    /// Puts the links next to the rips, and sends it all to the staging area.
    fn stage(&self, new: &[&Item]) -> Result<Staged> {
        let root = self.state.join("new");
        let local = root.join(&self.shelf.folder);
        fs::create_dir_all(&local)?;
        if self.shelf.files.is_empty() {
            make_layout(self.shelf, &root, self.items)?;
        }
        for item in new.iter().filter(|item| item.from_iso) {
            let link = self.local(&item.path);
            if link.is_symlink() {
                fs::remove_file(&link)?;
            }
            symlink(link_target(&self.discs[item.disc].iso()), link)?;
        }
        println!("\nSending the library files to the NAS");
        self.nas
            .send_library(self.tools, self.shelf.library.folder(), &local)
    }

    /// Deletes MKVs whose ISO link is in place, and only those.
    fn remove_replaced(&self, replaced: &[String]) -> Result<()> {
        let library = format!("{}/{}", media(), self.shelf.library.folder());
        for mkv in replaced {
            let iso = mkv.replace(".mkv", ".iso");
            // -f follows the link, so this also proves that it leads to the ISO.
            self.nas
                .run(&format!(
                    "test -L {iso} && test -f {iso} && rm -- {mkv}",
                    iso = quote(&format!("{library}/{iso}")),
                    mkv = quote(&format!("{library}/{mkv}")),
                ))
                .with_context(|| format!("couldn't delete {mkv}"))?;
            println!("Deleted {mkv}");
        }
        Ok(())
    }

    fn clean_up(&self, sent: &[(Backup, Sent)]) -> Result<()> {
        for (backup, outcome) in sent {
            if *outcome == Sent::Checked {
                remove_backup(&backup.folder)?;
            } else {
                println!(
                    "Kept {}, because the NAS had its ISO before this",
                    backup.folder.display()
                );
            }
        }
        for folder in ["new", "isos"] {
            let folder = self.state.join(folder);
            if folder.exists() {
                fs::remove_dir_all(folder)?;
            }
        }
        Ok(())
    }
}

pub fn backup_paths(iso: &str) -> [String; 2] {
    let iso = format!("{}/backup/{iso}", media());
    [iso.clone(), format!("{iso}.sha256")]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn folders(root: &Path) -> Vec<String> {
        let mut found = Vec::new();
        for entry in fs::read_dir(root).unwrap() {
            let entry = entry.unwrap().path();
            found.push(entry.file_name().unwrap().to_string_lossy().into_owned());
        }
        found.sort();
        found
    }

    #[test]
    fn new_titles_get_the_usual_folders() {
        let kinds: Vec<_> = Kind::ALL.iter().map(|kind| kind.folder()).collect();
        let dir = tempfile::tempdir().unwrap();
        let mut shelf = Shelf {
            library: Library::Movies,
            folder: "Film".to_owned(),
            files: BTreeSet::default(),
        };
        make_layout(&shelf, dir.path(), &[]).unwrap();
        assert_eq!(folders(&dir.path().join("Film")), kinds);

        shelf.library = Library::Shows;
        shelf.folder = "Show".to_owned();
        let item = |path: &str| Item {
            disc: 0,
            title: 0,
            path: path.to_owned(),
            from_iso: false,
        };
        let items = [
            item("Show/Season 02/Show S02E01.mkv"),
            item("Show/Season 02/trailers/Teaser.mkv"),
        ];
        make_layout(&shelf, dir.path(), &items).unwrap();
        let show = dir.path().join("Show");
        assert_eq!(folders(&show), ["Season 02"]);
        assert_eq!(folders(&show.join("Season 02")), kinds);
    }

    #[test]
    fn links_lead_from_a_movie_folder_to_the_backups() {
        assert_eq!(
            link_target("Film (2024) [UHD].iso"),
            "../../backup/Film (2024) [UHD].iso"
        );
    }
}
