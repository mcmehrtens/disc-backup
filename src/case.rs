//! Cases: one title's discs, extras list and right answers, in a text file.
//!
//! Every settled run of `disc add` leaves one behind. Copied into `tests/cases/`, it becomes a
//! test: from then on, nothing on those discs may be named differently.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use anyhow::{Context, Result};

use crate::choice::Choice;
use crate::draft::{Choices, Item, resolve};
use crate::extras;
use crate::known::{self, Known};
use crate::library::Shelf;
use crate::makemkv::clock;
use crate::suggest::{Disc, suggest};
#[cfg(test)]
use crate::{
    disc::DiscName,
    makemkv::{Title, parse_clock},
    suggest::{Library, sort_discs},
};

const HELP: &str = "\
# Title | runtime | bytes | chapters | video files | what it is
# A ? before what it is means that disc has to ask, because it can't be sure.
# A ! means that disc gets it wrong. It's only for what a person alone can know.
";

pub struct Case {
    /// Comments at the top, which say why the case is there.
    pub about: String,
    pub shelf: Shelf,
    pub discs: Vec<Disc>,
    /// What the library had of it already.
    pub known: Known,
    /// The extras list as it was pasted.
    pub list: String,
    /// What every title really is, as settled by a person.
    pub answers: Choices,
    /// Titles that disc is known to get wrong, by disc and key.
    pub known_wrong: BTreeSet<(String, String)>,
}

impl Case {
    /// Writes the case, with what `disc` suggests now held against the answers.
    ///
    /// Also returns the suggestions that are wrong. Asking is fine, but a wrong name isn't.
    pub fn render(&self) -> Result<(String, Vec<String>)> {
        let listed = extras::parse(&self.list);
        let mut suggestions = suggest(&self.discs, self.shelf.library, &listed, &|season| {
            self.shelf.next_episode(season)
        });
        known::apply(&self.known, &self.shelf, &self.discs, &mut suggestions);
        let mut wrong = Vec::new();
        let mut text = self.about.clone();
        _ = write!(
            text,
            "{HELP}\nlibrary: {}\nfolder: {}\n",
            self.shelf.library.folder(),
            self.shelf.folder
        );
        for (disc, suggested) in self.discs.iter().zip(&suggestions.titles) {
            _ = write!(text, "\n[disc {}]\n", disc.folder);
            for (title, suggestion) in disc.titles.iter().zip(suggested) {
                let at = (disc.folder.clone(), title.key.clone());
                let answer = self
                    .answers
                    .get(&at)
                    .with_context(|| format!("no answer for {} on {}", title.key, disc.folder))?;
                let asks = matches!(suggestion.choice, Choice::Undecided(_));
                // Skipping what the library has comes to the same thing.
                let is_there = matches!(self.known.get(&at), Some(Some(_)));
                let is_same = suggestion.choice == *answer || is_there && *answer == Choice::Skip;
                let is_wrong = !asks && !is_same;
                let known = self.known_wrong.contains(&at);
                if is_wrong && !known {
                    wrong.push(format!(
                        "{} on {} is {answer}, but disc says {}",
                        title.key, disc.folder, suggestion.choice
                    ));
                }
                let clips: Vec<_> = title.clips.iter().map(ToString::to_string).collect();
                _ = writeln!(
                    text,
                    "{:<20} | {:>7} | {:>12} | {:>3} | {} | {}{answer}",
                    title.key,
                    clock(title.seconds),
                    title.bytes,
                    title.chapters,
                    clips.join(","),
                    match (asks, is_wrong && known) {
                        (true, _) => "? ",
                        (_, true) => "! ",
                        _ => "",
                    },
                );
            }
        }
        let episodes: Vec<_> = self.shelf.episodes().collect();
        if !episodes.is_empty() {
            text.push_str("\n[episodes there before]\n");
            for path in episodes {
                _ = writeln!(text, "{path}");
            }
        }
        if !self.known.is_empty() {
            text.push_str("\n[known videos]\n");
            for ((disc, key), path) in &self.known {
                let path = path.as_deref().unwrap_or("another video has its name");
                _ = writeln!(text, "{disc} | {key} | {path}");
            }
        }
        _ = write!(text, "\n[extras list]\n{}\n", self.list.trim());
        let items = resolve(&self.discs, &self.answers, &self.shelf)
            .map_err(|problems| anyhow::anyhow!("not settled: {}", problems.join("; ")))?;
        text.push_str("\n[library]\n");
        for Item {
            path,
            from_iso,
            disc,
            ..
        } in items
        {
            if from_iso {
                _ = writeln!(text, "{path} -> {}", self.discs[disc].iso());
            } else {
                _ = writeln!(text, "{path}");
            }
        }
        Ok((text, wrong))
    }
}

#[cfg(test)]
impl Case {
    fn parse(text: &str) -> Result<Self> {
        let about: String = text
            .lines()
            .take_while(|line| line.starts_with('#') && !HELP.starts_with(line))
            .fold(String::new(), |about, line| about + line + "\n");
        let mut library = None;
        let mut folder = None;
        let mut files = BTreeSet::new();
        let mut discs: Vec<Disc> = Vec::new();
        let mut list = String::new();
        let mut answers = Choices::new();
        let mut known_wrong = BTreeSet::new();
        let mut known = Known::new();
        let mut section = "";
        for line in text.lines() {
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name;
                if let Some(folder) = name.strip_prefix("disc ") {
                    discs.push(Disc {
                        folder: folder.to_owned(),
                        name: DiscName::parse(folder)
                            .with_context(|| format!("can't read the disc name {folder}"))?,
                        titles: Vec::new(),
                    });
                }
            } else if section == "extras list" {
                list += line;
                list.push('\n');
            } else if line.is_empty() || line.starts_with('#') {
            } else if section.is_empty() {
                match line.split_once(": ") {
                    Some(("library", "movies")) => library = Some(Library::Movies),
                    Some(("library", "shows")) => library = Some(Library::Shows),
                    Some(("folder", name)) => folder = Some(name.to_owned()),
                    _ => anyhow::bail!("can't read the line: {line}"),
                }
            } else if section == "known videos" {
                let fields: Vec<_> = line.splitn(3, " | ").collect();
                let [disc, key, path] = fields[..] else {
                    anyhow::bail!("there should be 3 columns: {line}");
                };
                let path = known::is_mkv(path).then(|| path.to_owned());
                known.insert((disc.to_owned(), key.to_owned()), path);
            } else if section == "episodes there before" {
                files.insert(line.to_owned());
            } else if let (true, Some(disc)) = (section.starts_with("disc "), discs.last_mut()) {
                let (title, answer) =
                    parse_title(line, disc).with_context(|| format!("can't read: {line}"))?;
                let at = (disc.folder.clone(), title.key.clone());
                if line.contains("| ! ") {
                    known_wrong.insert(at.clone());
                }
                answers.insert(at, answer);
                disc.titles.push(title);
            }
        }
        let library = library.context("no library: line")?;
        sort_discs(&mut discs, library);
        Ok(Self {
            about,
            shelf: Shelf {
                library,
                folder: folder.context("no folder: line")?,
                files,
            },
            discs,
            known,
            list: list.trim().to_owned(),
            answers,
            known_wrong,
        })
    }
}

#[cfg(test)]
fn parse_title(line: &str, disc: &Disc) -> Result<(Title, Choice)> {
    let fields: Vec<_> = line.splitn(6, '|').map(str::trim).collect();
    let [key, time, bytes, chapters, clips, answer] = fields[..] else {
        anyhow::bail!("there should be 6 columns");
    };
    let angle = key
        .split_once(" angle ")
        .map_or(Ok(1), |(_, angle)| angle.parse())?;
    let title = Title {
        index: u32::try_from(disc.titles.len())?,
        key: key.to_owned(),
        angle,
        seconds: parse_clock(time).context("bad runtime")?,
        bytes: bytes.parse()?,
        chapters: chapters.parse()?,
        clips: clips
            .split(',')
            .filter(|clip| !clip.is_empty())
            .map(str::parse)
            .collect::<Result<_, _>>()?,
    };
    let answer = answer.trim_start_matches(['?', '!', ' ']).parse();
    Ok((title, answer.map_err(anyhow::Error::msg)?))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    /// Runs every file in `tests/cases/`. With `UPDATE_CASES=1`, rewrites them instead, which
    /// records new questions and paths but never accepts a wrong name.
    #[test]
    fn cases() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
        let mut failures = Vec::new();
        let mut count = 0;
        for file in fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let expected = fs::read_to_string(&path).unwrap();
            count += 1;
            match Case::parse(&expected).and_then(|case| case.render()) {
                Err(error) => failures.push(format!("{name}: {error:#}")),
                Ok((_, wrong)) if !wrong.is_empty() => {
                    failures.push(format!("{name}:\n  {}", wrong.join("\n  ")));
                }
                Ok((now, _)) if now == expected => {}
                Ok((now, _)) if std::env::var_os("UPDATE_CASES").is_some() => {
                    fs::write(&path, now).unwrap();
                }
                Ok((now, _)) => {
                    let differs = expected.lines().zip(now.lines()).find(|(a, b)| a != b);
                    let (was, is) = differs.unwrap_or(("(the end)", "(the end)"));
                    failures.push(format!("{name}:\n  expected: {was}\n  now:      {is}"));
                }
            }
        }
        assert!(count > 0, "there are no cases");
        assert!(
            failures.is_empty(),
            "{} of {count} cases fail. If the change is meant, run \
             `UPDATE_CASES=1 cargo test cases` and check the diff.\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}
