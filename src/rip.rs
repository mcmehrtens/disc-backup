//! `disc rip`: has `MakeMKV` copy the disc in the drive, with its video decrypted.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::disc::{DiscName, Format, check_contents, disc_format};
use crate::makemkv::{self, Drive};
use crate::ship::{free_space, stay_awake};
use crate::state;
use crate::text::without_apostrophes;

/// Unfinished copies are in here, where `disc add` doesn't look.
const UNFINISHED: &str = ".disc-rip";

#[derive(Args)]
pub struct Options {
    /// What to call it, as in "Some Film (2024)", "Some Film (2024) Special Features" or "Some Show
    /// (2009) S01 Disc 01". The kind of disc is added by itself
    name: String,

    /// Where to put it [default: ~/Movies/backup]
    #[arg(long, value_name = "FOLDER")]
    to: Option<PathBuf>,
}

/// The name without the kind of disc, which the disc itself decides.
fn plain_name(typed: &str) -> Result<String> {
    let name = without_apostrophes(typed);
    let mut name = name.trim();
    for format in [Format::Uhd, Format::Bd, Format::Dvd] {
        if let Some(rest) = name.strip_suffix(&format!("[{}]", format.tag())) {
            name = rest.trim_end();
        }
    }
    if name.is_empty() || name.starts_with('.') || name.contains(['/', ':']) {
        bail!("\"{typed}\" can't be the name of a file");
    }
    Ok(name.to_owned())
}

/// Where a disc is mounted, going by what `mount` prints.
fn mounted_at<'a>(mounts: &'a str, device: &str) -> Option<&'a Path> {
    // MakeMKV names the raw device, which goes by another name than the mounted one.
    let device = device.replacen("/dev/rdisk", "/dev/disk", 1);
    mounts.lines().find_map(|line| {
        let (mounted, rest) = line.split_once(" on ")?;
        let (folder, _) = rest.rsplit_once(" (")?;
        (mounted == device).then_some(Path::new(folder))
    })
}

/// Fails if macOS shows another disc than the one that `MakeMKV` sees. It can miss that a disc was
/// swapped, and then `MakeMKV` can't read past where the old one ended.
fn check_mounted(drive: &Drive, mounted: &Path, format: Option<Format>) -> Result<()> {
    let plain = |name: &str| -> String {
        name.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let shown = mounted.file_name().unwrap_or_default().to_string_lossy();
    // macOS adds a number if something else with the same name is mounted.
    let unnumbered = match shown.rsplit_once(' ') {
        Some((name, number)) if number.parse::<u32>().is_ok() => name,
        _ => &shown,
    };
    let name = plain(&drive.disc);
    let same_name = name.is_empty() || name == plain(&shown) || name == plain(unnumbered);
    let same_kind = format.is_none_or(|format| (format == Format::Dvd) == drive.has_dvd);
    if same_name && same_kind {
        return Ok(());
    }
    let kind = |is_dvd| if is_dvd { "DVD" } else { "Blu-ray" };
    let shown_kind = format.map_or("disc", |format| kind(format == Format::Dvd));
    bail!(
        "MakeMKV sees the {} {}, but macOS still shows the {shown_kind} {shown}. Eject it and put \
         the disc in again. If that doesn't help, turn the drive off and on",
        kind(drive.has_dvd),
        drive.disc
    );
}

/// Fails if there's a copy with this name, in either form.
fn check_free(root: &Path, name: &str, format: Format) -> Result<()> {
    let folder = format!("{name} [{}]", format.tag());
    for taken in [root.join(&folder), root.join(format!("{folder}.iso"))] {
        if taken.symlink_metadata().is_ok() {
            bail!(
                "{} is there already. If this is another disc of the set, say which, as in \
                 \"{name} Special Features\" or \"{name} Disc 02\"",
                taken.display()
            );
        }
    }
    Ok(())
}

/// The only drive with a disc in it.
fn choose_drive() -> Result<Drive> {
    let mut drives = makemkv::drives()?;
    match (drives.pop(), drives.is_empty()) {
        (Some(only), true) => Ok(only),
        (None, _) => bail!("MakeMKV sees no disc in a drive"),
        (Some(_), false) => bail!("there's a disc in more than one drive; leave only one in"),
    }
}

/// What `MakeMKV` made: a folder of a Blu-ray, and an image of a DVD, which it may have put in a
/// folder.
fn copy_in(made: &Path) -> Result<PathBuf> {
    if made.is_dir() {
        let files: Vec<_> = fs::read_dir(made)?.collect::<Result<_, _>>()?;
        if let [only] = &files[..]
            && only.path().extension().is_some_and(|e| e == "iso")
        {
            return Ok(only.path());
        }
    }
    Ok(made.to_owned())
}

/// Makes files that changed just now look a minute old. `disc add` takes newer ones for a copy
/// that `MakeMKV` is still busy with, and this one is finished.
fn mark_finished(path: &Path) -> Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            mark_finished(&entry?.path())?;
        }
        return Ok(());
    }
    let minute_ago = SystemTime::now() - Duration::from_mins(1);
    if path.metadata()?.modified()? > minute_ago {
        File::options()
            .write(true)
            .open(path)?
            .set_modified(minute_ago)?;
    }
    Ok(())
}

pub fn run(options: &Options) -> Result<()> {
    let name = plain_name(&options.name)?;
    let root = match &options.to {
        Some(folder) => folder.clone(),
        None => state::movies()?.join("backup"),
    };
    fs::create_dir_all(&root)?;
    let root = fs::canonicalize(root)?;

    if DiscName::parse(&name).is_none() {
        println!("Without a year in its name, `disc add` won't find it, but `disc backup` will do");
    }
    println!("Looking for a disc");
    let drive = choose_drive()?;
    // These only save a wasted hour, so it's fine if the disc isn't mounted.
    let mounts = Command::new("mount").output()?;
    let mounts = String::from_utf8_lossy(&mounts.stdout);
    if let Some(disc) = mounted_at(&mounts, &drive.device) {
        let format = disc_format(disc);
        check_mounted(&drive, disc, format)?;
        if let Some(format) = format {
            check_free(&root, &name, format)?;
        }
        let size = rustix::fs::statvfs(disc)?;
        let (needed, free) = (size.f_blocks * size.f_frsize, free_space(&root)?);
        if needed > free {
            bail!(
                "it needs {} GB, but only {} GB is free",
                needed.div_ceil(1_000_000_000),
                free / 1_000_000_000
            );
        }
    }

    let unfinished = root.join(UNFINISHED).join(&name);
    if unfinished.symlink_metadata().is_ok() {
        // An earlier try that failed or was interrupted. MakeMKV can't go on from it.
        fs::remove_dir_all(&unfinished)?;
    }
    fs::create_dir_all(&unfinished)?;
    let made = if drive.has_dvd {
        unfinished.join(format!("{name}.iso"))
    } else {
        unfinished.clone()
    };
    stay_awake();
    println!("Copying {} as {name}", drive.disc);
    let finish = || -> Result<PathBuf> {
        makemkv::back_up(&drive, &made)?;
        let copy = copy_in(&made)?;
        let format = check_contents(&copy)?;
        check_free(&root, &name, format)?;
        mark_finished(&copy)?;
        let end = if copy.is_dir() { "" } else { ".iso" };
        let done = root.join(format!("{name} [{}]{end}", format.tag()));
        fs::rename(&copy, &done)?;
        Ok(done)
    };
    let done = finish().with_context(|| {
        format!(
            "the copy isn't usable. What there is of it is in {}, until you try again",
            unfinished.display()
        )
    })?;
    // For a DVD, there's an empty folder left. Another copy may be in the one around it.
    _ = fs::remove_dir(&unfinished);
    _ = fs::remove_dir(root.join(UNFINISHED));
    println!("Done: {}", done.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disc_decides_what_kind_it_is() {
        let name = |typed: &str| plain_name(typed).unwrap();
        assert_eq!(name("Some Film (2024)"), "Some Film (2024)");
        assert_eq!(name("Some Film (2024) [UHD]"), "Some Film (2024)");
        for typed in [
            "Once Upon a Time... in Hollywood (2019)",
            "WALL-E (2008) Special Features Disc 1",
            "The Legend of Korra (2012) Book Four - Balance Disc 02",
            "Mad Max 5-Film Collection Special Features",
        ] {
            assert_eq!(name(typed), typed);
            assert_eq!(name(&format!("{typed} [BD]")), typed);
        }
        assert_eq!(name("Howl's Castle (2004) [DVD]"), "Howls Castle (2004)");
        for bad in [
            "",
            "[BD]",
            "Film 1/2 (2024)",
            "Film: Again (2024)",
            "../Film (2024)",
        ] {
            assert!(plain_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn finds_where_a_disc_is_mounted() {
        let mounts = "/dev/disk3s5 on /System/Volumes/Data (apfs, local)\n\
                      /dev/disk26 on /Volumes/ON (AND) ON (udf, local, nodev, read-only)\n\
                      /dev/disk2 on /Volumes/OTHER (udf, local)\n";
        assert_eq!(
            mounted_at(mounts, "/dev/rdisk26"),
            Some(Path::new("/Volumes/ON (AND) ON"))
        );
        assert_eq!(mounted_at(mounts, "/dev/rdisk3"), None);
        assert_eq!(mounted_at(mounts, ""), None);
    }

    #[test]
    fn notices_that_macos_shows_another_disc() {
        let check = |disc: &str, has_dvd, folder: &str, format| {
            let drive = Drive {
                has_dvd,
                disc: disc.to_owned(),
                ..Drive::default()
            };
            check_mounted(&drive, Path::new(folder), format).map_err(|error| error.to_string())
        };
        for (disc, has_dvd, folder, format) in [
            ("Sneakers", false, "/Volumes/Sneakers", Some(Format::Bd)),
            ("NAUSICAA", true, "/Volumes/NAUSICAA", Some(Format::Dvd)),
            ("DUNE", false, "/Volumes/DUNE 1", Some(Format::Uhd)),
            (
                "BLADE RUNNER 2049",
                false,
                "/Volumes/BLADE RUNNER 2049",
                None,
            ),
            ("EP 01 /08", true, "/Volumes/Ep 01 _08", None),
            ("", true, "/Volumes/UNTITLED", None),
        ] {
            assert_eq!(check(disc, has_dvd, folder, format), Ok(()), "{disc}");
        }

        // As when the Blu-ray of Kiki's Delivery Service came after the DVD of Nausicaä.
        let kiki = "KIKIS_DELIVERY_SERVICE_BD";
        for format in [Some(Format::Dvd), None] {
            let error = check(kiki, false, "/Volumes/NAUSICAA", format).unwrap_err();
            assert!(
                error.contains(kiki) && error.contains("NAUSICAA"),
                "{error}"
            );
        }
        // The DVD and Blu-ray of a film can have the same name.
        assert!(check("FILM", false, "/Volumes/FILM", Some(Format::Dvd)).is_err());
        assert!(check("FILM", true, "/Volumes/FILM", Some(Format::Bd)).is_err());
    }
}
