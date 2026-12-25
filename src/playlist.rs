//! Finds videos that a disc only offers as part of a longer one.
//!
//! Some discs play all their episodes from a single playlist, with no playlist for each of them,
//! or a few trailers in a row. `MakeMKV` then lists only the long title. So it gets a view of the
//! disc in which every such video has a playlist of its own: the same video files, with nothing
//! cut or copied.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use anyhow::{Context, Result};
use tempfile::TempDir;

/// Parts of at least this length may be episodes.
const EPISODE_SECONDS: u32 = 10 * 60;
/// Fewer long parts than this may just as well be the acts of a single episode.
const FEWEST_EPISODES: usize = 3;
/// Shorter parts are logos and black screens.
const EXTRA_SECONDS: u32 = 15;
/// How a part follows the one before it, if they have nothing to do with each other. A film that's
/// stored in pieces has them joined seamlessly instead.
const HARD_CUT: u8 = 1;
/// Playlist times count this many ticks a second.
const TICKS: u32 = 45_000;

const HEADER: usize = 40;
const MARK: usize = 14;

/// How many seconds a playlist can be off from the runtime that `MakeMKV` gives.
const MISCOUNTED: f64 = 5.0;

fn number16(data: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn number32(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*data.get(at..)?.first_chunk()?))
}

fn place(data: &[u8], at: usize) -> Option<usize> {
    usize::try_from(number32(data, at)?).ok()
}

/// One video file in a playlist, with the bytes that describe it.
struct Part<'a> {
    clip: &'a [u8],
    seconds: u32,
    has_angles: bool,
    join: u8,
    raw: &'a [u8],
}

impl Part<'_> {
    fn number(&self) -> Option<u32> {
        str::from_utf8(self.clip).ok()?.parse().ok()
    }
}

struct Playlist<'a> {
    /// The version, and the settings before the list itself.
    kind: &'a [u8],
    settings: &'a [u8],
    parts: Vec<Part<'a>>,
    marks: Vec<&'a [u8]>,
}

impl<'a> Playlist<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let kind = data.get(..8).filter(|kind| kind.starts_with(b"MPLS"))?;
        let list = place(data, 8)?;
        let mut at = list.checked_add(10)?;
        let mut parts = Vec::new();
        for _ in 0..number16(data, list + 6)? {
            let raw = data.get(at..at + 2 + usize::from(number16(data, at)?))?;
            let time = number32(raw, 18)?.checked_sub(number32(raw, 14)?)?;
            parts.push(Part {
                clip: raw.get(2..7)?,
                seconds: time / TICKS,
                has_angles: raw.get(12)? & 0x10 != 0,
                join: raw.get(12)? & 0x0f,
                raw,
            });
            at += raw.len();
        }
        let marks = place(data, 12)?;
        let count = usize::from(number16(data, marks.checked_add(4)?)?);
        let marks = data.get(marks + 6..)?.get(..count * MARK)?;
        Some(Self {
            kind,
            settings: data.get(HEADER..list)?,
            parts,
            marks: marks.chunks(MARK).collect(),
        })
    }

    /// The parts that are at least this long.
    fn parts_from(&self, seconds: u32) -> Vec<(usize, &Part<'a>)> {
        let parts = self.parts.iter().enumerate();
        parts.filter(|(_, part)| part.seconds >= seconds).collect()
    }

    /// The parts that are videos in their own right: episodes, or short extras.
    fn separate_videos(&self) -> Vec<(usize, &Part<'a>)> {
        let joined = self.parts.iter().skip(1).any(|part| part.join != HARD_CUT);
        if joined || self.parts.iter().any(|part| part.has_angles) {
            return Vec::new();
        }
        let long = self.parts_from(EPISODE_SECONDS);
        let videos = if long.is_empty() {
            self.parts_from(EXTRA_SECONDS)
        } else {
            let lengths = || long.iter().map(|(_, part)| part.seconds);
            let even = lengths().max() <= lengths().min().map(|shortest| shortest * 3 / 2);
            if long.len() < FEWEST_EPISODES || !even {
                return Vec::new();
            }
            long
        };
        let clips: BTreeSet<_> = videos.iter().map(|(_, part)| part.clip).collect();
        if videos.len() < 2 || clips.len() < videos.len() {
            return Vec::new();
        }
        videos
    }

    /// A playlist with only one of the parts, which keeps its languages and chapters.
    fn only(&self, index: usize) -> Option<Vec<u8>> {
        let mut part = self.parts.get(index)?.raw.to_vec();
        // It no longer follows on from the part before it.
        let joined = part.get_mut(12)?;
        *joined = *joined & 0xf0 | HARD_CUT;
        let list = [&[0, 0, 0, 1, 0, 0][..], &part].concat();

        let belongs = u16::try_from(index).ok()?.to_be_bytes();
        let mut marks = Vec::new();
        for mark in &self.marks {
            if mark.get(2..4) == Some(&belongs) {
                let mut mark = mark.to_vec();
                mark.get_mut(2..4)?.fill(0);
                marks.push(mark);
            }
        }
        let count = u16::try_from(marks.len()).ok()?.to_be_bytes();
        let marks = [&count[..], &marks.concat()].concat();

        let length = |bytes: &[u8]| u32::try_from(bytes.len()).ok();
        let list_at = u32::try_from(HEADER).ok()? + length(self.settings)?;
        let marks_at = list_at + 4 + length(&list)?;
        Some(
            [
                self.kind,
                &list_at.to_be_bytes(),
                &marks_at.to_be_bytes(),
                &[0; HEADER - 16],
                self.settings,
                &length(&list)?.to_be_bytes(),
                &list,
                &length(&marks)?.to_be_bytes(),
                &marks,
            ]
            .concat(),
        )
    }
}

/// What a title plays between two times: the video files, where to start in them, and for how long.
/// The start is in the time that the file itself counts, which rarely begins at zero. `clips` are
/// the video files that the title plays, because `MakeMKV` can make several titles of one playlist.
/// Nothing if those don't add up to its runtime: some playlists stop short of what's really there.
pub fn stretches(
    list: &[u8],
    clips: &[u32],
    seconds: u32,
    (from, to): (f64, f64),
) -> Option<Vec<(u32, f64, f64)>> {
    let list = Playlist::parse(list)?;
    let mut found = Vec::new();
    let mut before = 0.0;
    for part in &list.parts {
        let clip = part.number()?;
        if !clips.contains(&clip) {
            continue;
        }
        let time = |at| Some(f64::from(number32(part.raw, at)?) / f64::from(TICKS));
        let (start, end) = (time(14)?, time(18)?);
        let length = end - start;
        let (begin, stop) = ((from - before).max(0.0), (to - before).min(length));
        if begin < stop {
            found.push((clip, start + begin, stop - begin));
        }
        before += length;
    }
    ((before - f64::from(seconds)).abs() <= MISCOUNTED).then_some(found)
}

/// A disc with a playlist added for every video that lacks one.
pub struct View {
    /// Links to the real backup, except for the added playlists.
    pub folder: TempDir,
    /// The added playlists, and what to call them, as in `00014.mpls part 2`.
    pub names: BTreeMap<String, String>,
    /// The same for the video files they play, which `MakeMKV` may list instead.
    pub clips: BTreeMap<u32, String>,
}

/// Makes a playlist for each video that only a longer one plays. The key is the name it gets.
fn missing(playlists: &BTreeMap<String, Vec<u8>>) -> BTreeMap<String, (String, Vec<u8>)> {
    let parsed: Vec<_> = playlists
        .iter()
        .filter_map(|(name, data)| Some((name, Playlist::parse(data)?)))
        .collect();
    let mut known: BTreeSet<&[u8]> = BTreeSet::new();
    for (_, playlist) in &parsed {
        if let [(_, only)] = playlist.parts_from(EXTRA_SECONDS)[..] {
            known.insert(only.clip);
        }
    }
    let mut free = (90_000..100_000).map(|number| format!("{number}.mpls"));
    let mut added = BTreeMap::new();
    for (name, playlist) in &parsed {
        for (count, (index, part)) in playlist.separate_videos().into_iter().enumerate() {
            if !known.insert(part.clip) {
                continue;
            }
            let file = free.find(|file| !playlists.contains_key(file));
            if let (Some(file), Some(data)) = (file, playlist.only(index)) {
                added.insert(file, (format!("{name} part {}", count + 1), data));
            }
        }
    }
    added
}

fn link_all(from: &Path, to: &Path, except: &str) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() != except {
            symlink(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Makes a view of a Blu-ray backup, or nothing if every video has its own playlist.
///
/// The same backup always gives the same view, so `MakeMKV` numbers its titles the same way.
pub fn view(backup: &Path) -> Result<Option<View>> {
    let folder = backup.join("BDMV/PLAYLIST");
    if !folder.is_dir() {
        return Ok(None);
    }
    let mut playlists = BTreeMap::new();
    for entry in fs::read_dir(&folder)? {
        let entry = entry?;
        if entry.path().extension().is_some_and(|e| e == "mpls") {
            let name = entry.file_name().to_string_lossy().into_owned();
            playlists.insert(name, fs::read(entry.path())?);
        }
    }
    let added = missing(&playlists);
    if added.is_empty() {
        return Ok(None);
    }
    // Links have to lead there from anywhere.
    let backup = fs::canonicalize(backup)?;
    let view = tempfile::tempdir().context("no room for temporary files")?;
    link_all(&backup, view.path(), "BDMV")?;
    link_all(&backup.join("BDMV"), &view.path().join("BDMV"), "PLAYLIST")?;
    let list = view.path().join("BDMV/PLAYLIST");
    link_all(&backup.join("BDMV/PLAYLIST"), &list, "")?;
    let mut names = BTreeMap::new();
    let mut clips = BTreeMap::new();
    for (file, (name, data)) in added {
        fs::write(list.join(&file), &data)?;
        if let Some(clip) = Playlist::parse(&data).and_then(|list| list.parts.first()?.number()) {
            clips.insert(clip, name.clone());
        }
        names.insert(file, name);
    }
    Ok(Some(View {
        folder: view,
        names,
        clips,
    }))
}

#[cfg(test)]
#[path = "../tests/common/playlist.rs"]
mod build;

#[cfg(test)]
mod tests {
    use super::build::playlist;
    use super::*;

    fn disc(playlists: &[(&str, &[(u32, u32)])]) -> BTreeMap<String, Vec<u8>> {
        let playlists = playlists.iter();
        playlists
            .map(|(name, parts)| ((*name).to_owned(), playlist(parts)))
            .collect()
    }

    fn names(playlists: &[(&str, &[(u32, u32)])]) -> Vec<String> {
        let added = missing(&disc(playlists));
        added.into_values().map(|(name, _)| name).collect()
    }

    #[test]
    fn only_episodes_without_a_playlist_get_one() {
        // As on the first disc of Death Note, where the numbers of the files are out of order.
        let all = [(12, 1377), (13, 1376), (0, 1377), (2, 1377), (11, 5)];
        assert_eq!(
            names(&[
                ("00006.mpls", &[(12, 1377)]),
                ("00010.mpls", &[(2, 1377), (11, 5)]),
                ("00014.mpls", &all),
                ("00015.mpls", &all),
            ]),
            ["00014.mpls part 2", "00014.mpls part 3"]
        );
    }

    #[test]
    fn trailers_in_a_row_get_their_own() {
        // As on the Blu-ray of Parasite, which has a playlist for only one of them.
        assert_eq!(
            names(&[
                ("00001.mpls", &[(7, 135), (6, 119), (8, 152), (13, 7)]),
                ("00002.mpls", &[(8, 152), (13, 7)]),
            ]),
            ["00001.mpls part 1", "00001.mpls part 2"]
        );
    }

    #[test]
    fn a_video_in_pieces_stays_whole() {
        let none: [&str; 0] = [];
        // Two halves, a long and a short part, a film after its trailers, and a loop.
        for parts in [
            &[(1, 1400), (2, 1400)][..],
            &[(1, 2600), (2, 700), (3, 650)],
            &[(1, 100), (2, 100), (3, 7000)],
            &[(1, 90), (1, 90), (1, 90)],
        ] {
            assert_eq!(names(&[("00001.mpls", parts)]), none, "{parts:?}");
        }
        let mut seamless = playlist(&[(1, 100), (2, 100), (3, 100)]);
        let second = seamless.windows(9).position(|at| at == b"00002M2TS");
        seamless[second.unwrap() + 10] = 5;
        let playlists = [("00001.mpls".to_owned(), seamless)].into();
        assert!(missing(&playlists).is_empty());
    }

    #[test]
    fn an_added_playlist_has_its_own_part_and_chapters() {
        let all = playlist(&[(7, 1200), (8, 1300), (9, 1250)]);
        let whole = Playlist::parse(&all).unwrap();
        let data = whole.only(1).unwrap();
        let one = Playlist::parse(&data).unwrap();
        assert_eq!(one.settings, whole.settings);
        assert_eq!(one.parts.len(), 1);
        assert_eq!(
            (one.parts[0].clip, one.parts[0].seconds),
            (&b"00008"[..], 1300)
        );
        // What follows the times says which languages there are.
        assert_eq!(one.parts[0].raw[13..], whole.parts[1].raw[13..]);
        assert_eq!(one.marks.len(), 4);
        assert_eq!(one.marks[1][4..], whole.marks[5][4..]);
        assert!(one.marks.iter().all(|mark| mark[2..4] == [0, 0]));
        assert_eq!(data.len(), {
            let marks = place(&data, 12).unwrap();
            marks + 4 + place(&data, marks).unwrap()
        });
    }

    #[test]
    fn stretches_are_in_the_time_of_their_file() {
        let list = playlist(&[(7, 1200), (8, 1300), (9, 1250)]);
        let of = |from, to| stretches(&list, &[8, 9], 2550, (from, to)).unwrap();
        // The files in it start at 4200 seconds.
        assert_eq!(of(500.0, 560.0), [(8, 4700.0, 60.0)]);
        assert_eq!(of(1290.0, 1310.0), [(8, 5490.0, 10.0), (9, 4200.0, 10.0)]);
        assert_eq!(of(2540.0, 2600.0), [(9, 5440.0, 10.0)]);
        assert_eq!(of(2600.0, 2700.0), []);
        assert_eq!(stretches(b"nonsense", &[8], 1300, (0.0, 1.0)), None);
        // A real one ends after 5:52 of a video that takes 31:57.
        assert_eq!(stretches(&list, &[8], 1917, (0.0, 1.0)), None);
    }

    #[test]
    fn nonsense_is_no_playlist() {
        let good = playlist(&[(7, 1200), (8, 1300), (9, 1250)]);
        for end in 0..good.len() {
            assert!(Playlist::parse(&good[..end]).is_none(), "cut at {end}");
        }
        assert!(Playlist::parse(&[0xff; 500]).is_none());
        let mut huge = good;
        huge[8..12].fill(0xff);
        assert!(Playlist::parse(&huge).is_none());
    }
}
