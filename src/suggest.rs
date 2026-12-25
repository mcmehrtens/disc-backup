//! Works out what each title on the discs probably is.
//!
//! The discs decide what exists; the pasted list only offers names. Anything that isn't clear
//! is left as `?` for a person to settle.

use std::collections::{BTreeMap, BTreeSet};

use crate::choice::{Choice, FilmAs};
use crate::disc::{self, DiscName, Format, iso_name};
use crate::extras::Extra;
use crate::known::{self, Known};
use crate::library::{Shelf, destination};
use crate::makemkv::{Title, clock};

/// Films are at least this long, and shorter titles are never taken for one.
const FILM_SECONDS: u32 = 40 * 60;
/// Unlisted titles shorter than this are logos, warnings and menus far more often than extras.
const SHORT_SECONDS: u32 = 60;
/// Video below this many bytes a second is a still picture or a menu. The lowest among about 900
/// real films, episodes and extras is 288,000.
const STILL_BYTES: u64 = 200_000;
/// Runtimes on the list are often a second or so off.
const CLOSE_SECONDS: u32 = 2;
/// Past `CLOSE_SECONDS` but within this, a listed extra is worth mentioning.
const NEAR_SECONDS: u32 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Library {
    Movies,
    Shows,
}

#[derive(Clone, Debug)]
pub struct Disc {
    /// The backup folder's name.
    pub folder: String,
    pub name: DiscName,
    pub titles: Vec<Title>,
}

impl Disc {
    /// The name of its ISO in the backup folder.
    pub fn iso(&self) -> String {
        match self.name.format {
            Some(format) => iso_name(&self.folder, format),
            None => format!("{}.iso", self.folder),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub choice: Choice,
    pub notes: Vec<String>,
    /// Unlikely to be wanted, so it's listed out of the way.
    pub minor: bool,
    /// The title on another disc that this is a copy of, maybe in another quality.
    pub copy_of: Option<At>,
}

impl Suggestion {
    fn new(choice: Choice, note: impl Into<String>) -> Self {
        Self {
            choice,
            notes: vec![note.into()],
            minor: false,
            copy_of: None,
        }
    }

    fn minor(note: impl Into<String>) -> Self {
        Self {
            minor: true,
            ..Self::new(Choice::Skip, note)
        }
    }
}

pub struct Suggestions {
    /// One per title, in the order of the discs and their titles.
    pub titles: Vec<Vec<Suggestion>>,
    /// Extras on the list that weren't matched with anything.
    pub unmatched: Vec<Extra>,
}

/// Where a title sits: disc number, then title number.
pub type At = (usize, usize);

/// An episode on a disc, and which one it is if the library has it: its season, and its first and
/// last number.
type Episode<'a> = (At, &'a Title, Option<(u32, u32, u32)>);

/// Orders the discs: best format first for a film, and extras last.
pub fn sort_discs(discs: &mut [Disc], library: Library) {
    discs.sort_by_key(|disc| {
        let name = &disc.name;
        let film_first = (library == Library::Movies).then_some(name.format);
        (
            name.season,
            name.is_bonus(),
            film_first,
            name.detail.clone(),
            name.number,
            name.format,
            disc.folder.clone(),
        )
    });
}

/// Plays one clip over and over, as menus do.
fn is_loop(title: &Title) -> bool {
    let mut counts: BTreeMap<u32, u32> = BTreeMap::new();
    title.clips.iter().any(|&clip| {
        let count = counts.entry(clip).or_default();
        *count += 1;
        *count > 2
    })
}

fn clip_set(title: &Title) -> BTreeSet<u32> {
    title.clips.iter().copied().collect()
}

fn is_still(title: &Title) -> bool {
    title.bytes < u64::from(title.seconds) * STILL_BYTES
}

/// Whether two titles show the same thing. One may have a logo of a split second added.
fn same_video(a: &Title, b: &Title) -> bool {
    let (a_clips, b_clips) = (clip_set(a), clip_set(b));
    !a_clips.is_empty()
        && !b_clips.is_empty()
        && (a.clips == b.clips
            || a.angle == b.angle
                && a.seconds.abs_diff(b.seconds) <= 1
                && (a_clips.is_subset(&b_clips) || b_clips.is_subset(&a_clips)))
}

/// Strings together other titles that can also be played one by one.
fn is_play_all(title: &Title, titles: &[Title]) -> bool {
    let clips = clip_set(title);
    let parts: Vec<_> = titles
        .iter()
        .filter(|part| !part.is_bare_clip() && !part.clips.is_empty() && part.angle == 1)
        .filter(|part| {
            let part = clip_set(part);
            part.len() < clips.len() && part.is_subset(&clips)
        })
        .collect();
    let covered: u32 = parts.iter().map(|part| part.seconds).sum();
    parts.len() >= 2 && covered.saturating_mul(5) >= title.seconds.saturating_mul(4)
}

/// Strings together video files that are on the list as extras of their own.
fn strings_extras_together(title: &Title, titles: &[Title], listed: &[Extra]) -> bool {
    let clips = clip_set(title);
    let pieces = titles.iter().filter(|piece| {
        piece.is_bare_clip()
            && piece.seconds >= SHORT_SECONDS
            && clip_set(piece).is_subset(&clips)
            && listed
                .iter()
                .any(|extra| extra.seconds.abs_diff(piece.seconds) <= CLOSE_SECONDS)
    });
    pieces.count() >= 2
}

/// Whether two film-length titles are different versions, rather than the same one with, say,
/// other credits.
fn differs(a: &Title, b: &Title) -> bool {
    let (a_clips, b_clips) = (clip_set(a), clip_set(b));
    let shared = a_clips.intersection(&b_clips).count();
    let fewer = a_clips.len().min(b_clips.len());
    a.seconds.abs_diff(b.seconds) > 60 || shared * 2 < fewer
}

/// How Jellyfin labels the ordinary version when a film has several.
fn resolution(format: Option<Format>) -> &'static str {
    match format {
        Some(Format::Uhd) => "2160p",
        Some(Format::Bd) | None => "1080p",
        Some(Format::Dvd) => "480p",
    }
}

/// Whether Infuse, which starts the longest title on a disc, would play this one.
///
/// It ignores menu loops, and doesn't remember when another title was picked by hand.
pub fn plays_by_default(title: &Title, titles: &[Title]) -> Result<(), String> {
    let clips = clip_set(title);
    let rival = titles
        .iter()
        .filter(|other| other.index != title.index && !is_loop(other))
        // Another angle, or the same video listed twice.
        .filter(|other| other.clips.is_empty() || clip_set(other) != clips)
        .filter(|other| other.key.split(" angle").next() != title.key.split(" angle").next())
        .max_by_key(|other| other.seconds);
    match rival {
        // Runtimes are cut to whole seconds, so 1 second apart may really be a tie.
        Some(rival) if rival.seconds + 1 >= title.seconds => Err(format!(
            "Infuse would probably play {} instead, which is {} long",
            rival.key,
            clock(rival.seconds)
        )),
        _ => Ok(()),
    }
}

/// How a title compares with the list.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Match {
    Sure(usize),
    /// Several could be it.
    Check(Vec<usize>),
    /// Nothing matches; this is the closest one left.
    Near(usize),
    None,
}

/// Pairs runtimes from the disc with runtimes from the list, only where one answer fits.
fn match_runtimes(titles: &[u32], listed: &[u32]) -> Vec<Match> {
    let gap = |t: usize, l: usize| titles[t].abs_diff(listed[l]);
    let only = |mut found: Vec<usize>| (found.len() == 1).then(|| found.remove(0));
    let close_listed = |t: usize, within: u32| -> Vec<usize> {
        (0..listed.len()).filter(|&l| gap(t, l) <= within).collect()
    };
    let close_titles = |l: usize, within: u32| -> Vec<usize> {
        (0..titles.len()).filter(|&t| gap(t, l) <= within).collect()
    };

    // Pairs that agree to the second, with no one else in the running.
    let exact: BTreeMap<usize, usize> = (0..titles.len())
        .filter_map(|t| {
            let l = only(close_listed(t, 0))?;
            only(close_titles(l, 0)).map(|_| (t, l))
        })
        .collect();
    let exact_listed: BTreeSet<usize> = exact.values().copied().collect();
    // An exact pair can still be a coincidence if a neighbor has no exact partner of its own.
    let mut sure: BTreeMap<usize, usize> = exact
        .iter()
        .filter(|&(&t, &l)| {
            close_titles(l, CLOSE_SECONDS)
                .iter()
                .all(|t| exact.contains_key(t))
                && close_listed(t, CLOSE_SECONDS)
                    .iter()
                    .all(|l| exact_listed.contains(l))
        })
        .map(|(&t, &l)| (t, l))
        .collect();
    let taken: BTreeSet<usize> = sure.values().copied().collect();
    let close: Vec<(usize, usize)> = (0..titles.len())
        .filter(|t| !sure.contains_key(t))
        .filter_map(|t| {
            let mut left = close_listed(t, CLOSE_SECONDS);
            left.retain(|l| !taken.contains(l));
            let l = only(left)?;
            let mut rivals = close_titles(l, CLOSE_SECONDS);
            rivals.retain(|t| !sure.contains_key(t));
            only(rivals).map(|t| (t, l))
        })
        .collect();
    sure.extend(close);

    let taken: BTreeSet<usize> = sure.values().copied().collect();
    (0..titles.len())
        .map(|t| {
            if let Some(&l) = sure.get(&t) {
                return Match::Sure(l);
            }
            let mut maybe = close_listed(t, CLOSE_SECONDS);
            maybe.retain(|l| !taken.contains(l));
            if !maybe.is_empty() {
                return Match::Check(maybe);
            }
            (0..listed.len())
                .filter(|&l| !taken.contains(&l) && gap(t, l) <= NEAR_SECONDS)
                .min_by_key(|&l| gap(t, l))
                .map_or(Match::None, Match::Near)
        })
        .collect()
}

struct Work<'a> {
    discs: &'a [Disc],
    done: BTreeMap<At, Suggestion>,
}

impl<'a> Work<'a> {
    fn all(&self) -> impl Iterator<Item = (At, &'a Title)> + use<'a> {
        self.discs.iter().enumerate().flat_map(|(d, disc)| {
            disc.titles
                .iter()
                .enumerate()
                .map(move |(t, title)| ((d, t), title))
        })
    }

    fn open(&self) -> Vec<(At, &'a Title)> {
        self.all()
            .filter(|(at, _)| !self.done.contains_key(at))
            .collect()
    }

    /// Repeats within a disc: menu loops, other angles, and the same video listed twice.
    fn repeats(&mut self) {
        for (d, disc) in self.discs.iter().enumerate() {
            for (t, title) in disc.titles.iter().enumerate() {
                // Playlists before bare clips, and whole ones before parts of a split one.
                let rank =
                    |t: usize, title: &Title| (title.is_bare_clip(), title.key.contains('('), t);
                let same = disc.titles.iter().enumerate().find(|&(o, other)| {
                    rank(o, other) < rank(t, title) && !is_loop(other) && same_video(title, other)
                });
                let suggestion = if is_loop(title) {
                    Suggestion::minor("Repeats the same video, so it's a menu")
                } else if title.angle > 1 {
                    Suggestion::minor("The same again with a different angle or language on screen")
                } else if let Some((_, same)) = same {
                    Suggestion::minor(format!("The same video as {}", same.key))
                } else {
                    continue;
                };
                self.done.insert((d, t), suggestion);
            }
        }
    }

    /// The film on the best disc of each edition. Other discs may have it again.
    fn films(&mut self, listed: &[Extra]) {
        let mut editions: BTreeMap<Option<&str>, u32> = BTreeMap::new();
        let labelled = self
            .discs
            .iter()
            .any(|disc| !disc.name.is_bonus() && disc.name.edition().is_some());
        let mut lengths = Vec::new();
        for (d, disc) in self.discs.iter().enumerate() {
            let edition = disc.name.edition();
            if disc.name.is_bonus() || editions.contains_key(&edition) {
                continue;
            }
            let mut candidates: Vec<_> = self
                .open()
                .into_iter()
                .filter(|&((on, _), title)| {
                    on == d && title.seconds >= FILM_SECONDS && !is_play_all(title, &disc.titles)
                })
                .collect();
            // A long extra can be larger than the film, but then it's on the list.
            let is_listed = |title: &Title| {
                let close = |extra: &Extra| extra.seconds.abs_diff(title.seconds) <= CLOSE_SECONDS;
                listed.iter().any(close)
            };
            if candidates.iter().any(|(_, title)| !is_listed(title)) {
                candidates.retain(|(_, title)| !is_listed(title));
            }
            let Some(&(at, film)) = candidates.iter().max_by_key(|(_, title)| title.bytes) else {
                continue;
            };
            editions.insert(edition, film.seconds);
            lengths.push(film.seconds);
            let label = match edition {
                Some(edition) => Some(edition.to_owned()),
                None if labelled => Some(resolution(disc.name.format).to_owned()),
                None => None,
            };
            let mut suggestion = Suggestion::new(
                Choice::Film {
                    way: FilmAs::Auto,
                    label,
                },
                match plays_by_default(film, &disc.titles) {
                    Ok(()) => "Will play straight from the ISO".to_owned(),
                    Err(why) => format!("Will be ripped to an MKV: {why}"),
                },
            );
            let others = candidates.iter().filter(|(other, title)| {
                *other != at && !title.is_bare_clip() && title.bytes.saturating_mul(2) >= film.bytes
            });
            for (_, other) in others {
                suggestion.notes.push(format!(
                    "Check: {} is film-length too ({}), so make sure this is the right one",
                    other.key,
                    clock(other.seconds)
                ));
                if differs(film, other) && !matches!(suggestion.choice, Choice::Undecided(_)) {
                    suggestion.choice = Choice::Undecided(Some(Box::new(suggestion.choice)));
                }
            }
            self.done.insert(at, suggestion);
        }
        for (at, title) in self.open() {
            let again = |&length: &u32| title.seconds.abs_diff(length) <= 180;
            let has_film = |((d, _), s): (&At, &Suggestion)| *d == at.0 && s.choice.is_film();
            if title.seconds >= FILM_SECONDS
                && lengths.iter().any(again)
                && !self.done.iter().any(has_film)
            {
                self.done.insert(
                    at,
                    Suggestion::new(Choice::Skip, "The film again, on another disc"),
                );
            }
        }
    }

    /// Sorts episodes the way they're meant to be watched.
    fn in_playing_order(&self, candidates: &mut [(At, &Title)]) {
        // Playlists are nearly always numbered in order, but the parts of a split one say nothing
        // about where they go. Their video files do, if those are in order for all the others.
        let clips_in_order: Vec<bool> = (0..self.discs.len())
            .map(|disc| {
                let mut whole: Vec<_> = candidates
                    .iter()
                    .filter(|((d, _), title)| *d == disc && !title.key.contains('('))
                    .map(|(_, title)| (title.key.as_str(), title.clips.first()))
                    .collect();
                whole.sort_unstable();
                whole.is_sorted_by_key(|(_, clip)| *clip)
            })
            .collect();
        // Best of all is a playlist that plays all of them, because it has to do so in order.
        let play_all: Vec<Option<&Title>> = (0..self.discs.len())
            .map(|disc| {
                let titles = &self.discs[disc].titles;
                titles.iter().find(|all| {
                    is_play_all(all, titles)
                        && candidates
                            .iter()
                            .filter(|((d, _), _)| *d == disc)
                            .all(|(_, title)| {
                                title.clips.first().is_some_and(|c| all.clips.contains(c))
                            })
                })
            })
            .collect();
        candidates.sort_by_key(|&((d, _), title)| {
            let first = title.clips.first().copied();
            let turn = play_all[d].and_then(|all| {
                let turn = all.clips.iter().position(|clip| Some(*clip) == first)?;
                u32::try_from(turn).ok()
            });
            let clip = first.filter(|_| clips_in_order[d]);
            (d, turn, clip, title.key.clone())
        });
    }

    /// Numbers the episodes in disc order. The ones that the library has say where the others on
    /// their disc belong. Without any, they go on from the last one in the library.
    fn episodes(&mut self, library: &Shelf, known: &Known, listed: &[Extra]) {
        let discs = self.discs;
        let in_library = |(d, _): At, title: &Title| {
            let path = known.get(&(discs[d].folder.clone(), title.key.clone()))?;
            match known::choice_for(path.as_ref()?, library)? {
                Choice::Episode {
                    season,
                    first,
                    last,
                } => Some((season, first, last)),
                _ => None,
            }
        };
        let is_episode_like = |((d, _), title): &(At, &Title)| {
            !title.is_bare_clip()
                && title.seconds >= 10 * 60
                && !is_play_all(title, &self.discs[*d].titles)
                && !strings_extras_together(title, &self.discs[*d].titles, listed)
                && !self.discs[..*d]
                    .iter()
                    .any(|disc| disc.name.is_sibling_of(&self.discs[*d].name))
        };
        let mut candidates = self.open();
        candidates.retain(is_episode_like);
        let mut lengths: Vec<_> = candidates.iter().map(|(_, title)| title.seconds).collect();
        lengths.sort_unstable();
        let Some(&typical) = lengths.get(lengths.len() / 2) else {
            return;
        };
        candidates.retain(|&(at, title)| {
            // A pilot can run long; a bonus documentary usually runs short.
            let usual = title.seconds * 10 >= typical * 7 && title.seconds * 10 <= typical * 21;
            usual || in_library(at, title).is_some()
        });
        self.in_playing_order(&mut candidates);
        // How much runtimes usually vary: seconds for a cartoon, minutes for some dramas.
        let mut gaps: Vec<_> = candidates
            .iter()
            .map(|(_, title)| title.seconds.abs_diff(typical))
            .collect();
        gaps.sort_unstable();
        let usual_gap = gaps.get(gaps.len() / 2).copied().unwrap_or_default();
        let shortest = typical.saturating_sub((usual_gap * 6).max(typical / 10));

        let mut episodes = Vec::new();
        for (at, title) in candidates {
            let there = in_library(at, title);
            let strung_together = title.clips.len() >= 4 && title.seconds * 10 >= typical * 13;
            if there.is_none() && (title.seconds < shortest || strung_together) {
                // Counting it as an episode would throw off all the numbers after it.
                self.done.insert(
                    at,
                    Suggestion::new(
                        Choice::Undecided(None),
                        format!(
                            "Check: most episodes are about {}, so this is probably an extra. If \
                             it's an episode, the ones after it need new numbers",
                            clock(typical)
                        ),
                    ),
                );
                continue;
            }
            episodes.push((at, title, there));
        }
        self.number(library, &episodes, typical);
    }

    fn number(&mut self, library: &Shelf, episodes: &[Episode], typical: u32) {
        let next = |season| library.next_episode(season);
        // Without a season in the disc's name it's the first, unless the library has only others.
        let unclear = next(1) <= 1 && (2..100).any(|season| next(season) > 1);
        let mut counters: BTreeMap<u32, u32> = BTreeMap::new();
        for on_disc in episodes.chunk_by(|(a, ..), (b, ..)| a.0 == b.0) {
            let name = &self.discs[on_disc[0].0.0].name;
            let anchor = on_disc
                .iter()
                .enumerate()
                .find_map(|(place, (_, _, there))| Some((place, (*there)?)));
            let (mut season, mut number) = if let Some((place, (season, first, _))) = anchor {
                let before = u32::try_from(place).unwrap_or(u32::MAX);
                // If there aren't enough numbers before it, it won't add up below.
                (
                    season,
                    first
                        .checked_sub(before)
                        .filter(|n| *n > 0)
                        .unwrap_or(first),
                )
            } else {
                let from_start = name.number == Some(1)
                    && name.detail.as_deref().is_none_or(disc::is_only_a_book);
                let season = name.season.unwrap_or(1);
                let counter = counters.get(&season).copied();
                let first = if from_start { 1 } else { next(season) };
                (season, counter.unwrap_or(first))
            };
            // Those since the last one that the library has.
            let mut since: Vec<At> = Vec::new();
            for &(at, title, there) in on_disc {
                let (first, last) =
                    there.map_or((number, number), |(_, first, last)| (first, last));
                if let Some((there, ..)) = there {
                    if (there, first) != (season, number) {
                        for at in since.drain(..) {
                            let note = "Check: the library has the episodes around it, but they \
                                        leave no number for this one";
                            self.done
                                .insert(at, Suggestion::new(Choice::Undecided(None), note));
                        }
                    }
                    since.clear();
                    season = there;
                } else {
                    since.push(at);
                }
                number = last + 1;
                let choice = Choice::Episode {
                    season,
                    first,
                    last,
                };
                let mut suggestion = Suggestion {
                    choice: choice.clone(),
                    notes: Vec::new(),
                    minor: false,
                    copy_of: None,
                };
                let has_number = destination(library, None, &choice, "mkv")
                    .is_some_and(|path| library.has(&path));
                if there.is_some() {
                } else if anchor.is_none() && name.season.is_none() && unclear {
                    suggestion.choice = Choice::Undecided(None);
                    suggestion.notes.push(
                        "Check: the disc's name doesn't say which season this is, as in S02 Disc 01"
                            .to_owned(),
                    );
                } else if has_number && name.format != Some(Format::Dvd) {
                    // DVDs can't be compared with the library, so there it's no surprise.
                    suggestion.choice = Choice::Undecided(Some(Box::new(choice)));
                    suggestion.notes.push(
                        "Check: the library has an episode with this number, but it looks different"
                            .to_owned(),
                    );
                }
                if there.is_none() && title.seconds * 10 >= typical * 17 {
                    suggestion.notes.push(
                        "Check: twice the usual length, so it may be two episodes".to_owned(),
                    );
                }
                self.done.insert(at, suggestion);
            }
            counters.insert(season, number);
        }
    }

    /// Copies of what's on an earlier disc: a set's Blu-ray repeats most of its 4K disc.
    fn copies(&mut self, listed: &[Extra]) {
        let mut used: BTreeSet<At> = BTreeSet::new();
        let open = self.open();
        // The one listed extra that a title can be, if no other on its disc could be it.
        let listed_as = |disc: usize, title: &Title| {
            let close = |a: u32, b: u32| a.abs_diff(b) <= CLOSE_SECONDS;
            let mut fits = (0..listed.len()).filter(|&l| close(listed[l].seconds, title.seconds));
            let only = fits.next().filter(|_| fits.next().is_none())?;
            let rivals = open
                .iter()
                .filter(|((d, _), rival)| *d == disc && close(listed[only].seconds, rival.seconds));
            (rivals.count() == 1).then_some(only)
        };
        // Songs and trailers can share their length and size down to the byte, so those only prove
        // a copy if nothing else on either disc looks the same.
        let stands_out = |disc: usize, title: &Title| {
            let alike = |other: &&Title| title.seconds.abs_diff(other.seconds) <= 1;
            let titles = self.discs[disc].titles.iter();
            titles
                .filter(alike)
                .filter(|other| !same_video(title, other))
                .count()
                <= usize::from(title.clips.is_empty())
        };
        for &(at, title) in &open {
            if title.seconds < SHORT_SECONDS {
                continue;
            }
            let alike = |other: &Title| title.seconds.abs_diff(other.seconds) <= 1;
            // With two listed extras of this length, an earlier disc that has only one title like
            // it can't have both, so this may be the other one.
            let fits = listed
                .iter()
                .filter(|extra| extra.seconds.abs_diff(title.seconds) <= CLOSE_SECONDS)
                .count();
            let has_all = |disc: usize| {
                let titles = self.discs[disc].titles.iter();
                titles.filter(|other| alike(other)).count() >= fits
            };
            let copy = self.all().find(|&(earlier, other)| {
                earlier.0 < at.0
                    && !used.contains(&earlier)
                    && !self.done.get(&earlier).is_some_and(|s| s.minor)
                    && if self.discs[at.0]
                        .name
                        .is_sibling_of(&self.discs[earlier.0].name)
                    {
                        let same_size = title.bytes.abs_diff(other.bytes) <= title.bytes / 100
                            && stands_out(at.0, title)
                            && stands_out(earlier.0, other);
                        alike(other) && !is_still(other) && (same_size || has_all(earlier.0))
                    } else {
                        title.seconds.abs_diff(other.seconds) <= 1
                            && (title.bytes.abs_diff(other.bytes) <= title.bytes / 1000
                                && stands_out(at.0, title)
                                && stands_out(earlier.0, other)
                                || listed_as(at.0, title).is_some_and(|extra| {
                                    listed_as(earlier.0, other) == Some(extra)
                                }))
                    }
            });
            if let Some((earlier, other)) = copy {
                used.insert(earlier);
                let note = format!("Also on {}: {}", self.discs[earlier.0].folder, other.key);
                let copy = Suggestion {
                    copy_of: Some(earlier),
                    ..Suggestion::new(Choice::Skip, note)
                };
                self.done.insert(at, copy);
            }
        }
    }

    /// Names what's left from the list, and returns the listed extras nobody claimed.
    fn extras(&mut self, listed: &[Extra]) -> Vec<Extra> {
        // Pieces of the film or an episode aren't extras.
        for (at, title) in self.open() {
            let whole = self.done.iter().find_map(|(&(d, t), s)| {
                let whole = &self.discs[d].titles[t];
                let main = s.choice.is_film() || matches!(s.choice, Choice::Episode { .. });
                (d == at.0
                    && main
                    && title.is_bare_clip()
                    && clip_set(title).is_subset(&clip_set(whole)))
                .then(|| whole.key.clone())
            });
            if let Some(whole) = whole {
                self.done
                    .insert(at, Suggestion::minor(format!("A piece of {whole}")));
            }
        }

        let open = self.open();
        let runtimes: Vec<_> = open.iter().map(|(_, title)| title.seconds).collect();
        let list_runtimes: Vec<_> = listed.iter().map(|extra| extra.seconds).collect();
        let matches = match_runtimes(&runtimes, &list_runtimes);
        let mut claimed = BTreeSet::new();
        let mut named: BTreeSet<At> = BTreeSet::new();
        for (&(at, title), found) in open.iter().zip(&matches) {
            if let Match::Sure(l) = *found {
                let extra = &listed[l];
                claimed.insert(l);
                named.insert(at);
                let mut suggestion = Suggestion {
                    choice: extra.into(),
                    notes: Vec::new(),
                    minor: false,
                    copy_of: None,
                };
                if extra.seconds != title.seconds {
                    suggestion
                        .notes
                        .push(format!("The list says {}", clock(extra.seconds)));
                }
                self.done.insert(at, suggestion);
            }
        }
        for (&(at, title), found) in open.iter().zip(&matches) {
            if !named.contains(&at) {
                let suggestion = self.unnamed(at, title, found, listed, &named);
                self.done.insert(at, suggestion);
            }
        }
        listed
            .iter()
            .enumerate()
            .filter(|(l, _)| !claimed.contains(l))
            .map(|(_, extra)| extra.clone())
            .collect()
    }

    /// What to say about a title that has no sure match on the list.
    fn unnamed(
        &self,
        at: At,
        title: &Title,
        found: &Match,
        listed: &[Extra],
        named: &BTreeSet<At>,
    ) -> Suggestion {
        let titles = &self.discs[at.0].titles;
        if let Match::Check(maybe) = found {
            let could_be: Vec<_> = maybe
                .iter()
                .map(|&l| format!("{} ({})", listed[l], clock(listed[l].seconds)))
                .collect();
            let suggestion = match maybe[..] {
                [only] => Some(Box::new((&listed[only]).into())),
                _ => None,
            };
            let note = if maybe.len() == 1 {
                format!(
                    "Check: could be {}, but so could another title",
                    could_be[0]
                )
            } else {
                format!("Check: could be any of {}", could_be.join(", "))
            };
            return Suggestion::new(Choice::Undecided(suggestion), note);
        }
        if is_play_all(title, titles) {
            return Suggestion::new(
                Choice::Skip,
                "Plays other titles on this list one after another",
            );
        }
        let clips = clip_set(title);
        let whole = titles.iter().find(|other| {
            title.is_bare_clip() && !other.is_bare_clip() && clips.is_subset(&clip_set(other))
        });
        if let Some(whole) = whole {
            return Suggestion::minor(format!("A piece of {}", whole.key));
        }
        if title.seconds < SHORT_SECONDS {
            return Suggestion::minor("Under a minute, and not on the list");
        }
        if *found == Match::None && is_still(title) {
            return Suggestion::minor("A still picture, going by its size");
        }
        let pieces: Vec<_> = titles
            .iter()
            .enumerate()
            .filter(|(_, piece)| piece.is_bare_clip() && clip_set(piece).is_subset(&clips))
            .collect();
        if pieces.len() > 1 {
            let named_pieces = pieces
                .iter()
                .filter(|(t, _)| named.contains(&(at.0, *t)))
                .count();
            let named_all = pieces
                .iter()
                .all(|(t, piece)| piece.seconds < SHORT_SECONDS || named.contains(&(at.0, *t)));
            if named_pieces > 0 && named_all {
                return Suggestion::new(Choice::Skip, "Plays pieces that are named separately");
            }
        }
        let mut suggestion = Suggestion {
            choice: Choice::Undecided(None),
            notes: Vec::new(),
            minor: false,
            copy_of: None,
        };
        if let Match::Near(l) = *found {
            suggestion.choice = Choice::Undecided(Some(Box::new((&listed[l]).into())));
            suggestion.notes.push(format!(
                "Check: the closest on the list is {}, at {}",
                listed[l],
                clock(listed[l].seconds)
            ));
        }
        if pieces.len() > 1 {
            suggestion.notes.push(format!(
                "Made of {} pieces, which are listed at the end",
                pieces.len()
            ));
        }
        if title.chapters >= 10 && title.seconds / title.chapters < 15 {
            suggestion.notes.push(format!(
                "{} chapters in {}: probably a menu or a gallery",
                title.chapters,
                clock(title.seconds)
            ));
        }
        suggestion
    }
}

/// Suggests what every title is. `known` are the ones that were recognized in the library.
pub fn suggest(discs: &[Disc], shelf: &Shelf, known: &Known, listed: &[Extra]) -> Suggestions {
    let mut work = Work {
        discs,
        done: BTreeMap::new(),
    };
    work.repeats();
    match shelf.library {
        Library::Movies => work.films(listed),
        Library::Shows => work.episodes(shelf, known, listed),
    }
    work.copies(listed);
    let unmatched = work.extras(listed);
    let titles = discs
        .iter()
        .enumerate()
        .map(|(d, disc)| {
            (0..disc.titles.len())
                .filter_map(|t| work.done.remove(&(d, t)))
                .collect()
        })
        .collect();
    Suggestions { titles, unmatched }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extras::Kind;

    const MB: u64 = 1_000_000;

    fn title(key: &str, time: &str, megabytes: u64, clips: &[u32]) -> Title {
        Title {
            index: 0,
            key: key.to_owned(),
            angle: 1,
            seconds: crate::makemkv::parse_clock(time).unwrap(),
            bytes: megabytes * MB,
            chapters: 0,
            clips: clips.to_vec(),
        }
    }

    fn disc(folder: &str, mut titles: Vec<Title>) -> Disc {
        for (index, title) in titles.iter_mut().enumerate() {
            title.index = u32::try_from(index).unwrap();
        }
        Disc {
            folder: folder.to_owned(),
            name: DiscName::parse(folder).unwrap(),
            titles,
        }
    }

    fn extra(name: &str, time: &str) -> Extra {
        Extra {
            kind: Kind::Featurettes,
            name: name.to_owned(),
            seconds: crate::makemkv::parse_clock(time).unwrap(),
        }
    }

    fn episode(name: &str) -> String {
        let season = &name[1..3];
        format!("Show (2009) [tmdbid-9]/Season {season}/Show (2009) [tmdbid-9] {name}.mkv")
    }

    fn shelf(library: Library, episodes: &[&str]) -> Shelf {
        Shelf {
            library,
            folder: "Show (2009) [tmdbid-9]".to_owned(),
            files: episodes.iter().map(|name| episode(name)).collect(),
        }
    }

    /// `disc number, title: choice` for everything that isn't minor.
    fn outline(discs: &[Disc], library: Library, listed: &[Extra]) -> Vec<String> {
        let suggestions = suggest(discs, &shelf(library, &[]), &Known::new(), listed);
        let mut lines = Vec::new();
        for (d, (disc, list)) in discs.iter().zip(&suggestions.titles).enumerate() {
            assert_eq!(disc.titles.len(), list.len(), "every title gets a line");
            for (title, suggestion) in disc.titles.iter().zip(list) {
                if !suggestion.minor {
                    lines.push(format!("{} {}: {}", d + 1, title.key, suggestion.choice));
                }
            }
        }
        lines
    }

    #[test]
    fn a_plain_film() {
        let discs = [disc(
            "Film (2024) [UHD]",
            vec![
                title("00800.mpls", "2:10:00", 70_000, &[75]),
                title("00075.m2ts", "2:10:00", 70_000, &[75]),
                title("00076.m2ts", "4:51", 470, &[76]),
                title("00077.m2ts", "8:00", 800, &[77]),
                title("00006.m2ts", "0:17", 8, &[6]),
                title("00900.mpls", "3:00:00", 90, &[6, 6, 6, 6]),
            ],
        )];
        assert_eq!(
            outline(&discs, Library::Movies, &[extra("On Set", "4:52")]),
            [
                "1 00800.mpls: film",
                "1 00076.m2ts: featurettes/On Set",
                "1 00077.m2ts: ?",
            ]
        );
        assert_eq!(
            plays_by_default(&discs[0].titles[0], &discs[0].titles),
            Ok(())
        );
    }

    #[test]
    fn infuse_would_start_an_extra_of_the_same_length() {
        let discs = [disc(
            "Film (2001) [BD]",
            vec![
                title("00200.mpls", "2:04:35", 38_000, &[100, 102]),
                title("00300.mpls", "2:04:35", 4_400, &[9]),
            ],
        )];
        let titles = &discs[0].titles;
        assert!(plays_by_default(&titles[0], titles).is_err());
        assert_eq!(
            outline(&discs, Library::Movies, &[]),
            ["1 00200.mpls: film", "1 00300.mpls: ?"]
        );
    }

    #[test]
    fn another_angle_is_not_a_rival() {
        let mut other = title("00200.mpls angle 2", "2:03:56", 91_600, &[10, 11, 13]);
        other.angle = 2;
        let discs = [disc(
            "Film (2023) [UHD]",
            vec![
                title("00200.mpls", "2:03:56", 91_500, &[9, 11, 12]),
                other,
                title("00011.m2ts", "1:56:38", 86_000, &[11]),
            ],
        )];
        assert_eq!(
            outline(&discs, Library::Movies, &[]),
            ["1 00200.mpls: film"]
        );
        let suggestions = suggest(&discs, &shelf(Library::Movies, &[]), &Known::new(), &[]);
        assert_eq!(suggestions.titles[0][0].notes.len(), 1, "no false alarm");
        assert_eq!(
            plays_by_default(&discs[0].titles[0], &discs[0].titles),
            Ok(())
        );
    }

    #[test]
    fn a_set_with_a_blu_ray_and_a_bonus_disc() {
        let mut discs = [
            disc(
                "Film (2008) Special Features [BD]",
                vec![
                    title("00001.m2ts", "1:28:31", 7_800, &[1]),
                    title("00002.m2ts", "2:01:30", 30_000, &[2]),
                ],
            ),
            disc(
                "Film (2008) [BD]",
                vec![
                    title("00001.mpls", "2:00:00", 30_000, &[1]),
                    title("00005.m2ts", "4:51", 500, &[5]),
                ],
            ),
            disc(
                "Film (2008) [UHD]",
                vec![
                    title("00800.mpls", "2:00:00", 70_000, &[1]),
                    title("00007.m2ts", "4:51", 470, &[7]),
                ],
            ),
        ];
        sort_discs(&mut discs, Library::Movies);
        assert_eq!(
            outline(&discs, Library::Movies, &[extra("On Set", "4:51")]),
            [
                "1 00800.mpls: film",
                "1 00007.m2ts: featurettes/On Set",
                "2 00001.mpls: skip",
                "2 00005.m2ts: skip",
                "3 00001.m2ts: ?",
                "3 00002.m2ts: skip",
            ]
        );
    }

    #[test]
    fn editions_each_get_a_label() {
        let film = |folder| disc(folder, vec![title("00800.mpls", "2:00:00", 70_000, &[1])]);
        let mut discs = [
            film("Film (2015) Black and Chrome Edition [BD]"),
            film("Film (2015) [UHD]"),
        ];
        sort_discs(&mut discs, Library::Movies);
        assert_eq!(
            outline(&discs, Library::Movies, &[]),
            [
                "1 00800.mpls: film/2160p",
                "2 00800.mpls: film/Black and Chrome Edition",
            ]
        );
    }

    #[test]
    fn episodes_are_numbered_across_discs() {
        let mut discs = [
            disc(
                "Show (2009) S01 Disc 02 [BD]",
                vec![
                    title("00601.mpls", "42:21", 7_500, &[1]),
                    title("00602.mpls", "14:33", 2_900, &[2]),
                ],
            ),
            disc(
                "Show (2009) S01 Disc 01 [BD]",
                vec![
                    title("00600.mpls", "2:25:00", 27_000, &[3, 4, 5]),
                    title("00602.mpls", "42:06", 7_900, &[4]),
                    title("00601.mpls", "1:00:37", 11_400, &[3]),
                    title("00603.mpls", "42:18", 8_100, &[5]),
                ],
            ),
        ];
        sort_discs(&mut discs, Library::Shows);
        assert_eq!(
            outline(&discs, Library::Shows, &[]),
            [
                "1 00600.mpls: skip",
                "1 00602.mpls: S01E02",
                "1 00601.mpls: S01E01",
                "1 00603.mpls: S01E03",
                "2 00601.mpls: S01E04",
                "2 00602.mpls: ?",
            ]
        );
    }

    #[test]
    fn later_discs_go_on_from_the_library() {
        let discs = [disc(
            "Show (2009) S02 Disc 03 [BD]",
            vec![title("00601.mpls", "42:21", 7_500, &[1])],
        )];
        let shelf = shelf(Library::Shows, &["S02E08"]);
        let suggestions = suggest(&discs, &shelf, &Known::new(), &[]);
        assert_eq!(suggestions.titles[0][0].choice.to_string(), "S02E09");
    }

    #[test]
    fn a_4k_and_blu_ray_set_of_a_show_is_counted_once() {
        let episodes = || {
            vec![
                title("00801.mpls", "58:54", 28_000, &[1]),
                title("00802.mpls", "1:04:56", 31_000, &[2]),
            ]
        };
        let mut discs = [
            disc("Show (2019) Disc 01 [BD]", episodes()),
            disc("Show (2019) Disc 01 [UHD]", episodes()),
        ];
        sort_discs(&mut discs, Library::Shows);
        assert_eq!(
            outline(&discs, Library::Shows, &[]),
            [
                "1 00801.mpls: S01E01",
                "1 00802.mpls: S01E02",
                "2 00801.mpls: skip",
                "2 00802.mpls: skip",
            ]
        );
    }

    #[test]
    fn pieces_can_be_named_instead_of_the_whole() {
        let discs = [disc(
            "Film (2010) Special Features [BD]",
            vec![
                title("00200.mpls", "7:20", 1_100, &[4, 11]),
                title("00004.m2ts", "2:31", 380, &[4]),
                title("00011.m2ts", "4:49", 700, &[11]),
            ],
        )];
        assert_eq!(
            outline(&discs, Library::Movies, &[]),
            ["1 00200.mpls: ?"],
            "the pieces are out of the way unless the list names them"
        );
        let listed = [extra("One", "2:31"), extra("Two", "4:49")];
        assert_eq!(
            outline(&discs, Library::Movies, &listed),
            [
                "1 00200.mpls: skip",
                "1 00004.m2ts: featurettes/One",
                "1 00011.m2ts: featurettes/Two",
            ]
        );
    }

    #[test]
    fn runtimes_match_only_when_one_answer_fits() {
        use Match::{Check, Near, None, Sure};
        // Exact, or off by up to 2 seconds with no one else near.
        assert_eq!(match_runtimes(&[291, 460], &[462, 291]), [Sure(1), Sure(0)]);
        // Two on the list are as long as each other.
        assert_eq!(match_runtimes(&[291], &[291, 291]), [Check(vec![0, 1])]);
        // Two on the disc are as long as each other.
        assert_eq!(
            match_runtimes(&[291, 291], &[291]),
            [Check(vec![0]), Check(vec![0])]
        );
        // One agrees exactly, but its neighbor might be the one that was meant.
        assert_eq!(
            match_runtimes(&[291, 292], &[291]),
            [Check(vec![0]), Check(vec![0])]
        );
        // Neighbors that each agree exactly are fine.
        assert_eq!(match_runtimes(&[291, 292], &[292, 291]), [Sure(1), Sure(0)]);
        // Too far off to trust, but worth a mention.
        assert_eq!(match_runtimes(&[779, 100], &[785]), [Near(0), None]);
    }

    fn choices(discs: &[Disc], library: Library, listed: &[Extra]) -> Vec<String> {
        suggest(discs, &shelf(library, &[]), &Known::new(), listed)
            .titles
            .iter()
            .flatten()
            .map(|suggestion| suggestion.choice.to_string())
            .collect()
    }

    #[test]
    fn two_cuts_are_a_question() {
        let film = [disc(
            "Film (2000) [BD]",
            vec![
                title("00001.mpls", "1:10:10", 22_000, &[1]),
                title("00801.mpls", "1:10:10", 15_000, &[2]),
            ],
        )];
        assert_eq!(choices(&film, Library::Movies, &[]), ["? film", "?"]);
    }

    #[test]
    fn a_listed_extra_longer_than_the_film_is_no_film() {
        let film = [disc(
            "Film (2000) [BD]",
            vec![
                title("00100.mpls", "2:28:07", 35_000, &[1, 2, 3]),
                title("00101.mpls", "3:10:22", 39_000, &[1, 4, 2, 5, 3]),
            ],
        )];
        let listed = [extra("Long Version", "3:10:22")];
        assert_eq!(
            choices(&film, Library::Movies, &listed),
            ["film", "featurettes/Long Version"]
        );
        assert_eq!(choices(&film, Library::Movies, &[]), ["?", "? film"]);
    }

    /// Suggestions for a disc of four, of which the library has some and recognizes some.
    fn next_to_known(has: &[&str], known: &[(&str, &str)]) -> Vec<String> {
        let folder = "Show (2009) Disc 03 [BD]";
        let titles = (1..=4)
            .map(|n| title(&format!("0000{n}.mpls"), "22:57", 5_000, &[n]))
            .collect();
        let known = known
            .iter()
            .map(|(key, name)| {
                let at = (folder.to_owned(), format!("{key}.mpls"));
                (at, Some(episode(name)))
            })
            .collect();
        let shelf = shelf(Library::Shows, has);
        let suggestions = suggest(&[disc(folder, titles)], &shelf, &known, &[]);
        let suggestions = suggestions.titles.iter().flatten();
        suggestions.map(|s| s.choice.to_string()).collect()
    }

    #[test]
    fn known_episodes_say_where_the_others_belong() {
        // Missing ones get the number that's left for them, not the next free one.
        assert_eq!(
            next_to_known(
                &["S01E18", "S01E20"],
                &[("00002", "S01E18"), ("00004", "S01E20")]
            ),
            ["S01E17", "S01E18", "S01E19", "S01E20"]
        );
        // After the last known one they go on.
        assert_eq!(
            next_to_known(&["S02E05"], &[("00001", "S02E05")]),
            ["S02E05", "S02E06", "S02E07", "S02E08"]
        );
        // The library has that number, but it wasn't recognized.
        assert_eq!(
            next_to_known(
                &["S01E17", "S01E18", "S01E19", "S01E20"],
                &[
                    ("00001", "S01E17"),
                    ("00002", "S01E18"),
                    ("00004", "S01E20")
                ]
            ),
            ["S01E17", "S01E18", "? S01E19", "S01E20"]
        );
        // No room for it, whether between two others or before the first.
        assert_eq!(
            next_to_known(
                &["S01E07", "S01E08"],
                &[("00001", "S01E07"), ("00003", "S01E08")]
            ),
            ["S01E07", "?", "S01E08", "S01E09"]
        );
        assert_eq!(
            next_to_known(&["S01E01"], &[("00003", "S01E01")]),
            ["?", "?", "S01E01", "S01E02"]
        );
        assert_eq!(
            next_to_known(&["S01E02"], &[("00003", "S01E02")]),
            ["?", "?", "S01E02", "S01E03"]
        );
    }

    #[test]
    fn a_short_extra_does_not_shift_the_episodes() {
        let season = [
            disc(
                "Show (2000) S01 Disc 01 [BD]",
                vec![
                    title("00001.mpls", "23:01", 5000, &[1]),
                    title("00002.mpls", "23:02", 5000, &[2]),
                    title("00003.mpls", "20:22", 3800, &[3]),
                ],
            ),
            disc(
                "Show (2000) S01 Disc 02 [BD]",
                vec![title("00001.mpls", "23:01", 5000, &[1])],
            ),
        ];
        assert_eq!(
            choices(&season, Library::Shows, &[]),
            ["S01E01", "S01E02", "?", "S01E03"]
        );
    }

    #[test]
    fn still_pictures_are_no_question() {
        let film = [disc(
            "Film (2000) [BD]",
            vec![
                title("00001.mpls", "2:00:00", 30_000, &[1]),
                title("00254.m2ts", "1:00", 7, &[254]),
                title("00255.m2ts", "1:00", 110, &[255]),
            ],
        )];
        assert_eq!(choices(&film, Library::Movies, &[]), ["film", "skip", "?"]);
    }

    #[test]
    fn parts_of_a_split_play_all_are_episodes_in_the_right_place() {
        // As on Code Geass: the third episode has no playlist of its own.
        let season = [disc(
            "Show (2000) S01 Disc 01 [BD]",
            vec![
                title("00008.mpls(1)", "48:16", 13_000, &[15, 14]),
                title("00008.mpls(3)", "24:08", 6800, &[16]),
                title("00008.mpls(5)", "24:08", 6800, &[17, 25]),
                title("00009.mpls", "24:08", 7200, &[14]),
                title("00010.mpls", "24:08", 6800, &[15]),
                title("00015.mpls", "24:08", 6800, &[17]),
            ],
        )];
        assert_eq!(
            choices(&season, Library::Shows, &[]),
            ["skip", "S01E03", "skip", "S01E01", "S01E02", "S01E04"]
        );
    }

    #[test]
    fn a_play_all_of_listed_extras_is_no_episode() {
        let season = [disc(
            "Show (2000) S01 Disc 01 [BD]",
            vec![
                title("00001.mpls", "24:08", 6800, &[1]),
                title("00002.mpls", "22:18", 6800, &[2]),
                title("00031.mpls", "38:18", 9000, &[36, 37, 38, 39]),
                title("00036.m2ts", "14:05", 900, &[36]),
                title("00037.m2ts", "14:23", 900, &[37]),
            ],
        )];
        let listed = [extra("One", "14:05"), extra("Two", "14:23")];
        assert_eq!(
            choices(&season, Library::Shows, &listed),
            [
                "S01E01",
                "S01E02",
                "skip",
                "featurettes/One",
                "featurettes/Two"
            ]
        );
        // Without the list it can't tell, so it asks.
        assert_eq!(choices(&season, Library::Shows, &[])[2], "?");
    }

    #[test]
    fn the_same_extra_on_two_discs_is_no_question() {
        let film = [
            disc(
                "Film (2000) [UHD]",
                vec![
                    title("00800.mpls", "2:00:00", 60_000, &[1]),
                    title("00077.m2ts", "11:13", 1098, &[77]),
                ],
            ),
            disc(
                "Film (2000) Black Edition [UHD]",
                vec![
                    title("00800.mpls", "2:00:00", 50_000, &[1]),
                    title("00077.m2ts", "11:13", 1103, &[77]),
                ],
            ),
        ];
        assert_eq!(
            choices(&film, Library::Movies, &[extra("On Set", "11:13")])[1..],
            ["featurettes/On Set", "film/Black Edition", "skip"]
        );
    }

    #[test]
    fn songs_of_the_same_length_are_not_copies() {
        let show = [
            disc(
                "Show (2000) S01 Disc 01 [BD]",
                vec![
                    title("00050.m2ts", "1:32", 349, &[50]),
                    title("00051.m2ts", "1:32", 349, &[51]),
                ],
            ),
            disc(
                "Show (2000) S02 Disc 01 [BD]",
                vec![title("00053.m2ts", "1:32", 349, &[53])],
            ),
        ];
        assert_eq!(choices(&show, Library::Shows, &[]), ["?", "?", "?"]);
    }

    #[test]
    fn only_a_real_copy_is_left_out() {
        // As on Starship Troopers and Spider-Man: Far From Home.
        let film = [
            disc(
                "Film (2000) [UHD]",
                vec![
                    title("00800.mpls", "2:00:00", 60_000, &[1]),
                    title("00722.m2ts", "1:53", 278, &[722]),
                    title("00102.mpls", "3:36", 7, &[102]),
                ],
            ),
            disc(
                "Film (2000) [BD]",
                vec![
                    title("00032.m2ts", "1:53", 93, &[32]),
                    title("00357.m2ts", "3:35", 518, &[357]),
                ],
            ),
        ];
        let listed = [
            extra("Trailer", "1:53"),
            extra("Screen Test", "1:53"),
            extra("Thank You", "3:35"),
        ];
        let choices = choices(&film, Library::Movies, &listed);
        assert!(choices[1].starts_with('?'), "{choices:?}");
        assert!(choices[3].starts_with('?'), "{choices:?}");
        assert_ne!(choices[4], "skip");
    }
}
