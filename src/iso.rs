//! Turns a backup folder into an ISO, and proves that the ISO holds the same files.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::disc::Format;
use crate::makemkv;
use crate::text::join_name;
use crate::tools::Tools;

/// What macOS leaves in folders, which doesn't belong on a disc.
fn is_clutter(name: &OsStr) -> bool {
    name == ".DS_Store" || name.as_encoded_bytes().starts_with(b"._")
}

/// Every file under `root` with its size, by relative path.
fn files(root: &Path) -> Result<BTreeMap<PathBuf, u64>> {
    let mut found = BTreeMap::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in
            fs::read_dir(&folder).with_context(|| format!("couldn't open {}", folder.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                folders.push(path);
            } else {
                found.insert(path.strip_prefix(root)?.to_owned(), entry.metadata()?.len());
            }
        }
    }
    Ok(found)
}

pub fn folder_size(root: &Path) -> Result<u64> {
    Ok(files(root)?.values().sum())
}

/// When anything in the folder last changed.
pub fn newest_change(root: &Path) -> Result<SystemTime> {
    let mut newest = SystemTime::UNIX_EPOCH;
    for path in files(root)?.into_keys() {
        if !path.file_name().is_some_and(is_clutter) {
            newest = newest.max(root.join(path).symlink_metadata()?.modified()?);
        }
    }
    Ok(newest)
}

fn remove_clutter(root: &Path) -> Result<()> {
    for path in files(root)?.into_keys() {
        if path.file_name().is_some_and(is_clutter) {
            fs::remove_file(root.join(path))?;
        }
    }
    Ok(())
}

/// The volume label: capitals, digits and `_`, at most 30 of them.
fn label(name: &str) -> String {
    let capitals = name.to_uppercase();
    let words = capitals.split(|c: char| !c.is_ascii_alphanumeric());
    let label = words
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    label
        .get(..30)
        .unwrap_or(&label)
        .trim_end_matches('_')
        .to_owned()
}

fn run(command: &mut Command) -> Result<String> {
    let output = command
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("couldn't run {}", command.get_program().display()))?;
    if !output.status.success() {
        bail!(
            "{} failed: {}",
            command.get_program().display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The `/dev/diskN` that `image` is attached to, if any.
fn attached_device(image: &Path) -> Result<Option<String>> {
    let image = fs::canonicalize(image)?;
    let info = run(Command::new("hdiutil").arg("info"))?;
    let mut ours = false;
    for line in info.lines() {
        if let Some((_, path)) = line
            .split_once(':')
            .filter(|(key, _)| key.trim() == "image-path")
        {
            ours = Path::new(path.trim()) == image;
        } else if ours && line.starts_with("/dev/disk") {
            return Ok(line.split_whitespace().next().map(ToOwned::to_owned));
        }
    }
    Ok(None)
}

/// Detaches `image`, and only succeeds once it's certain.
///
/// macOS has crashed when files were deleted from under a UDF volume that was still mounted, so
/// nothing may be removed before this returns.
fn detach(image: &Path) -> Result<()> {
    for attempt in 0..6 {
        let Some(device) = attached_device(image)? else {
            return Ok(());
        };
        let mut command = Command::new("hdiutil");
        command.args(["detach", &device]);
        if attempt >= 3 {
            command.arg("-force");
        }
        _ = command.output();
        sleep(Duration::from_secs(if attempt == 0 { 0 } else { 2 }));
    }
    match attached_device(image)? {
        None => Ok(()),
        Some(device) => bail!(
            "couldn't detach {} from {device}. Run `hdiutil detach -force {device}`, then try again",
            image.display()
        ),
    }
}

/// Lists the files in an image through macOS's own UDF driver.
fn files_in_image(image: &Path) -> Result<BTreeMap<PathBuf, u64>> {
    let mount = tempfile::tempdir()?;
    let attached = run(Command::new("hdiutil")
        .args(["attach", "-readonly", "-nomount"])
        .args(["-imagekey", "diskimage-class=CRawDiskImage"])
        .arg(image))?;
    let device = attached.split_whitespace().next().unwrap_or_default();
    let found = run(Command::new("mount")
        .args(["-t", "udf", "-o", "rdonly,nobrowse", device])
        .arg(mount.path()))
    .and_then(|_| files(mount.path()));
    if let Err(error) = detach(image) {
        // Deleting the mount point now could take the Mac down.
        _ = mount.keep();
        return Err(error);
    }
    found
}

fn verify(folder: &Path, image: &Path, format: Format, tools: &Tools) -> Result<()> {
    let mut expected = files(folder)?;
    expected.retain(|path, _| !path.file_name().is_some_and(is_clutter));
    let found = files_in_image(image)?;
    if found != expected {
        let differs = |a: &BTreeMap<PathBuf, u64>, b: &BTreeMap<PathBuf, u64>| {
            a.iter()
                .find(|(path, size)| b.get(*path) != Some(size))
                .map(|(path, _)| path.display().to_string())
        };
        bail!(
            "the ISO doesn't match the backup, starting with {}",
            differs(&expected, &found)
                .or_else(|| differs(&found, &expected))
                .unwrap_or_default()
        );
    }
    if format != Format::Dvd {
        run(Command::new("python3")
            .arg(&tools.mkbdiso)
            .args(["check", "--no-list"])
            .arg(image))?;
    }
    makemkv::scan_iso(image).context("MakeMKV can't read the ISO")?;
    Ok(())
}

/// Builds and checks `iso` from a backup folder. If it's there already, it was finished before.
pub fn build(folder: &Path, format: Format, iso: &Path, tools: &Tools) -> Result<()> {
    if iso.exists() {
        return Ok(());
    }
    let name = iso.file_stem().unwrap_or_default().to_string_lossy();
    let label = label(&name);
    // It only gets its real name once it has been checked.
    let partial = join_name(iso, ".partial.iso");
    if partial.exists() {
        detach(&partial)?;
        fs::remove_file(&partial)?;
    }
    remove_clutter(folder)?;
    let mut command = if format == Format::Dvd {
        let mut command = Command::new("hdiutil");
        command
            .args(["makehybrid", "-quiet", "-iso", "-udf"])
            .args(["-udf-version", "1.02", "-default-volume-name", &label, "-o"])
            .arg(&partial)
            .arg(folder);
        command
    } else {
        let mut command = Command::new("python3");
        command
            .arg(&tools.mkbdiso)
            .args(["build", "--label", &label])
            .arg(folder)
            .arg(&partial);
        command
    };
    // It shows its own progress.
    if !command.status()?.success() {
        bail!("couldn't build {}", iso.display());
    }
    println!("Checking the ISO against the backup");
    verify(folder, &partial, format, tools)?;
    fs::rename(&partial, iso)?;
    Ok(())
}

/// Writes `NAME.iso.sha256` next to the ISO, in the form `sha256sum -c` reads.
pub fn write_checksum(iso: &Path) -> Result<PathBuf> {
    let sums = join_name(iso, ".sha256");
    if sums.exists() {
        return Ok(sums);
    }
    let name = iso.file_name().context("no file name")?.to_string_lossy();
    let mut file = File::open(iso)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 22];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    let digits = hash
        .finalize()
        .iter()
        .fold(String::new(), |digits, byte| format!("{digits}{byte:02x}"));
    let partial = join_name(&sums, ".partial");
    writeln!(File::create(&partial)?, "{digits}  {name}")?;
    fs::rename(partial, &sums)?;
    Ok(sums)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(label("Film (2024) [UHD]"), "FILM_2024_UHD");
        assert_eq!(
            label("Furiosa A Mad Max Saga (2024) Black and Chrome Edition [UHD]"),
            "FURIOSA_A_MAD_MAX_SAGA_2024_BL"
        );
        assert_eq!(label("Amélie (2001) [BD]"), "AM_LIE_2001_BD");
        assert_eq!(
            label("Once Upon a Time... in 0000 (x)"),
            "ONCE_UPON_A_TIME_IN_0000_X"
        );
    }

    #[test]
    fn checksums_are_in_the_form_sha256sum_reads() {
        let dir = tempfile::tempdir().unwrap();
        let iso = dir.path().join("A Film (2024) [BD].iso");
        fs::write(&iso, "abc").unwrap();
        let sums = write_checksum(&iso).unwrap();
        assert_eq!(sums, dir.path().join("A Film (2024) [BD].iso.sha256"));
        assert_eq!(
            fs::read_to_string(sums).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  A Film (2024) [BD].iso\n"
        );
    }

    #[test]
    fn clutter_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("BDMV")).unwrap();
        for name in [".DS_Store", "BDMV/._index.bdmv", "BDMV/index.bdmv"] {
            fs::write(dir.path().join(name), "x").unwrap();
        }
        remove_clutter(dir.path()).unwrap();
        let left: Vec<_> = files(dir.path()).unwrap().into_keys().collect();
        assert_eq!(left, [Path::new("BDMV/index.bdmv")]);
    }
}
