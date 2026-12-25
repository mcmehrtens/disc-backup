//! Recognizes videos that the library has already, whatever they're called there.
//!
//! Comparing files won't do, because `MakeMKV` writes a different one each time. What they show
//! stays the same, so this compares the pictures at the start. Episodes can share their opening,
//! so those go by the times of their chapters.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

use anyhow::{Context, Result};

use crate::choice::Choice;
use crate::disc::backup_path;
use crate::library::{Shelf, destination, is_episode};
use crate::makemkv::Title;
use crate::nas::Nas;
use crate::playlist;
use crate::suggest::{Disc, Library, Suggestions};

/// Enough of an MKV to hold its runtime and chapters.
const HEADER: usize = 1_000_000;
/// Enough of an extra to hold a few seconds of video.
const START: usize = 24_000_000;
const FRAMES: &str = "240";
/// With fewer different pictures than this, it may only be a logo or a black screen.
const FEWEST_FRAMES: usize = 24;
/// With fewer chapters than this, two episodes could have the same times.
const FEWEST_CHAPTERS: usize = 3;

/// What's known about titles, by disc and key: the file in the library that's the same video, or
/// nothing if there's another video under the name that was suggested.
pub type Known = BTreeMap<(String, String), Option<String>>;

/// An extra or episode in the library.
struct Video {
    path: String,
    /// Nothing if the file can't be read.
    seconds: Option<f64>,
    chapters: Vec<f64>,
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

/// The runtime and chapters in the first part of an MKV.
fn read_header(path: String, start: Vec<u8>) -> Result<Video> {
    let text = pipe(
        Command::new("ffprobe")
            .args(["-v", "error", "-show_entries"])
            .args(["format=duration:chapter=start_time", "-of", "compact", "-"]),
        start,
    )?;
    let values = |start: &str| -> Vec<f64> {
        text.lines()
            .filter_map(|line| line.strip_prefix(start)?.split('|').next()?.parse().ok())
            .collect()
    };
    Ok(Video {
        path,
        seconds: values("format|duration=").first().copied(),
        chapters: values("chapter|start_time="),
    })
}

/// Fingerprints of the pictures at the start of a video. `data` is for `-` as the file.
fn frames(file: &str, data: Vec<u8>) -> Result<BTreeSet<String>> {
    let text = pipe(
        Command::new("ffmpeg")
            .args(["-v", "error", "-i", file, "-map", "0:v:0"])
            .args(["-frames:v", FRAMES, "-f", "framemd5", "-"]),
        data,
    )?;
    Ok(text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Some(line.rsplit_once(',')?.1.trim().to_owned()))
        .collect())
}

fn same_pictures(library: &BTreeSet<String>, disc: &BTreeSet<String>) -> bool {
    let shared = library.intersection(disc).count();
    library.len() >= FEWEST_FRAMES && shared * 10 >= library.len() * 9
}

fn same_chapters(library: &[f64], disc: &[f64]) -> bool {
    // Some have an extra one right at the start.
    let real = |times: &[f64]| -> Vec<f64> { times.iter().copied().filter(|t| *t > 1.0).collect() };
    let (library, disc) = (real(library), real(disc));
    let (Some(first), Some(first_on_disc)) = (library.first(), disc.first()) else {
        return false;
    };
    // MakeMKV leaves out a mark at the very end, can start a little earlier or later, and moves
    // chapters to the nearest full picture.
    let shift = first_on_disc - first;
    library.len() >= FEWEST_CHAPTERS
        && (disc.len() == library.len() || disc.len() == library.len() + 1)
        && shift.abs() <= 10.0
        && library
            .iter()
            .zip(&disc)
            .all(|(ours, theirs)| (ours + shift - theirs).abs() < 1.1)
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
        for disc in discs {
            let backup = backup_path(root, &disc.folder).join("BDMV");
            for title in disc.titles.iter().filter(|title| title.angle <= 1) {
                let Some(clip) = title.clips.first() else {
                    continue;
                };
                let clip = backup.join(format!("STREAM/{clip:05}.m2ts"));
                let list = title.key.split(['(', ' ']).next().unwrap_or_default();
                let chapters = fs::read(backup.join("PLAYLIST").join(list))
                    .ok()
                    .and_then(|list| playlist::chapters(&list, &title.clips))
                    .unwrap_or_default();
                let mut pictures = None;
                let mut same = Vec::new();
                for video in self.0.iter().filter(|video| video.lasts(title)) {
                    if is_episode(&video.path) {
                        if same_chapters(&video.chapters, &chapters) {
                            same.push(&video.path);
                        }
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
                        && same_pictures(theirs, ours)
                    {
                        same.push(&video.path);
                    }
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
fn choice_for(path: &str, shelf: &Shelf) -> Option<Choice> {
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
        assert!(same_pictures(&library, &set(0..240)));
        assert!(same_pictures(&library, &set(10..240)));
        assert!(!same_pictures(&library, &set(100..340)));
        // Only a logo.
        assert!(!same_pictures(&set(0..5), &set(0..240)));
    }

    #[test]
    fn chapters_must_all_match() {
        let library = [0.0, 0.000_458, 85.92, 761.01, 1287.04];
        assert!(same_chapters(&library, &[0.0, 85.919, 761.011, 1287.036]));
        // With a mark at the end, and starting five seconds later.
        assert!(same_chapters(
            &library,
            &[85.919, 761.511, 1287.036, 1377.9]
        ));
        assert!(same_chapters(&library, &[80.92, 756.01, 1282.04]));
        assert!(!same_chapters(&library, &[0.0, 85.919, 741.365, 1285.49]));
        assert!(!same_chapters(&library, &[0.0, 85.919, 761.011]));
        assert!(!same_chapters(&[0.0, 90.0], &[0.0, 90.0]));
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
