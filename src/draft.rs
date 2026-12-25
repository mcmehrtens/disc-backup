//! The list a person edits to say what every title is.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use crate::choice::{Choice, FilmAs};
use crate::extras::Extra;
use crate::library::{Shelf, destination};
use crate::makemkv::clock;
use crate::suggest::{Disc, Suggestions, plays_by_default};

/// What was decided for each title: by disc folder, then by the title's name on the disc.
pub type Choices = BTreeMap<(String, String), Choice>;

const HELP: &str = "\
# Say what each title is, after the = sign. Then save and close.
#
#   featurettes/Some Name    an extra. Other folders: trailers, deleted scenes, interviews,
#                            behind the scenes, shorts, scenes, clips, extras, other, samples
#                            A show's extras go with the season of their disc. To overrule that:
#                            Season 02/featurettes/Some Name
#   film                     the film. Use film/Some Cut if there are several versions
#   S01E02                   an episode (S01E02-E03 if it holds two)
#   skip                     leave it out
#   ?                        not decided yet. Remove the ? to accept what follows it
#
# Nothing is ripped until every ? is gone. The full disc is always kept as an ISO, so
# whatever you skip can still be ripped later.
";

fn size(bytes: u64) -> String {
    let megabytes = bytes / 1_000_000;
    if megabytes >= 10_000 {
        format!("{} GB", megabytes / 1000)
    } else {
        format!("{megabytes} MB")
    }
}

/// Writes the draft. `earlier` choices win over the suggestions.
pub fn render(
    root: &Path,
    discs: &[Disc],
    suggestions: &Suggestions,
    earlier: &Choices,
    shelf: &Shelf,
) -> String {
    let mut text = format!("# {}\n#\n{HELP}", shelf.folder);
    let mut settled = earlier.clone();
    for (disc, suggested) in discs.iter().zip(&suggestions.titles) {
        for (title, suggestion) in disc.titles.iter().zip(suggested) {
            settled
                .entry((disc.folder.clone(), title.key.clone()))
                .or_insert_with(|| suggestion.choice.clone());
        }
    }
    for (disc, suggested) in discs.iter().zip(&suggestions.titles) {
        let folder = root.join(&disc.folder);
        let season = season_of(disc, discs, &settled);
        _ = write!(text, "\n\n[{}]\n", disc.folder);
        if folder.join("BDMV").is_dir() {
            _ = writeln!(
                text,
                "# To watch one: open {}/BDMV/STREAM/<the .m2ts file>",
                folder.display()
            );
        }
        for minor in [false, true] {
            let titles = disc.titles.iter().zip(suggested);
            let mut titles: Vec<_> = titles.filter(|(_, s)| s.minor == minor).collect();
            titles.sort_by_key(|(title, _)| title.key.clone());
            if minor && !titles.is_empty() {
                text.push_str("\n# Probably nothing: menus, logos and repeats\n");
            }
            for (title, suggestion) in titles {
                let before = earlier.get(&(disc.folder.clone(), title.key.clone()));
                let choice = before.unwrap_or(&suggestion.choice);
                let mut notes = suggestion.notes.clone();
                if before.is_some_and(|before| *before != suggestion.choice) {
                    notes.clear();
                }
                if destination(shelf, season, choice, "mkv").is_some_and(|path| shelf.has(&path)) {
                    notes.push(match choice {
                        Choice::Film { .. } => "The library has it as an MKV now".to_owned(),
                        _ => "Already in the library, so it won't be ripped again".to_owned(),
                    });
                }
                if !minor && !title.is_bare_clip() && !title.clips.is_empty() {
                    let mut clips: Vec<_> =
                        title.clips.iter().map(|c| format!("{c:05}.m2ts")).collect();
                    let more = clips.len().saturating_sub(3);
                    clips.truncate(3);
                    let more = if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    };
                    notes.push(format!("Plays {}{more}", clips.join(", ")));
                }
                if !minor {
                    text.push('\n');
                    for note in notes {
                        _ = writeln!(text, "# {note}");
                    }
                }
                _ = write!(
                    text,
                    "{:<20}{:>8}{:>10}  = {choice}",
                    title.key,
                    clock(title.seconds),
                    size(title.bytes),
                );
                // Too many to give each its own line.
                if minor {
                    let note = suggestion.notes.join("; ");
                    _ = write!(text, "   # {note}");
                }
                text.push('\n');
            }
        }
    }
    text.push_str(&unmatched(&suggestions.unmatched));
    text
}

fn unmatched(extras: &[Extra]) -> String {
    if extras.is_empty() {
        return String::new();
    }
    let mut text = "\n\n# On the list, but not matched to anything on the discs. That's normal:\n\
                    # lists are often wrong. Copy a name from here if you find what it goes with.\n"
        .to_owned();
    for extra in extras {
        _ = writeln!(text, "#   {:>8}  {extra}", clock(extra.seconds));
    }
    text
}

/// Reads an edited draft: the choices, and what's wrong with the lines that can't be read.
pub fn parse(text: &str, discs: &[Disc]) -> (Choices, Vec<String>) {
    let mut choices = Choices::new();
    let mut errors = Vec::new();
    let mut disc: Option<&Disc> = None;
    for (number, line) in text.lines().enumerate() {
        let number = number + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(folder) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            disc = discs.iter().find(|disc| disc.folder == folder);
            if disc.is_none() {
                errors.push(format!(
                    "Line {number}: there's no disc called \"{folder}\""
                ));
            }
            continue;
        }
        let Some((left, right)) = line.split_once('=') else {
            errors.push(format!("Line {number}: no = sign in \"{line}\""));
            continue;
        };
        // A note after the choice needs space before its #, so names can contain one.
        let right = right.split("   #").next().unwrap_or_default();
        let Some(disc) = disc else { continue };
        let left = left.split_whitespace().collect::<Vec<_>>().join(" ");
        // The longest name first: `title 02 angle 2` also starts with `title 02`.
        let title = disc
            .titles
            .iter()
            .filter(|title| {
                left.strip_prefix(&title.key)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
            })
            .max_by_key(|title| title.key.len());
        let Some(title) = title else {
            errors.push(format!("Line {number}: \"{left}\" isn't on this disc"));
            continue;
        };
        match right.parse() {
            Ok(choice) => {
                let key = (disc.folder.clone(), title.key.clone());
                if choices.insert(key, choice).is_some() {
                    errors.push(format!("Line {number}: {} is listed twice", title.key));
                }
            }
            Err(error) => errors.push(format!("Line {number}: {error}")),
        }
    }
    (choices, errors)
}

/// Something that will end up in the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub disc: usize,
    pub title: usize,
    /// Relative to the movies or shows folder.
    pub path: String,
    /// A link to the disc's ISO rather than a rip.
    pub from_iso: bool,
}

/// The season that a disc's extras belong to: the one in its name, or else that of the episodes
/// on it, or else that of all the episodes. Nothing if that leaves it open.
fn season_of(disc: &Disc, discs: &[Disc], choices: &Choices) -> Option<u32> {
    let only_season = |discs: &[&Disc]| {
        let mut found = BTreeSet::new();
        for ((folder, _), choice) in choices {
            if let Choice::Episode { season, .. } = choice
                && discs.iter().any(|disc| disc.folder == *folder)
            {
                found.insert(*season);
            }
        }
        found.first().copied().filter(|_| found.len() == 1)
    };
    disc.name
        .season
        .or_else(|| only_season(&[disc]))
        .or_else(|| only_season(&discs.iter().collect::<Vec<_>>()))
}

/// What the choices amount to, or what still has to be settled first.
pub fn resolve(discs: &[Disc], choices: &Choices, shelf: &Shelf) -> Result<Vec<Item>, Vec<String>> {
    let mut items: Vec<Item> = Vec::new();
    let mut problems = Vec::new();
    let mut films = 0;
    let mut unlabelled = 0;
    for (d, disc) in discs.iter().enumerate() {
        let choice = |key: &str| choices.get(&(disc.folder.clone(), key.to_owned()));
        let season = season_of(disc, discs, choices);
        let films_here = disc
            .titles
            .iter()
            .filter(|title| matches!(choice(&title.key), Some(Choice::Film { .. })))
            .count();
        for (t, title) in disc.titles.iter().enumerate() {
            let place = format!("{} on {}", title.key, disc.folder);
            let from_iso = match choice(&title.key) {
                None => {
                    problems.push(format!("{place} has no line"));
                    continue;
                }
                Some(Choice::Undecided(_)) => {
                    problems.push(format!("{place} is still ?"));
                    continue;
                }
                Some(Choice::Film { way, label }) => {
                    films += 1;
                    unlabelled += usize::from(label.is_none());
                    match way {
                        FilmAs::Iso => true,
                        FilmAs::Mkv => false,
                        FilmAs::Auto => {
                            films_here == 1 && plays_by_default(title, &disc.titles).is_ok()
                        }
                    }
                }
                Some(_) => false,
            };
            let extension = if from_iso { "iso" } else { "mkv" };
            let path =
                choice(&title.key).and_then(|choice| destination(shelf, season, choice, extension));
            if let Some(path) = path {
                items.push(Item {
                    disc: d,
                    title: t,
                    path,
                    from_iso,
                });
            }
        }
    }
    if films > 1 && unlabelled > 0 {
        problems.push("there are several films, so each needs a name, as in film/Some Cut".into());
    }
    let mut seen = BTreeSet::new();
    for item in &items {
        // The Mac and SMB both treat these as the same file.
        if !seen.insert(item.path.to_lowercase()) {
            problems.push(format!("two titles are called {}", item.path));
        }
    }
    if problems.is_empty() {
        Ok(items)
    } else {
        Err(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::DiscName;
    use crate::extras::Kind;
    use crate::known::Known;
    use crate::makemkv::Title;
    use crate::suggest::{Library, suggest};

    fn title(index: u32, key: &str, seconds: u32, clip: u32) -> Title {
        Title {
            index,
            key: key.to_owned(),
            angle: 1,
            seconds,
            bytes: u64::from(seconds) * 5_000_000,
            chapters: 0,
            clips: vec![clip],
        }
    }

    fn discs() -> Vec<Disc> {
        let folder = "Film (2024) [UHD]";
        vec![Disc {
            folder: folder.to_owned(),
            name: DiscName::parse(folder).unwrap(),
            titles: vec![
                title(0, "00800.mpls", 7200, 75),
                title(1, "00076.m2ts", 291, 76),
                title(2, "00077.m2ts", 480, 77),
            ],
        }]
    }

    fn shelf(files: &[&str]) -> Shelf {
        Shelf {
            library: Library::Movies,
            folder: "Film (2024) [tmdbid-1]".to_owned(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
        }
    }

    fn draft(earlier: &Choices, shelf: &Shelf) -> String {
        let discs = discs();
        let listed = [Extra {
            kind: Kind::Trailers,
            name: "Teaser #1 = Best".to_owned(),
            seconds: 291,
        }];
        let suggestions = suggest(&discs, shelf, &Known::new(), &listed);
        render(Path::new("/backups"), &discs, &suggestions, earlier, shelf)
    }

    fn settled(text: &str) -> Result<Vec<Item>, Vec<String>> {
        let discs = discs();
        let (choices, errors) = parse(text, &discs);
        assert_eq!(errors, [""; 0]);
        resolve(&discs, &choices, &shelf(&[]))
    }

    #[test]
    fn a_draft_reads_back_and_waits_for_every_question() {
        let text = draft(&Choices::new(), &shelf(&[]));
        let problems = settled(&text).unwrap_err();
        assert_eq!(problems, ["00077.m2ts on Film (2024) [UHD] is still ?"]);

        let items = settled(&text.replace("= ?", "= featurettes/On Set")).unwrap();
        let paths: Vec<_> = items.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "Film (2024) [tmdbid-1]/Film (2024) [tmdbid-1].iso",
                "Film (2024) [tmdbid-1]/trailers/Teaser 1 = Best.mkv",
                "Film (2024) [tmdbid-1]/featurettes/On Set.mkv",
            ]
        );
        assert_eq!(
            items.iter().map(|item| item.from_iso).collect::<Vec<_>>(),
            [true, false, false]
        );
    }

    #[test]
    fn earlier_choices_are_kept() {
        let key = ("Film (2024) [UHD]".to_owned(), "00077.m2ts".to_owned());
        let earlier = Choices::from([(key, "deleted scenes/At the Well".parse().unwrap())]);
        let text = draft(&earlier, &shelf(&[]));
        assert!(text.contains("= deleted scenes/At the Well"));
        assert!(settled(&text).is_ok());
    }

    #[test]
    fn says_what_the_library_already_has() {
        let has = shelf(&["Film (2024) [tmdbid-1]/trailers/Teaser #1 = Best.mkv"]);
        assert!(draft(&Choices::new(), &has).contains("won't be ripped again"));
        assert!(!draft(&Choices::new(), &shelf(&[])).contains("won't be ripped again"));
    }

    #[test]
    fn mistakes_name_their_line() {
        let text = "[Film (2024) [UHD]]\n00800.mpls 2:00:00 = flim\n00099.mpls = skip\nwhat\n\
                    00076.m2ts = skip\n00076.m2ts = skip\n[Other]\n";
        let (_, errors) = parse(text, &discs());
        let starts: Vec<_> = errors.iter().map(|error| &error[..7]).collect();
        assert_eq!(
            starts,
            ["Line 2:", "Line 3:", "Line 4:", "Line 6:", "Line 7:"]
        );
    }

    #[test]
    fn missing_lines_clashing_names_and_two_cuts() {
        let lines = |a: &str, b: &str, c: &str| {
            format!("[Film (2024) [UHD]]\n00800.mpls = {a}\n00076.m2ts = {b}\n00077.m2ts = {c}\n")
        };
        let problems = settled("[Film (2024) [UHD]]\n00800.mpls = film\n").unwrap_err();
        assert_eq!(problems.len(), 2);

        let problems = settled(&lines("film", "clips/A", "clips/a")).unwrap_err();
        assert!(problems[0].starts_with("two titles are called"));

        let problems = settled(&lines("film", "film/Other Cut", "skip")).unwrap_err();
        assert!(problems[0].contains("each needs a name"));

        // Two cuts on one disc can't both play from its ISO.
        let items = settled(&lines("film/One Cut", "film/Other Cut", "skip")).unwrap();
        assert!(items.iter().all(|item| !item.from_iso));
    }
}
