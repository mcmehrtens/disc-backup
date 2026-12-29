//! What a backup folder's name and contents say about the disc.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use regex::Regex;

use crate::iso;
use crate::text::{pattern, without_apostrophes};

/// Ordered best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Format {
    Uhd,
    Bd,
    Dvd,
}

impl Format {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Uhd => "UHD",
            Self::Bd => "BD",
            Self::Dvd => "DVD",
        }
    }
}

/// `Title (Year) S01 Special Features Disc 02 [BD]`, in its parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscName {
    /// `Title (Year)`
    pub title: String,
    pub season: Option<u32>,
    pub number: Option<u32>,
    /// Whatever else the name says: an edition, a part, or `Special Features`.
    pub detail: Option<String>,
    pub format: Option<Format>,
}

/// What the ISO of a backup folder is called. The format is added if the name lacks it.
pub fn iso_name(folder: &str, format: Format) -> String {
    let folder = without_apostrophes(folder);
    let tag = format!("[{}]", format.tag());
    if folder.ends_with(&tag) {
        format!("{folder}.iso")
    } else {
        format!("{folder} {tag}.iso")
    }
}

static NAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(?<title>.+? \(\d{4}\))(?<rest>.*?)(?: \[(?<format>UHD|BD|DVD)\])?$")
});
static SEASON: LazyLock<Regex> = LazyLock::new(|| pattern(r"\bS(?:eason )?(\d{1,2})\b"));
/// Some shows call their seasons books. The words stay part of the name.
static BOOK: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)^\s*Book (?:(\d{1,2})|(one|two|three|four|five|six|seven|eight|nine|ten))\b")
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r"\bDisc (\d{1,2})\b"));

/// Takes the first match out of `text` and returns the number in it.
fn take_number(pattern: &Regex, text: &mut String) -> Option<u32> {
    let found = pattern.captures(text)?;
    let number = found.get(1)?.as_str().parse().ok()?;
    let range = found.get(0)?.range();
    text.replace_range(range, " ");
    Some(number)
}

/// The season in a name such as `Book Two - Spirits`.
fn book(text: &str) -> Option<u32> {
    const WORDS: [&str; 10] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    let found = BOOK.captures(text)?;
    if let Some(digits) = found.get(1) {
        return digits.as_str().parse().ok();
    }
    let word = found.get(2)?.as_str().to_lowercase();
    let at = WORDS.iter().position(|known| *known == word)?;
    u32::try_from(at + 1).ok()
}

/// Whether a name's extra words only say which book it is, so that disc 1 starts the season.
pub fn is_only_a_book(detail: &str) -> bool {
    let has_part = detail
        .split_whitespace()
        .any(|word| word.eq_ignore_ascii_case("part"));
    book(detail).is_some() && !has_part
}

impl DiscName {
    /// Leaves out apostrophes, so that a title is the same with and without them.
    pub fn parse(name: &str) -> Option<Self> {
        let name = without_apostrophes(name);
        let parts = NAME.captures(&name)?;
        let mut rest = parts["rest"].to_owned();
        let season = take_number(&SEASON, &mut rest).or_else(|| book(&rest));
        let number = take_number(&NUMBER, &mut rest);
        let detail = rest.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(Self {
            title: parts["title"].to_owned(),
            season,
            number,
            detail: (!detail.is_empty()).then_some(detail),
            format: match parts.name("format").map(|m| m.as_str()) {
                Some("UHD") => Some(Format::Uhd),
                Some("BD") => Some(Format::Bd),
                Some("DVD") => Some(Format::Dvd),
                _ => None,
            },
        })
    }

    /// A disc of extras rather than of the film or episodes.
    pub fn is_bonus(&self) -> bool {
        self.detail.as_ref().is_some_and(|detail| {
            let detail = detail.to_lowercase();
            detail.contains("special features") || detail.contains("bonus")
        })
    }

    /// The edition in the name, such as `Black and Chrome Edition`.
    pub fn edition(&self) -> Option<&str> {
        if self.is_bonus() {
            None
        } else {
            self.detail.as_deref()
        }
    }

    /// Fails if the name says it's another kind of disc.
    pub fn check_format(&self, format: Format) -> Result<()> {
        if self.format.is_some_and(|named| named != format) {
            bail!("it's really a {} disc, so rename the folder", format.tag());
        }
        Ok(())
    }

    /// The same disc in another format, as in a 4K and Blu-ray set.
    pub fn is_sibling_of(&self, other: &Self) -> bool {
        self.format != other.format
            && (&self.title, self.season, self.number, &self.detail)
                == (&other.title, other.season, other.number, &other.detail)
    }
}

/// What a backup is called: `MakeMKV` makes a folder of a Blu-ray, and an `.iso` of a DVD.
pub fn backup_name(path: &Path) -> Option<String> {
    let name = if path.is_dir() {
        path.file_name()
    } else if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("iso"))
    {
        path.file_stem()
    } else {
        None
    };
    name.and_then(|name| name.to_str()).map(ToOwned::to_owned)
}

/// Finds the backup with that name, in whichever form it is.
pub fn backup_path(root: &Path, name: &str) -> PathBuf {
    let folder = root.join(name);
    if folder.is_dir() {
        folder
    } else {
        root.join(format!("{name}.iso"))
    }
}

/// Deletes a backup in either form.
pub fn remove_backup(path: &Path) -> Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Checks that `path` is a finished, decrypted backup, and says what kind of disc it is.
pub fn check_backup(path: &Path) -> Result<Format> {
    if path.is_file() {
        check_age(path)?;
        return check_contents(path);
    }
    let format = check_contents(path)?;
    let folder = if format == Format::Dvd {
        "VIDEO_TS"
    } else {
        "BDMV/STREAM"
    };
    for file in fs::read_dir(path.join(folder))? {
        check_age(&file?.path())?;
    }
    Ok(format)
}

/// The same, except that it doesn't matter how new the files are.
pub fn check_contents(path: &Path) -> Result<Format> {
    if path.is_dir() {
        return check_folder(path);
    }
    let missing = iso::check_length(path)?;
    let format = iso::with_files(path, check_folder)?;
    if !missing.is_empty() {
        println!(
            "{} has all of the video, but MakeMKV left out {}",
            path.file_name().unwrap_or_default().display(),
            missing.join(", ")
        );
    }
    Ok(format)
}

/// Fails if a DVD's video is still scrambled, going by samples from all over it.
fn check_descrambled(video_ts: &Path) -> Result<()> {
    const SECTOR: usize = 2048;
    const SAMPLES: u64 = 50;
    for file in fs::read_dir(video_ts)? {
        let path = file?.path();
        if path
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("vob"))
        {
            continue;
        }
        let mut video = File::open(&path)?;
        let sectors = video.metadata()?.len() / SECTOR as u64;
        for sample in 0..SAMPLES.min(sectors) {
            let start = sectors * sample / SAMPLES.min(sectors) * SECTOR as u64;
            video.seek(SeekFrom::Start(start))?;
            let mut data = Vec::new();
            (&mut video)
                .take(16 * SECTOR as u64)
                .read_to_end(&mut data)?;
            if data.as_chunks::<SECTOR>().0.iter().any(|s| is_scrambled(s)) {
                bail!(
                    "its video is still copy-protected ({}): make the backup with MakeMKV",
                    path.file_name().unwrap_or_default().display()
                );
            }
        }
    }
    Ok(())
}

/// Reads the scrambling bits of a sector with video or sound in it.
fn is_scrambled(sector: &[u8]) -> bool {
    let has_stream = matches!(sector.get(17), Some(0xbd | 0xc0..=0xef));
    sector.starts_with(&[0, 0, 1, 0xba])
        && sector.get(14..17) == Some(&[0, 0, 1])
        && has_stream
        && sector.get(20).is_some_and(|flags| flags & 0x30 != 0)
}

/// What kind of disc has this in its `index.bdmv`.
fn blu_ray_format(index: &[u8]) -> Option<Format> {
    match index.get(4..8) {
        Some(b"0300") => Some(Format::Uhd),
        Some(b"0200" | b"0100") => Some(Format::Bd),
        _ => None,
    }
}

/// What kind of disc this is, for one that's still in the drive.
pub fn disc_format(disc: &Path) -> Option<Format> {
    if disc.join("VIDEO_TS").is_dir() {
        return Some(Format::Dvd);
    }
    blu_ray_format(&fs::read(disc.join("BDMV/index.bdmv")).ok()?)
}

fn check_folder(folder: &Path) -> Result<Format> {
    let video_ts = folder.join("VIDEO_TS");
    if video_ts.is_dir() {
        check_whole(&video_ts)?;
        check_descrambled(&video_ts)?;
        return Ok(Format::Dvd);
    }
    let bdmv = folder.join("BDMV");
    let index = fs::read(bdmv.join("index.bdmv"))
        .context("no BDMV/index.bdmv or VIDEO_TS in it, so it isn't a disc backup")?;
    if folder.join("AACS").is_dir() || folder.join("discatt.dat").is_file() {
        bail!("it's still encrypted: redo the backup with \"Decrypt video files\" ticked");
    }
    let format =
        blu_ray_format(&index).context("BDMV/index.bdmv has a version this tool doesn't know")?;
    let streams = bdmv.join("STREAM");
    for clip in fs::read_dir(bdmv.join("CLIPINF")).context("no BDMV/CLIPINF in it")? {
        let clip = clip?.path();
        if clip.extension().is_some_and(|e| e == "clpi")
            && let Some(stem) = clip.file_stem()
            && !streams.join(stem).with_extension("m2ts").is_file()
        {
            bail!(
                "BDMV/STREAM/{}.m2ts is missing, so the backup isn't finished",
                stem.display()
            );
        }
    }
    check_whole(&streams)?;
    Ok(format)
}

/// Fails if `MakeMKV` stopped partway through a file in `folder`.
fn check_whole(folder: &Path) -> Result<()> {
    for file in fs::read_dir(folder)? {
        let path = file?.path();
        let name = path.file_name().unwrap_or_default().display();
        let mut start = Vec::new();
        File::open(&path)?.take(64).read_to_end(&mut start)?;
        if start.starts_with(b"This file was not properly final") {
            bail!("{name} is only partly written, so the backup isn't finished");
        }
    }
    Ok(())
}

/// Fails if `MakeMKV` may still be writing to a file.
fn check_age(path: &Path) -> Result<()> {
    let age = SystemTime::now().duration_since(path.metadata()?.modified()?);
    if age.is_ok_and(|age| age < Duration::from_mins(1)) {
        bail!(
            "{} changed less than a minute ago; is MakeMKV still busy?",
            path.file_name().unwrap_or_default().display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> DiscName {
        DiscName::parse(text).unwrap()
    }

    #[test]
    fn scrambled_video_is_noticed() {
        let mut sector = [0; 2048];
        sector[..4].copy_from_slice(&[0, 0, 1, 0xba]);
        sector[14..18].copy_from_slice(&[0, 0, 1, 0xe0]);
        sector[20] = 0x81;
        assert!(!is_scrambled(&sector));
        sector[20] = 0xb1;
        assert!(is_scrambled(&sector));
        // Navigation data has no such bits, whatever is in that place.
        sector[17] = 0xbf;
        assert!(!is_scrambled(&sector));
    }

    #[test]
    fn reads_the_parts_of_a_name() {
        let plain = name("Some Film (2024) [UHD]");
        assert_eq!(plain.title, "Some Film (2024)");
        assert_eq!(plain.format, Some(Format::Uhd));
        assert_eq!(
            (plain.season, plain.number, plain.edition()),
            (None, None, None)
        );

        let show = name("A Show (2009) S02 Disc 03 [BD]");
        assert_eq!((show.season, show.number), (Some(2), Some(3)));
        assert_eq!(show.detail, None);

        let part = name("A Show (2015) Season 01 Part 02 Disc 01 [BD]");
        assert_eq!((part.season, part.number), (Some(1), Some(1)));
        assert_eq!(part.detail.as_deref(), Some("Part 02"));

        let book = name("A Show (2012) Book Four - Balance Disc 02 [BD]");
        assert_eq!((book.season, book.number), (Some(4), Some(2)));
        assert_eq!(book.detail.as_deref(), Some("Book Four - Balance"));
        assert_eq!(name("A Show (2012) Book 2 Disc 01 [BD]").season, Some(2));
        assert_eq!(name("The Book One (2012) Disc 01 [BD]").season, None);
        assert_eq!(name("A Show (2012) Bookworm Disc 01 [BD]").season, None);
    }

    #[test]
    fn tells_bonus_discs_from_editions() {
        let bonus = name("Some Film (2008) Special Features Disc 1 [BD]");
        assert!(bonus.is_bonus());
        assert_eq!((bonus.number, bonus.edition()), (Some(1), None));

        let edition = name("Some Film (2015) Black and Chrome Edition [BD]");
        assert_eq!(edition.edition(), Some("Black and Chrome Edition"));
    }

    #[test]
    fn apostrophes_are_left_out() {
        for typed in ["Howl's Castle (2004) [BD]", "Howl’s Castle (2004) [BD]"] {
            assert_eq!(name(typed), name("Howls Castle (2004) [BD]"));
            assert_eq!(iso_name(typed, Format::Bd), "Howls Castle (2004) [BD].iso");
        }
        let edition = name("Film (2004) Director's Cut [BD]");
        assert_eq!(edition.edition(), Some("Directors Cut"));
    }

    #[test]
    fn numbers_in_a_title_stay_in_the_title() {
        let parsed = name("Disc 9 (1999) (2001) [DVD]");
        assert_eq!(parsed.title, "Disc 9 (1999)");
        assert_eq!(DiscName::parse("No year [BD]"), None);
    }

    #[test]
    fn a_set_has_the_same_disc_in_two_formats() {
        let uhd = name("A Show (2019) Disc 01 [UHD]");
        assert!(uhd.is_sibling_of(&name("A Show (2019) Disc 01 [BD]")));
        assert!(!uhd.is_sibling_of(&name("A Show (2019) Disc 02 [BD]")));
    }

    fn fake_backup() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["BDMV/STREAM", "BDMV/CLIPINF"] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        fs::write(dir.path().join("BDMV/index.bdmv"), b"INDX0300").unwrap();
        fs::write(dir.path().join("BDMV/CLIPINF/00001.clpi"), b"clip").unwrap();
        dir
    }

    fn write_old(path: &Path, data: &[u8]) {
        fs::write(path, data).unwrap();
        let hour_ago = SystemTime::now() - Duration::from_hours(1);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(hour_ago)
            .unwrap();
    }

    #[test]
    fn accepts_a_finished_backup() {
        let dir = fake_backup();
        write_old(&dir.path().join("BDMV/STREAM/00001.m2ts"), b"video");
        assert_eq!(check_backup(dir.path()).unwrap(), Format::Uhd);
    }

    #[test]
    fn refuses_unfinished_and_encrypted_backups() {
        let dir = fake_backup();
        let error = |dir: &tempfile::TempDir| check_backup(dir.path()).unwrap_err().to_string();
        assert!(error(&dir).contains("missing"));

        let stream = dir.path().join("BDMV/STREAM/00001.m2ts");
        write_old(&stream, b"This file was not properly finalized");
        assert!(error(&dir).contains("partly written"));

        fs::write(&stream, b"video").unwrap();
        assert!(error(&dir).contains("still busy"));

        fs::create_dir(dir.path().join("AACS")).unwrap();
        assert!(error(&dir).contains("encrypted"));
    }
}
