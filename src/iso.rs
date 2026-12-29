//! Turns a backup folder into an ISO, and proves that the ISO holds the same files.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use crate::disc::Format;
use crate::makemkv::{self, Source};
use crate::text::join_name;
use crate::tools::Tools;

/// What macOS leaves in folders, which doesn't belong on a disc.
fn is_clutter(name: &OsStr) -> bool {
    name == ".DS_Store" || name.as_encoded_bytes().starts_with(b"._")
}

/// Every file under `root` with its size, by relative path.
pub fn files(root: &Path) -> Result<BTreeMap<PathBuf, u64>> {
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

/// The size of a backup, whether it's a folder or an image.
pub fn backup_size(path: &Path) -> Result<u64> {
    if path.is_file() {
        return Ok(path.metadata()?.len());
    }
    Ok(files(path)?.values().sum())
}

const SECTOR: u64 = 2048;

/// A number from an ISO 9660 header or folder.
fn number(data: &[u8], at: usize) -> Option<u64> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u64::from(u32::from_le_bytes(*bytes)))
}

/// Every file in an image by its path, with the position in the image where its data ends.
///
/// `root` is the record of the outermost folder. It's nothing if any folder can't be read.
fn file_ends(image: &mut File, root: &[u8]) -> Option<Vec<(String, u64)>> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut folders = vec![(String::new(), number(root, 2)?, number(root, 10)?)];
    while let Some((folder, sector, size)) = folders.pop() {
        // Damaged folders could lead round in circles.
        if !seen.insert(sector) {
            return None;
        }
        image.seek(SeekFrom::Start(sector * SECTOR)).ok()?;
        let mut data = Vec::new();
        image.take(size).read_to_end(&mut data).ok()?;
        if data.len() as u64 != size {
            return None;
        }
        // No record crosses into the next sector. Zeros fill up the rest.
        for mut records in data.chunks(2048) {
            while let Some(&length @ 1..) = records.first() {
                let (record, rest) = records.split_at_checked(length.into())?;
                records = rest;
                let name = record.get(33..)?.get(..usize::from(*record.get(32)?))?;
                // These are the folder itself and the one it's in.
                if matches!(name, [0 | 1]) {
                    continue;
                }
                let name = String::from_utf8_lossy(name);
                let path = format!("{folder}{}", name.split(';').next()?);
                let (sector, size) = (number(record, 2)?, number(record, 10)?);
                if record.get(25)? & 2 != 0 {
                    folders.push((path + "/", sector, size));
                } else if size > 0 {
                    found.push((path, sector * SECTOR + size));
                }
            }
        }
    }
    Some(found)
}

/// Fails if `image` is shorter than its own header says, and any of the video is missing.
///
/// Some discs were made like that. "Pirates of Silicon Valley" is a DVD-R that ends right after the
/// video, though it lists three pictures of the cover after that. No copy can have those, and
/// that's no reason to refuse a film. This returns the files that aren't all there.
pub fn check_length(image: &Path) -> Result<Vec<String>> {
    let mut file = File::open(image)?;
    file.seek(SeekFrom::Start(16 * SECTOR))?;
    let mut header = [0; 190];
    // Images without an ISO 9660 header, like those of Blu-rays, don't say.
    if file.read_exact(&mut header).is_err() || !header.starts_with(b"\x01CD001") {
        return Ok(Vec::new());
    }
    let length = file.metadata()?.len();
    if number(&header, 80).is_none_or(|sectors| length >= sectors * SECTOR) {
        return Ok(Vec::new());
    }
    let is_video = |path: &str| path.starts_with("VIDEO_TS/");
    let ends = file_ends(&mut file, &header[156..]).unwrap_or_default();
    let has_video = ends.iter().any(|(path, _)| is_video(path));
    let mut missing: Vec<_> = ends
        .into_iter()
        .filter(|(_, end)| *end > length)
        .map(|(path, _)| path)
        .collect();
    if !has_video || missing.iter().any(|path| is_video(path)) {
        bail!("the ISO is cut short, so the backup isn't finished");
    }
    missing.sort();
    Ok(missing)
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

/// The `/dev/diskN` that an earlier, interrupted run left `image` attached to, if any.
fn left_attached(image: &Path) -> Result<Option<String>> {
    let image = fs::canonicalize(image)?;
    // While any other image comes or goes, the list can be cut short without an error. So one
    // look proves nothing if the image isn't on it.
    for look in 0..5 {
        if look > 0 {
            sleep(Duration::from_millis(300));
        }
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
    }
    Ok(None)
}

/// Detaches a device, and only succeeds once it's certain.
///
/// macOS has crashed when files were deleted from under a UDF volume that was still mounted, so
/// nothing may be removed before this returns.
fn detach(device: &str) -> Result<()> {
    let mut last = Ok(String::new());
    for attempt in 0..6 {
        if attempt > 0 {
            sleep(Duration::from_secs(2));
        }
        let mut command = Command::new("hdiutil");
        command.args(["detach", device]);
        if attempt >= 3 {
            command.arg("-force");
        }
        last = run(&mut command);
        if last.is_ok() {
            return Ok(());
        }
    }
    last.map(|_| ()).with_context(|| {
        format!("couldn't detach {device}. Run `hdiutil detach -force {device}`, then try again")
    })
}

/// An image whose files can be read, through macOS's own UDF driver.
pub struct Mounted {
    device: String,
    folder: Option<TempDir>,
}

impl Mounted {
    pub fn new(image: &Path) -> Result<Self> {
        let folder = tempfile::tempdir()?;
        let attached = run(Command::new("hdiutil")
            .args(["attach", "-readonly", "-nomount"])
            .args(["-imagekey", "diskimage-class=CRawDiskImage"])
            .arg(image))?;
        let device = attached
            .split_whitespace()
            .next()
            .with_context(|| format!("macOS didn't attach {}", image.display()))?;
        // Dropping this detaches it, if it can't be mounted.
        let mounted = Self {
            device: device.to_owned(),
            folder: Some(folder),
        };
        run(Command::new("mount")
            .args(["-t", "udf", "-o", "rdonly,nobrowse", device])
            .arg(mounted.folder()))?;
        Ok(mounted)
    }

    /// Fails if an earlier, interrupted run or another program has the image open.
    pub fn check_unused(image: &Path) -> Result<()> {
        if let Some(device) = left_attached(image)? {
            bail!(
                "{} is open already. Run `hdiutil detach {device}`, then try again",
                image.display()
            );
        }
        Ok(())
    }

    pub fn folder(&self) -> &Path {
        self.folder.as_ref().map_or(Path::new(""), TempDir::path)
    }

    fn close(&mut self) -> Result<()> {
        let Some(folder) = self.folder.take() else {
            return Ok(());
        };
        detach(&self.device).inspect_err(|_| {
            // Deleting the mount point now could take the Mac down.
            _ = folder.keep();
        })
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            eprintln!("disc: {error:#}");
        }
    }
}

/// Does something with the files in an image.
pub fn with_files<T>(image: &Path, look: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let mut mounted = Mounted::new(image)?;
    let found = look(mounted.folder());
    mounted.close()?;
    found
}

fn verify(folder: &Path, image: &Path, format: Format, tools: &Tools) -> Result<()> {
    let mut expected = files(folder)?;
    expected.retain(|path, _| !path.file_name().is_some_and(is_clutter));
    let found = with_files(image, files)?;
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
    makemkv::scan(&Source::new(image)).context("MakeMKV can't read the ISO")?;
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
        if let Some(device) = left_attached(&partial)? {
            detach(&device)?;
        }
        fs::remove_file(&partial)?;
    }
    if folder.is_file() {
        // It's an image of the disc already. On the same drive, this takes no time or space.
        fs::copy(folder, &partial)?;
        makemkv::scan(&Source::new(&partial)).context("MakeMKV can't read the ISO")?;
        fs::rename(&partial, iso)?;
        return Ok(());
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

    /// The start of an image with these files, one after another from sector 30 on. Each is
    /// `folder/name` and its size in sectors, and the folders are in sectors 21 and up.
    fn image_start(files: &[(&str, u32)]) -> Vec<u8> {
        fn record(name: &[u8], sector: u32, size: u32, flags: u8) -> Vec<u8> {
            let mut record = vec![0; 33];
            record[2..6].copy_from_slice(&sector.to_le_bytes());
            record[10..14].copy_from_slice(&size.to_le_bytes());
            record[25] = flags;
            record[32] = u8::try_from(name.len()).unwrap();
            record.extend(name);
            record.resize(record.len().next_multiple_of(2), 0);
            record[0] = u8::try_from(record.len()).unwrap();
            record
        }
        let itself = |sector| [record(&[0], sector, 2048, 2), record(&[1], 20, 2048, 2)].concat();
        let mut root = itself(20);
        let mut folders: Vec<(&str, Vec<u8>)> = Vec::new();
        let mut next = 30;
        for (path, sectors) in files {
            let (folder, name) = path.split_once('/').unwrap();
            if folders.last().is_none_or(|(last, _)| *last != folder) {
                let sector = 21 + u32::try_from(folders.len()).unwrap();
                root.extend(record(folder.as_bytes(), sector, 2048, 2));
                folders.push((folder, itself(sector)));
            }
            let name = format!("{name};1");
            let list = &mut folders.last_mut().unwrap().1;
            list.extend(record(name.as_bytes(), next, sectors * 2048, 0));
            next += sectors;
        }
        let mut image = vec![0; 30 * 2048];
        let mut put = |at: usize, data: &[u8]| image[at..at + data.len()].copy_from_slice(data);
        put(16 * 2048, b"\x01CD001");
        // One more sector follows the last file, as on real discs.
        put(16 * 2048 + 80, &(next + 1).to_le_bytes());
        put(16 * 2048 + 156, &record(&[0], 20, 2048, 2));
        put(20 * 2048, &root);
        for (i, (_, list)) in folders.iter().enumerate() {
            put((21 + i) * 2048, list);
        }
        image
    }

    /// Checks an image that ends after so many bytes.
    fn check_cut(start: &[u8], length: u64) -> Result<Vec<String>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Film (1999) [DVD].iso");
        fs::write(&path, start).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_len(length).unwrap();
        check_length(&path)
    }

    /// Laid out like "Pirates of Silicon Valley", which ends right after the video.
    const COVERS_LAST: [(&str, u32); 5] = [
        ("VIDEO_TS/VIDEO_TS.IFO", 8),
        ("VIDEO_TS/VTS_01_1.VOB", 100),
        ("VIDEO_TS/VTS_01_0.BUP", 7),
        ("JACKET_P/J00___5L.MP2", 38),
        ("JACKET_P/J00___5M.MP2", 5),
    ];
    const VIDEO_END: u64 = (30 + 8 + 100 + 7) * 2048;

    #[test]
    fn an_image_may_end_after_the_video() {
        let start = image_start(&COVERS_LAST);
        let check = |length| check_cut(&start, length).unwrap();
        let (large, medium) = ("JACKET_P/J00___5L.MP2", "JACKET_P/J00___5M.MP2");
        assert_eq!(check(VIDEO_END), [large, medium]);
        assert_eq!(check(VIDEO_END + 38 * 2048 - 1), [large, medium]);
        assert_eq!(check(VIDEO_END + 38 * 2048), [medium]);
        // Only the empty sector at the end is missing, and then nothing is.
        assert_eq!(check(VIDEO_END + 43 * 2048), [""; 0]);
        assert_eq!(check(VIDEO_END + 44 * 2048), [""; 0]);
    }

    #[test]
    fn an_image_may_not_end_before_the_video_does() {
        let refused = |start: &[u8], length| {
            let error = check_cut(start, length).unwrap_err().to_string();
            assert!(error.contains("cut short"), "{error}");
        };
        let start = image_start(&COVERS_LAST);
        for length in [VIDEO_END - 1, VIDEO_END - 7 * 2048, 31 * 2048] {
            refused(&start, length);
        }
        // Cut off before or in the middle of the folders.
        refused(&start, 17 * 2048);
        refused(&start, 21 * 2048 + 100);
        // The video comes last.
        let mut files = COVERS_LAST;
        files.rotate_left(3);
        refused(&image_start(&files), VIDEO_END);
        // There's no telling what's missing without a video folder, or with one that's damaged.
        refused(&image_start(&COVERS_LAST[3..]), 40 * 2048);
        let mut damaged = start.clone();
        damaged[21 * 2048] = 255;
        refused(&damaged, VIDEO_END);
        let mut circular = start;
        circular[20 * 2048 + 68 + 2] = 20;
        refused(&circular, VIDEO_END);
    }
}
