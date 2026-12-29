//! What's already in the library on the NAS, and where new files go.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use regex::Regex;

use crate::choice::Choice;
use crate::nas::{Nas, media};
use crate::suggest::Library;
use crate::text::{pattern, quote, without_apostrophes};

static EPISODE_FILE: LazyLock<Regex> = LazyLock::new(|| pattern(r" S\d{2}E\d{2,3}[^/]*$"));

/// The library folder of one movie or show.
#[derive(Clone, Debug)]
pub struct Shelf {
    pub library: Library,
    /// `Title (Year) [tmdbid-123]`
    pub folder: String,
    /// Files in it now, relative to the movies or shows folder.
    pub files: BTreeSet<String>,
}

pub fn is_episode(path: &str) -> bool {
    EPISODE_FILE.is_match(path)
}

impl Library {
    pub fn folder(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Shows => "shows",
        }
    }
}

impl Shelf {
    pub fn has(&self, path: &str) -> bool {
        self.files.contains(path)
    }

    /// The episodes in it now.
    pub fn episodes(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .map(String::as_str)
            .filter(|path| is_episode(path))
    }

    /// The first episode number after those in the library.
    pub fn next_episode(&self, season: u32) -> u32 {
        let tag = format!("S{season:02}E");
        self.episodes()
            .filter_map(|path| {
                let (_, after) = path.rsplit('/').next()?.rsplit_once(&tag)?;
                // The last number, so a double episode counts as its second half.
                let numbers = after.split(['.', ' ']).next()?;
                numbers
                    .split(|c: char| !c.is_ascii_digit())
                    .rfind(|number| !number.is_empty())?
                    .parse::<u32>()
                    .ok()
            })
            .max()
            .map_or(1, |last| last + 1)
    }
}

/// Where a title goes, relative to the movies or shows folder.
///
/// As Jellyfin's documentation has it, extras are in the folder of their season, or in the show's
/// own folder if there's no `season`. Season 00 is for special episodes.
pub fn destination(
    shelf: &Shelf,
    season: Option<u32>,
    choice: &Choice,
    extension: &str,
) -> Option<String> {
    let folder = &shelf.folder;
    match choice {
        Choice::Undecided(_) | Choice::Skip => None,
        Choice::Film { label: None, .. } => Some(format!("{folder}/{folder}.{extension}")),
        Choice::Film {
            label: Some(label), ..
        } => Some(format!("{folder}/{folder} - {label}.{extension}")),
        Choice::Extra {
            season: chosen,
            kind,
            name,
        } => {
            let kind = kind.folder();
            Some(match (shelf.library, chosen.or(season)) {
                (Library::Shows, Some(season)) => {
                    format!("{folder}/Season {season:02}/{kind}/{name}.{extension}")
                }
                _ => format!("{folder}/{kind}/{name}.{extension}"),
            })
        }
        Choice::Episode { season, .. } => Some(format!(
            "{folder}/Season {season:02}/{folder} {choice}.{extension}"
        )),
    }
}

/// Finds a title's folder in the library. `title` is `Title (Year)`, without apostrophes.
pub fn find(nas: &Nas, title: &str) -> Result<Option<Shelf>> {
    let media = media();
    let list = nas
        .run(&format!(
            "cd {media} && find movies shows -mindepth 1 -maxdepth 1 -type d"
        ))
        .context("couldn't read the library")?;
    let prefix = format!("{title} [tmdbid-").to_lowercase();
    let mut found = list
        .lines()
        .filter_map(|path| path.split_once('/'))
        .filter(|(_, folder)| {
            let folder = without_apostrophes(folder).to_lowercase();
            folder.starts_with(&prefix)
        });
    let Some((kind, folder)) = found.next() else {
        return Ok(None);
    };
    if found.next().is_some() {
        bail!("the library has more than one folder called \"{title}\"");
    }
    let files = nas.run(&format!(
        "cd {media}/{kind} && find {} ! -type d",
        quote(&format!("./{folder}"))
    ))?;
    Ok(Some(Shelf {
        library: if kind == "movies" {
            Library::Movies
        } else {
            Library::Shows
        },
        folder: folder.to_owned(),
        files: files
            .lines()
            .filter_map(|path| path.strip_prefix("./"))
            .map(ToOwned::to_owned)
            .collect(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(files: &[&str]) -> Shelf {
        Shelf {
            library: Library::Shows,
            folder: "Show (2009) [tmdbid-1]".to_owned(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
        }
    }

    #[test]
    fn episodes_go_on_after_the_last_one() {
        let shelf = show(&[
            "Show (2009) [tmdbid-1]/Season 01/Show (2009) [tmdbid-1] S01E09.mkv",
            "Show (2009) [tmdbid-1]/Season 01/Show (2009) [tmdbid-1] S01E10-E11 - 1080p.mkv",
            "Show (2009) [tmdbid-1]/Season 02/Show (2009) [tmdbid-1] S02E01.mkv",
        ]);
        assert_eq!(shelf.next_episode(1), 12);
        assert_eq!(shelf.next_episode(2), 2);
        assert_eq!(shelf.next_episode(3), 1);
    }

    #[test]
    fn shows_keep_extras_with_their_season() {
        let path =
            |text: &str, season| destination(&show(&[]), season, &text.parse().unwrap(), "mkv");
        assert_eq!(
            path("S01E02", Some(1)).unwrap(),
            "Show (2009) [tmdbid-1]/Season 01/Show (2009) [tmdbid-1] S01E02.mkv"
        );
        assert_eq!(
            path("trailers/Teaser", Some(2)).unwrap(),
            "Show (2009) [tmdbid-1]/Season 02/trailers/Teaser.mkv"
        );
        assert_eq!(
            path("trailers/Teaser", None).unwrap(),
            "Show (2009) [tmdbid-1]/trailers/Teaser.mkv"
        );
        assert_eq!(
            path("Season 01/trailers/Teaser", Some(2)).unwrap(),
            "Show (2009) [tmdbid-1]/Season 01/trailers/Teaser.mkv"
        );
        assert_eq!(path("skip", None), None);
    }
}
