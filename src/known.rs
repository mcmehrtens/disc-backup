//! Recognizes videos that the library has already, whatever they're called there.
//!
//! Comparing files won't do, because `MakeMKV` writes a different one each time. What they show
//! stays the same, so this compares the pictures at the start. Episodes can share their opening,
//! so those are compared further in. The times of their chapters won't do instead, because some
//! shows cut every episode to the same pattern.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

use anyhow::{Context, Result, anyhow};

use crate::choice::Choice;
use crate::disc::backup_path;
use crate::library::{Shelf, destination, is_episode};
use crate::makemkv::Title;
use crate::nas::Nas;
use crate::playlist;
use crate::suggest::{Disc, Library, Suggestions};

/// Enough of an MKV to hold its runtime.
const HEADER: usize = 1_000_000;
/// Enough of an extra to hold a few seconds of video.
const START: usize = 24_000_000;
const FRAMES: &str = "240";
/// How many episodes to read from the NAS at a time.
const AT_ONCE: usize = 6;
/// With fewer different pictures than this, it may only be a logo or a black screen.
const FEWEST_FRAMES: usize = 24;
/// Enough of an episode to hold a few key pictures, which are the ones stored whole. Those are much
/// quicker to read than all of them.
const MIDDLE: usize = 48_000_000;
const KEY_PICTURES: [&str; 2] = ["-skip_frame", "nokey"];
const FEWEST_KEY_PICTURES: usize = 3;
/// An MKV can start this many seconds earlier or later than the title does.
const MARGIN: f64 = 12.0;
/// Where the pictures start in an MKV: the first of the clusters that hold them.
const CLUSTER: [u8; 4] = [0x1f, 0x43, 0xb6, 0x75];

/// What's known about titles, by disc and key: the file in the library that's the same video, or
/// nothing if there's another video under the name that was suggested.
pub type Known = BTreeMap<(String, String), Option<String>>;

/// An extra or episode in the library.
struct Video {
    path: String,
    /// Nothing if the file can't be read.
    seconds: Option<f64>,
}

impl Video {
    fn lasts(&self, title: &Title) -> bool {
        // MakeMKV leaves out the fraction.
        self.seconds
            .is_some_and(|seconds| (seconds - f64::from(title.seconds) - 0.5).abs() <= 1.6)
    }
}

/// Runs a program on data, or on nothing, and returns what it prints.
fn pipe(command: &mut Command, data: Vec<u8>) -> Result<String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // It complains that the file is cut short, which it is.
        .stderr(Stdio::null())
        .spawn()
        .context("couldn't run ffmpeg; is it installed?")?;
    let input = child.stdin.take();
    let writer = thread::spawn(move || {
        // It stops reading once it has enough.
        _ = input.map(|mut input| input.write_all(&data));
    });
    let output = child.wait_with_output()?;
    _ = writer.join();
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The runtime, from the first part of an MKV.
fn read_header(path: String, start: Vec<u8>) -> Result<Video> {
    let text = pipe(
        Command::new("ffprobe")
            .args(["-v", "error", "-show_entries"])
            .args(["format=duration", "-of", "compact", "-"]),
        start,
    )?;
    let seconds = text
        .lines()
        .find_map(|line| line.strip_prefix("format|duration=")?.parse().ok());
    Ok(Video { path, seconds })
}

/// Fingerprints of the pictures somewhere in an episode, and the seconds they're from.
struct Middle {
    pictures: BTreeSet<String>,
    from: f64,
    to: f64,
}

impl Middle {
    /// Reads it from an episode in the library. Without any pictures, nothing will match it.
    fn read(nas: &Nas, kind: Library, path: &str) -> Result<Self> {
        let (start, middle) = nas.middle_of(kind.folder(), path, HEADER, MIDDLE)?;
        let text = pipe(
            Command::new("ffmpeg")
                .args(["-v", "error"])
                .args(KEY_PICTURES)
                .args(["-copyts", "-i", "-", "-map", "0:v:0"])
                .args(["-f", "framemd5", "-"]),
            join(start, &middle),
        )?;
        let unit = text.lines().find_map(|line| {
            let (over, under) = line.strip_prefix("#tb 0: ")?.split_once('/')?;
            Some(over.parse::<f64>().ok()? / under.parse::<f64>().ok()?)
        });
        let times = text.lines().filter(|line| !line.starts_with('#'));
        let times = times.filter_map(|line| line.split(',').nth(2)?.trim().parse::<f64>().ok());
        let (from, to) = times.fold((f64::INFINITY, 0.0_f64), |(from, to), time| {
            let time = time * unit.unwrap_or_default();
            (from.min(time), to.max(time))
        });
        Ok(Self {
            pictures: fingerprints(&text),
            from,
            to,
        })
    }
}

/// A short MKV of the pictures in the middle: what describes the video, and the first whole cluster
/// with everything after it. ffmpeg may take the end of a cluster for something else that's huge, and
/// skip the rest.
fn join(mut start: Vec<u8>, middle: &[u8]) -> Vec<u8> {
    let cluster = |data: &[u8]| data.windows(4).position(|bytes| bytes == CLUSTER);
    if let Some(first) = cluster(&start) {
        start.truncate(first);
    }
    start.extend(&middle[cluster(middle).unwrap_or_default()..]);
    start
}

/// Adds the ones that haven't been read yet, several at a time, because each takes a second or two.
fn read_middles<'a>(
    middles: &mut BTreeMap<&'a str, Middle>,
    nas: &Nas,
    kind: Library,
    paths: &BTreeSet<&'a str>,
) -> Result<()> {
    let new: Vec<&'a str> = paths
        .iter()
        .copied()
        .filter(|path| !middles.contains_key(path))
        .collect();
    for paths in new.chunks(AT_ONCE) {
        let read = thread::scope(|scope| {
            let readers: Vec<_> = paths
                .iter()
                .map(|path| scope.spawn(|| Middle::read(nas, kind, path)))
                .collect();
            let results = readers.into_iter().map(|reader| {
                let result = reader.join();
                result.unwrap_or_else(|_| Err(anyhow!("couldn't compare the episodes")))
            });
            results.collect::<Result<Vec<_>>>()
        })?;
        middles.extend(paths.iter().copied().zip(read));
    }
    Ok(())
}

/// Which of these episodes a title on a disc is.
fn episode_of<'a>(
    middles: &[(&'a String, &Middle)],
    streams: &Path,
    list: &[u8],
    title: &Title,
) -> Result<Vec<&'a String>> {
    let from = middles.iter().map(|(_, middle)| middle.from);
    let from = (from.fold(f64::INFINITY, f64::min) - MARGIN).max(0.0);
    let to = middles.iter().map(|(_, middle)| middle.to);
    let to = to.fold(0.0, f64::max) + MARGIN;
    let Some((clip, start)) = playlist::moment(list, &title.clips, from) else {
        return Ok(Vec::new());
    };
    let text = pipe(
        Command::new("ffmpeg")
            .args(["-v", "error"])
            .args(KEY_PICTURES)
            .args(["-seek_timestamp", "1"])
            .args(["-ss", &format!("{start:.3}")])
            .args(["-t", &format!("{:.3}", to - from)])
            .arg("-i")
            .arg(streams.join(format!("{clip:05}.m2ts")))
            .args(["-map", "0:v:0", "-f", "framemd5", "-"]),
        Vec::new(),
    )?;
    let pictures = fingerprints(&text);
    let same = middles
        .iter()
        .filter(|(_, middle)| same_pictures(&middle.pictures, &pictures, FEWEST_KEY_PICTURES));
    Ok(same.map(|(path, _)| *path).collect())
}

fn fingerprints(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Some(line.rsplit_once(',')?.1.trim().to_owned()))
        .collect()
}

/// Fingerprints of the pictures at the start of a video. `data` is for `-` as the file.
fn frames(file: &str, data: Vec<u8>) -> Result<BTreeSet<String>> {
    let text = pipe(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i", file, "-map", "0:v:0"])
            .args(["-frames:v", FRAMES, "-f", "framemd5", "-"]),
        data,
    )?;
    Ok(fingerprints(&text))
}

fn same_pictures(library: &BTreeSet<String>, disc: &BTreeSet<String>, fewest: usize) -> bool {
    let shared = library.intersection(disc).count();
    library.len() >= fewest && shared * 10 >= library.len() * 9
}

/// The library's extras and episodes. The film itself isn't one of them.
pub struct Videos(Vec<Video>);

impl Videos {
    pub fn read(nas: &Nas, shelf: &Shelf) -> Result<Self> {
        let paths: Vec<_> = shelf
            .files
            .iter()
            .filter(|path| is_mkv(path) && path.matches('/').count() > 1)
            .cloned()
            .collect();
        if paths.is_empty() {
            return Ok(Self(Vec::new()));
        }
        println!("Reading {} videos in the library", paths.len());
        let starts = nas.starts_of(shelf.library.folder(), &paths, HEADER)?;
        let videos = paths.into_iter().zip(starts);
        videos
            .map(|(path, start)| read_header(path, start))
            .collect::<Result<_>>()
            .map(Self)
    }

    /// Finds the titles that are in the library, going by what they show.
    pub fn find(&self, nas: &Nas, kind: Library, root: &Path, discs: &[Disc]) -> Result<Known> {
        let mut known = Known::new();
        let mut in_library: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        let mut middles: BTreeMap<&str, Middle> = BTreeMap::new();
        for disc in discs {
            if !self.0.is_empty() {
                println!("Comparing them with {}", disc.folder);
            }
            let backup = backup_path(root, &disc.folder).join("BDMV");
            let of_a_length = self.0.iter().filter(|video| {
                let mut titles = disc.titles.iter().filter(|title| !title.clips.is_empty());
                is_episode(&video.path) && titles.any(|title| video.lasts(title))
            });
            let of_a_length = of_a_length.map(|video| video.path.as_str()).collect();
            read_middles(&mut middles, nas, kind, &of_a_length)?;
            for title in disc.titles.iter().filter(|title| title.angle <= 1) {
                let Some(clip) = title.clips.first() else {
                    continue;
                };
                let clip = backup.join(format!("STREAM/{clip:05}.m2ts"));
                let mut pictures = None;
                let mut same = Vec::new();
                let mut episodes = Vec::new();
                for video in self.0.iter().filter(|video| video.lasts(title)) {
                    if is_episode(&video.path) {
                        episodes.push(&video.path);
                        continue;
                    }
                    if pictures.is_none() {
                        pictures = Some(frames(&clip.to_string_lossy(), Vec::new())?);
                    }
                    if !in_library.contains_key(video.path.as_str()) {
                        let paths = [video.path.clone()];
                        let start = nas.starts_of(kind.folder(), &paths, START)?;
                        let start = start.into_iter().next().unwrap_or_default();
                        in_library.insert(&video.path, frames("-", start)?);
                    }
                    if let (Some(theirs), Some(ours)) =
                        (in_library.get(video.path.as_str()), &pictures)
                        && same_pictures(theirs, ours, FEWEST_FRAMES)
                    {
                        same.push(&video.path);
                    }
                }
                let episodes: Vec<_> = episodes
                    .into_iter()
                    .filter_map(|path| Some((path, middles.get(path.as_str())?)))
                    .filter(|(_, middle)| !middle.pictures.is_empty())
                    .collect();
                if !episodes.is_empty() {
                    let list = title.key.split(['(', ' ']).next().unwrap_or_default();
                    let list = fs::read(backup.join("PLAYLIST").join(list)).unwrap_or_default();
                    same.extend(episode_of(&episodes, &backup.join("STREAM"), &list, title)?);
                }
                if let [only] = same[..] {
                    let at = (disc.folder.clone(), title.key.clone());
                    known.insert(at, Some(only.clone()));
                }
            }
        }
        Ok(known)
    }

    /// Goes by the suggested names where the pictures didn't settle it, as on a DVD.
    pub fn find_by_name(
        &self,
        known: &mut Known,
        place: &Shelf,
        discs: &[Disc],
        suggestions: &Suggestions,
    ) {
        for (disc, suggested) in discs.iter().zip(&suggestions.titles) {
            let season = disc.name.season;
            if place.library == Library::Shows && season.is_none() {
                continue;
            }
            for (title, suggestion) in disc.titles.iter().zip(suggested) {
                let choice = match &suggestion.choice {
                    Choice::Undecided(Some(choice)) => choice,
                    choice => choice,
                };
                let at = (disc.folder.clone(), title.key.clone());
                let (Choice::Extra { name, .. }, false) = (choice, known.contains_key(&at)) else {
                    continue;
                };
                let path = destination(place, season, choice, "mkv").unwrap_or_default();
                let alike = self.0.iter().filter(|video| {
                    let in_season = season
                        .is_none_or(|season| video.path.contains(&format!("/Season {season:02}/")));
                    in_season && plain(stem(&video.path)) == plain(name)
                });
                let same = alike
                    .filter(|video| video.seconds.is_none() || video.lasts(title))
                    .max_by_key(|video| video.path == path);
                if let Some(video) = same {
                    known.insert(at, Some(video.path.clone()));
                } else if place.has(&path) {
                    known.insert(at, None);
                }
            }
        }
    }
}

pub fn is_mkv(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == "mkv")
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or_default();
    name.strip_suffix(".mkv").unwrap_or(name)
}

/// A name without anything that people write in different ways: `Q&A #1` and `QandA 1` alike.
fn plain(name: &str) -> String {
    let name = name.to_lowercase().replace("qanda", "qa");
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|word| *word != "and")
        .collect()
}

/// What to call a title so that it ends up at `path`, where it is already.
pub fn choice_for(path: &str, shelf: &Shelf) -> Option<Choice> {
    let inside = path.strip_prefix(&shelf.folder)?.strip_prefix('/')?;
    let inside = inside.strip_suffix(".mkv")?;
    let text = if is_episode(path) {
        inside.rsplit(' ').next()?
    } else {
        inside
    };
    let choice = text.parse().ok()?;
    (destination(shelf, None, &choice, "mkv")? == path).then_some(choice)
}

/// Changes the suggestions for everything that's in the library, so none of it is ripped again.
pub fn apply(known: &Known, shelf: &Shelf, discs: &[Disc], suggestions: &mut Suggestions) {
    let mut used = BTreeSet::new();
    for (disc, suggested) in discs.iter().zip(&mut suggestions.titles) {
        let path_of = |title: &Title| {
            known
                .get(&(disc.folder.clone(), title.key.clone()))?
                .as_ref()
        };
        let whole: Vec<_> = disc
            .titles
            .iter()
            .filter(|title| title.clips.len() > 1 && path_of(title).is_some())
            .collect();
        for (title, suggestion) in disc.titles.iter().zip(suggested) {
            let whole = whole.iter().find(|whole| {
                whole.key != title.key && title.clips.iter().all(|clip| whole.clips.contains(clip))
            });
            if let (Some(whole), Choice::Undecided(None), None, false) = (
                whole,
                &suggestion.choice,
                path_of(title),
                title.clips.is_empty(),
            ) {
                suggestion.choice = Choice::Skip;
                suggestion.notes = vec![format!("Part of {}, which the library has", whole.key)];
                continue;
            }
            if matches!(suggestion.choice, Choice::Skip | Choice::Film { .. }) {
                continue;
            }
            match known.get(&(disc.folder.clone(), title.key.clone())) {
                None => {}
                Some(None) => {
                    if !matches!(suggestion.choice, Choice::Undecided(_)) {
                        let choice = Box::new(suggestion.choice.clone());
                        suggestion.choice = Choice::Undecided(Some(choice));
                    }
                    suggestion
                        .notes
                        .push("Check: the library has a different video with this name".to_owned());
                }
                Some(Some(path)) => {
                    let Some(choice) = choice_for(path, shelf) else {
                        continue;
                    };
                    suggestion.minor = false;
                    suggestion.notes.clear();
                    suggestion.choice = if used.insert(path) {
                        choice
                    } else {
                        suggestion.notes.push(format!("Another copy of {choice}"));
                        Choice::Skip
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_differences_in_names_dont_matter() {
        assert_eq!(plain("Trailer #1"), plain("Trailer 1"));
        let ours = plain("Fantastic Fest 2019 Q+A with director Bong Joon-ho");
        assert_eq!(
            ours,
            plain("Fantastic Fest 2019 QA with Director Bong Joon-ho")
        );
        assert_eq!(plain("Press Q and A"), plain("Press QandA"));
        assert_ne!(plain("Trailer 1"), plain("Trailer 2"));
    }

    #[test]
    fn pictures_must_nearly_all_match() {
        let set = |range: std::ops::Range<u32>| range.map(|n| n.to_string()).collect();
        let library: BTreeSet<String> = set(0..200);
        assert!(same_pictures(&library, &set(0..240), 24));
        assert!(same_pictures(&library, &set(10..240), 24));
        assert!(!same_pictures(&library, &set(100..340), 24));
        // Only a logo.
        assert!(!same_pictures(&set(0..5), &set(0..240), 24));
    }

    #[test]
    fn the_middle_starts_with_a_whole_cluster() {
        let of = |parts: &[&[u8]]| parts.concat();
        let start = of(&[b"header", &CLUSTER, b"opening"]);
        let middle = of(&[b"the end of one", &CLUSTER, b"next", &CLUSTER, b"last"]);
        let joined = of(&[b"header", &CLUSTER, b"next", &CLUSTER, b"last"]);
        assert_eq!(join(start, &middle), joined);
        // Too short to have a middle.
        assert_eq!(join(b"header".to_vec(), b""), b"header");
    }

    #[test]
    fn choices_lead_back_to_the_file() {
        let shelf = Shelf {
            library: Library::Shows,
            folder: "Show (2009) [tmdbid-9]".to_owned(),
            files: BTreeSet::new(),
        };
        for (path, choice) in [
            ("Season 02/Show (2009) [tmdbid-9] S02E03.mkv", "S02E03"),
            ("Season 01/trailers/One.mkv", "Season 01/trailers/One"),
        ] {
            let path = format!("{}/{path}", shelf.folder);
            assert_eq!(choice_for(&path, &shelf).unwrap().to_string(), choice);
        }
        // Reading the draft would change this name.
        let odd = format!("{}/trailers/Trailer #1.mkv", shelf.folder);
        assert_eq!(choice_for(&odd, &shelf), None);
    }
}
