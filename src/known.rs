//! Recognizes videos that the library has already, whatever they're called there.
//!
//! Comparing files won't do, because `MakeMKV` writes a different one each time. What they show
//! stays the same, so this compares pictures from the middle. Those from the start won't do, because
//! episodes and extras can share their opening. Neither will the times of the chapters, because some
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
/// How many videos to read from the NAS at a time.
const AT_ONCE: usize = 6;
/// Enough of a video to hold a few key pictures, which are the ones stored whole. Those are much
/// quicker to read than all of them.
const MIDDLE: usize = 48_000_000;
const KEY_PICTURES: [&str; 2] = ["-skip_frame", "nokey"];
/// With fewer different pictures than this, it may only be a logo or a black screen.
const FEWEST_PICTURES: usize = 3;
/// An MKV can start this many seconds earlier or later than the title does.
const MARGIN: f64 = 12.0;
/// Where the pictures start in an MKV: the first of the clusters that hold them.
const CLUSTER: [u8; 4] = [0x1f, 0x43, 0xb6, 0x75];

/// What's known about titles, by disc and key: the file in the library that's the same video, or
/// nothing if there's another video under the name that was suggested.
pub type Known = BTreeMap<(String, String), Option<String>>;

/// Titles that a video in the library isn't, going by its pictures: disc, key and the video's path.
type RuledOut = BTreeSet<(String, String, String)>;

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

/// Fingerprints of the pictures in the middle of a video, and the seconds they're from.
struct Middle {
    pictures: BTreeSet<String>,
    from: f64,
    to: f64,
}

impl Middle {
    /// Reads it from a video in the library. Without any pictures, nothing will match it.
    fn read(nas: &Nas, kind: Library, path: &str) -> Result<Self> {
        let (start, middle) = nas.middle_of(kind.folder(), path, HEADER, MIDDLE)?;
        Self::of(start, &middle)
    }

    fn of(start: Vec<u8>, middle: &[u8]) -> Result<Self> {
        let text = pipe(
            Command::new("ffmpeg")
                .args(["-v", "error"])
                .args(KEY_PICTURES)
                .args(["-copyts", "-i", "-", "-map", "0:v:0"])
                .args(["-f", "framemd5", "-"]),
            join(start, middle),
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
                result.unwrap_or_else(|_| Err(anyhow!("couldn't compare the videos")))
            });
            results.collect::<Result<Vec<_>>>()
        })?;
        middles.extend(paths.iter().copied().zip(read));
    }
    Ok(())
}

/// Which of these videos a title on a disc is. Nothing if its pictures can't be read.
fn same_as<'a>(
    middles: &[(&'a String, &Middle)],
    backup: &Path,
    title: &Title,
) -> Result<Option<Vec<&'a String>>> {
    let from = middles.iter().map(|(_, middle)| middle.from);
    let from = (from.fold(f64::INFINITY, f64::min) - MARGIN).max(0.0);
    let to = middles.iter().map(|(_, middle)| middle.to);
    let to = to.fold(0.0, f64::max) + MARGIN;
    let stretches = if title.is_bare_clip() {
        None
    } else {
        let list = title.key.split(['(', ' ']).next().unwrap_or_default();
        let list = fs::read(backup.join("PLAYLIST").join(list)).unwrap_or_default();
        playlist::stretches(&list, &title.clips, title.seconds, (from, to))
    };
    // Without a playlist to say which times it plays, it's all of the file.
    let whole = stretches.is_none();
    let stretches = match (stretches, &title.clips[..]) {
        (Some(stretches), _) => stretches,
        (None, [clip]) => vec![(*clip, from, to - from)],
        (None, _) => return Ok(None),
    };
    let mut pictures = BTreeSet::new();
    for (clip, start, length) in stretches {
        let text = pipe(
            Command::new("ffmpeg")
                .args(["-v", "error"])
                .args(KEY_PICTURES)
                .args(["-seek_timestamp", if whole { "0" } else { "1" }])
                .args(["-ss", &format!("{start:.3}")])
                .args(["-t", &format!("{length:.3}")])
                .arg("-i")
                .arg(backup.join(format!("STREAM/{clip:05}.m2ts")))
                .args(["-map", "0:v:0", "-f", "framemd5", "-"]),
            Vec::new(),
        )?;
        pictures.append(&mut fingerprints(&text));
    }
    if pictures.is_empty() {
        return Ok(None);
    }
    let same = middles
        .iter()
        .filter(|(_, middle)| same_pictures(&middle.pictures, &pictures));
    Ok(Some(same.map(|(path, _)| *path).collect()))
}

fn fingerprints(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Some(line.rsplit_once(',')?.1.trim().to_owned()))
        .collect()
}

fn same_pictures(library: &BTreeSet<String>, disc: &BTreeSet<String>) -> bool {
    let shared = library.intersection(disc).count();
    library.len() >= FEWEST_PICTURES && shared * 10 >= library.len() * 9
}

/// The library's extras and episodes. The film itself isn't one of them.
pub struct Videos {
    all: Vec<Video>,
    ruled_out: RuledOut,
}

impl Videos {
    fn new(all: Vec<Video>) -> Self {
        Self {
            all,
            ruled_out: RuledOut::new(),
        }
    }

    pub fn read(nas: &Nas, shelf: &Shelf) -> Result<Self> {
        let paths: Vec<_> = shelf
            .files
            .iter()
            .filter(|path| is_mkv(path) && path.matches('/').count() > 1)
            .cloned()
            .collect();
        if paths.is_empty() {
            return Ok(Self::new(Vec::new()));
        }
        println!("Reading {} videos in the library", paths.len());
        let starts = nas.starts_of(shelf.library.folder(), &paths, HEADER)?;
        let videos = paths.into_iter().zip(starts);
        videos
            .map(|(path, start)| read_header(path, start))
            .collect::<Result<_>>()
            .map(Self::new)
    }

    /// Finds the titles that are in the library, going by what they show.
    pub fn find(&mut self, nas: &Nas, kind: Library, root: &Path, discs: &[Disc]) -> Result<Known> {
        let mut known = Known::new();
        let mut middles: BTreeMap<&str, Middle> = BTreeMap::new();
        for disc in discs {
            if !self.all.is_empty() {
                println!("Comparing them with {}", disc.folder);
            }
            let backup = backup_path(root, &disc.folder).join("BDMV");
            let of_a_length = self.all.iter().filter(|video| {
                let mut titles = disc.titles.iter().filter(|title| !title.clips.is_empty());
                titles.any(|title| video.lasts(title))
            });
            let of_a_length = of_a_length.map(|video| video.path.as_str()).collect();
            read_middles(&mut middles, nas, kind, &of_a_length)?;
            let titles = disc.titles.iter().filter(|title| !title.clips.is_empty());
            for title in titles.filter(|title| title.angle <= 1) {
                let alike = self.all.iter().filter(|video| video.lasts(title));
                let alike: Vec<_> = alike
                    .filter_map(|video| Some((&video.path, middles.get(video.path.as_str())?)))
                    .filter(|(_, middle)| !middle.pictures.is_empty())
                    .collect();
                if alike.is_empty() {
                    continue;
                }
                let Some(same) = same_as(&alike, &backup, title)? else {
                    continue;
                };
                for (path, middle) in alike {
                    if middle.pictures.len() >= FEWEST_PICTURES && !same.contains(&path) {
                        let at = (disc.folder.clone(), title.key.clone(), path.clone());
                        self.ruled_out.insert(at);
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
        let by_pictures = known.clone();
        follow_copies(known, discs, suggestions);
        for (disc, suggested) in discs.iter().zip(&suggestions.titles) {
            let season = disc.name.season;
            // Then a name alone can't say which season's extra it is.
            let too_vague = place.library == Library::Shows && season.is_none();
            // The pictures say which title these are, so a name or runtime can't give them to another.
            let taken: BTreeSet<_> = by_pictures
                .iter()
                .filter(|((folder, _), _)| *folder == disc.folder)
                .filter_map(|(_, path)| path.as_ref())
                .collect();
            for (title, suggestion) in disc.titles.iter().zip(suggested) {
                let choice = perhaps(&suggestion.choice);
                let at = (disc.folder.clone(), title.key.clone());
                let (Choice::Extra { name, .. }, false) = (choice, known.contains_key(&at)) else {
                    continue;
                };
                let path = destination(place, season, choice, "mkv").unwrap_or_default();
                let alike = self.all.iter().filter(|video| {
                    let in_season = season
                        .is_none_or(|season| video.path.contains(&format!("/Season {season:02}/")));
                    in_season && same_name(&video.path, name)
                });
                let (ruled_out, alike): (Vec<_>, Vec<_>) = alike.partition(|video| {
                    let at = (disc.folder.clone(), title.key.clone(), video.path.clone());
                    taken.contains(&video.path) || self.ruled_out.contains(&at)
                });
                let same = alike
                    .into_iter()
                    .filter(|_| !too_vague)
                    .filter(|video| video.seconds.is_none() || video.lasts(title))
                    .max_by_key(|video| video.path == path);
                if let Some(video) = same {
                    known.insert(at, Some(video.path.clone()));
                } else if !ruled_out.is_empty() || !too_vague && place.has(&path) {
                    known.insert(at, None);
                }
            }
        }
    }
}

/// The library may have a copy from another disc, such as the Blu-ray's instead of the 4K one. Their
/// pictures differ, but it's the same extra.
fn follow_copies(known: &mut Known, discs: &[Disc], suggestions: &Suggestions) {
    for (disc, suggested) in discs.iter().zip(&suggestions.titles) {
        for (title, suggestion) in disc.titles.iter().zip(suggested) {
            let at = (disc.folder.clone(), title.key.clone());
            let (Some((disc, title)), Some(Some(path))) = (suggestion.copy_of, known.get(&at))
            else {
                continue;
            };
            let original = (
                discs[disc].folder.clone(),
                discs[disc].titles[title].key.clone(),
            );
            let path = path.clone();
            known.entry(original).or_insert(Some(path));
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

/// What a title is, or might be.
fn perhaps(choice: &Choice) -> &Choice {
    match choice {
        Choice::Undecided(Some(choice)) => choice,
        choice => choice,
    }
}

fn same_name(path: &str, name: &str) -> bool {
    plain(stem(path)) == plain(name)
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
    let found: BTreeSet<_> = known.values().flatten().collect();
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
                    if let Choice::Extra { name, .. } = perhaps(&suggestion.choice)
                        && found.iter().any(|path| same_name(path, name))
                    {
                        // Its runtime fits, but the pictures say that another title is the one.
                        suggestion.choice = Choice::Undecided(None);
                        continue;
                    }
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
#[path = "../tests/common/video.rs"]
#[cfg(target_os = "macos")]
mod video;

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
        assert!(!same_pictures(&set(0..2), &set(0..240)));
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

    /// Only on macOS, like the program itself, so that Linux can do without ffmpeg.
    #[cfg(target_os = "macos")]
    #[test]
    fn ffmpeg_reads_the_middle_wherever_it_starts() {
        let folder = tempfile::tempdir().unwrap();
        let (stream, mkv) = (folder.path().join("1.m2ts"), folder.path().join("1.mkv"));
        video::on_disc(&stream, 1);
        video::rip(&stream, &mkv);
        let mkv = fs::read(mkv).unwrap();
        let start = &mkv[..HEADER];
        for at in (HEADER..mkv.len() - 4_000_000).step_by(9_999_991) {
            let middle = Middle::of(start.to_vec(), &mkv[at..at + 4_000_000]).unwrap();
            assert!(middle.pictures.len() >= FEWEST_PICTURES, "from {at}");
            assert!(middle.from > 0.0 && middle.from <= middle.to, "from {at}");
        }
        // The end of a cluster can look like 100 MB of padding to skip, as in one real episode.
        let mut middle = vec![0xec, 0x01, 0, 0, 0, 0x05, 0xf5, 0xe1, 0x00];
        middle.extend(&mkv[mkv.len() / 2..][..4_000_000]);
        let middle = Middle::of(start.to_vec(), &middle).unwrap();
        assert!(middle.pictures.len() >= FEWEST_PICTURES);
    }

    #[test]
    fn a_copy_from_another_disc_is_the_same_extra() {
        let disc = |folder: &str, key: &str, seconds: u32, bytes: u64| Disc {
            folder: folder.to_owned(),
            name: crate::disc::DiscName::parse(folder).unwrap(),
            titles: vec![Title {
                index: 0,
                key: key.to_owned(),
                angle: 1,
                seconds,
                bytes,
                chapters: 0,
                clips: vec![1],
            }],
        };
        let discs = [
            disc("Film (2014) [UHD]", "00059.m2ts", 121, 672_000_000),
            disc("Film (2014) [BD]", "00010.m2ts", 120, 155_000_000),
        ];
        let path = "Film (2014) [tmdbid-9]/trailers/Teaser.mkv".to_owned();
        let shelf = Shelf {
            library: Library::Movies,
            folder: "Film (2014) [tmdbid-9]".to_owned(),
            files: [path.clone()].into(),
        };
        let listed = crate::extras::parse("\"Teaser\" trailer (2:00)");
        let mut suggestions = crate::suggest::suggest(&discs, &shelf, &Known::new(), &listed);
        // The library has the Blu-ray's, so the pictures don't match those of the 4K disc.
        let at = |disc: usize| {
            (
                discs[disc].folder.clone(),
                discs[disc].titles[0].key.clone(),
            )
        };
        let mut videos = Videos::new(vec![Video {
            path: path.clone(),
            seconds: Some(120.1),
        }]);
        videos.ruled_out.insert((at(0).0, at(0).1, path.clone()));
        let mut known = Known::from([(at(1), Some(path.clone()))]);
        videos.find_by_name(&mut known, &shelf, &discs, &suggestions);
        assert_eq!(known.get(&at(0)), Some(&Some(path)));
        apply(&known, &shelf, &discs, &mut suggestions);
        let choices = suggestions
            .titles
            .iter()
            .map(|disc| disc[0].choice.to_string());
        assert_eq!(choices.collect::<Vec<_>>(), ["trailers/Teaser", "skip"]);
    }

    #[test]
    fn a_menu_as_long_as_an_extra_doesnt_take_its_place() {
        let title = |key: &str, seconds: u32, clips: &[u32]| Title {
            index: 0,
            key: key.to_owned(),
            angle: 1,
            seconds,
            bytes: 100_000_000,
            chapters: 0,
            clips: clips.to_vec(),
        };
        let folder = "Film (1997) [BD]";
        let discs = [Disc {
            folder: folder.to_owned(),
            name: crate::disc::DiscName::parse(folder).unwrap(),
            // The first repeats its last clip dozens of times, so its pictures can't be placed.
            titles: vec![
                title("00834.mpls", 70, &[374, 364, 365]),
                title("00029.m2ts", 71, &[29]),
            ],
        }];
        let path = "Film (1997) [tmdbid-9]/deleted scenes/The Cabin.mkv".to_owned();
        let shelf = Shelf {
            library: Library::Movies,
            folder: "Film (1997) [tmdbid-9]".to_owned(),
            files: [path.clone()].into(),
        };
        let listed = crate::extras::parse("Deleted Scenes:\n- \"The Cabin\" (1:11)");
        let mut suggestions = crate::suggest::suggest(&discs, &shelf, &Known::new(), &listed);
        // As if the list's runtime fits the menu best.
        let cabin: Choice = "deleted scenes/The Cabin".parse().unwrap();
        suggestions.titles[0][0].choice = Choice::Undecided(Some(Box::new(cabin)));
        let videos = Videos::new(vec![Video {
            path: path.clone(),
            seconds: Some(71.4),
        }]);
        let mut known = Known::from([(
            (folder.to_owned(), "00029.m2ts".to_owned()),
            Some(path.clone()),
        )]);
        videos.find_by_name(&mut known, &shelf, &discs, &suggestions);
        suggestions.titles[0][1].choice = Choice::Undecided(None);
        apply(&known, &shelf, &discs, &mut suggestions);
        let choices = suggestions.titles[0]
            .iter()
            .map(|suggestion| suggestion.choice.to_string());
        let choices: Vec<_> = choices.collect();
        assert_eq!(choices, ["?", "deleted scenes/The Cabin"]);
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
