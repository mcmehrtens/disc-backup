//! What to do with a title, as written in the draft.

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;

use regex::Regex;

use crate::extras::{Extra, Kind};
use crate::text::{file_name, pattern};

/// How the main film gets into the library.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilmAs {
    /// From the ISO, unless Infuse would play something else on the disc.
    #[default]
    Auto,
    Iso,
    Mkv,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// `?`, with what it might be.
    Undecided(Option<Box<Choice>>),
    Skip,
    Film {
        way: FilmAs,
        label: Option<String>,
    },
    /// `season` is only there to overrule the season that the disc is from.
    Extra {
        season: Option<u32>,
        kind: Kind,
        name: String,
    },
    /// `last` is the same as `first` unless one title holds several episodes.
    Episode {
        season: u32,
        first: u32,
        last: u32,
    },
}

impl Choice {
    /// Whether it's the film, even if that still has to be confirmed.
    pub fn is_film(&self) -> bool {
        match self {
            Self::Film { .. } => true,
            Self::Undecided(Some(maybe)) => maybe.is_film(),
            _ => false,
        }
    }
}

impl From<&Extra> for Choice {
    fn from(extra: &Extra) -> Self {
        Self::Extra {
            season: None,
            kind: extra.kind,
            name: extra.name.clone(),
        }
    }
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undecided(None) => f.write_str("?"),
            Self::Undecided(Some(maybe)) => write!(f, "? {maybe}"),
            Self::Skip => f.write_str("skip"),
            Self::Film { way, label } => {
                f.write_str(match way {
                    FilmAs::Auto => "film",
                    FilmAs::Iso => "film-iso",
                    FilmAs::Mkv => "film-mkv",
                })?;
                label.iter().try_for_each(|label| write!(f, "/{label}"))
            }
            Self::Extra { season, kind, name } => {
                if let Some(season) = season {
                    write!(f, "Season {season:02}/")?;
                }
                write!(f, "{}/{name}", kind.folder())
            }
            Self::Episode {
                season,
                first,
                last,
            } => {
                write!(f, "S{season:02}E{first:02}")?;
                if last > first {
                    write!(f, "-E{last:02}")?;
                }
                Ok(())
            }
        }
    }
}

static EPISODE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^s(\d{1,2})\s?e(\d{1,3})(?:\s?-\s?e?(\d{1,3}))?$"));

static IN_SEASON: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^season\s?(\d{1,2})\s*/\s*(.*)$"));

impl FromStr for Choice {
    /// Says what's wrong, for the person who typed it.
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.trim();
        // Whatever follows a ? is only a suggestion, and stays one until the ? is removed.
        if let Some(suggestion) = text.strip_prefix('?') {
            return Ok(Self::Undecided(suggestion.parse().ok().map(Box::new)));
        }
        if let Some(found) = EPISODE.captures(text) {
            let number = |i| found.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
            if let (Some(season), Some(first)) = (number(1), number(2)) {
                let last = number(3).unwrap_or(first);
                if last < first {
                    return Err(format!("\"{text}\" counts backwards"));
                }
                return Ok(Self::Episode {
                    season,
                    first,
                    last,
                });
            }
        }
        if let Some(found) = IN_SEASON.captures(text)
            && let (Some(number), Some(rest)) = (found.get(1), found.get(2))
        {
            return match rest.as_str().parse()? {
                Self::Extra { kind, name, .. } => Ok(Self::Extra {
                    season: number.as_str().parse().ok(),
                    kind,
                    name,
                }),
                _ => Err(format!(
                    "\"{text}\" needs a folder and a name after the season, as in \
                     Season 01/featurettes/Some Name"
                )),
            };
        }
        let (word, name) = match text.split_once('/') {
            Some((word, name)) => (word.trim().to_lowercase(), Some(file_name(name))),
            None => (text.to_lowercase(), None),
        };
        if name.as_ref().is_some_and(String::is_empty) {
            return Err(format!("\"{text}\" has no name after the /"));
        }
        let way = match word.as_str() {
            "skip" if name.is_none() => return Ok(Self::Skip),
            "film" => Some(FilmAs::Auto),
            "film-iso" => Some(FilmAs::Iso),
            "film-mkv" => Some(FilmAs::Mkv),
            _ => None,
        };
        if let Some(way) = way {
            return Ok(Self::Film { way, label: name });
        }
        let kind = Kind::ALL.into_iter().find(|kind| kind.folder() == word);
        match (kind, name) {
            (Some(kind), Some(name)) => Ok(Self::Extra {
                season: None,
                kind,
                name,
            }),
            (Some(_), None) => Err(format!("\"{text}\" needs a name, as in {text}/Some Name")),
            (None, _) => Err(format!(
                "\"{text}\" isn't skip, film, an episode like S01E02, or a folder like \
                 featurettes/Some Name"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_reads_back() {
        for text in [
            "?",
            "? trailers/Teaser",
            "? film",
            "skip",
            "film",
            "film-mkv/Linear Cut",
            "film-iso",
            "behind the scenes/On Set",
            "Season 02/featurettes/On Set",
            "? Season 02/featurettes/On Set",
            "S01E02",
            "S01E02-E03",
        ] {
            assert_eq!(text.parse::<Choice>().unwrap().to_string(), text);
        }
    }

    #[test]
    fn typing_is_forgiving() {
        let read = |text: &str| text.parse::<Choice>().unwrap().to_string();
        assert_eq!(read(" Skip "), "skip");
        assert_eq!(read("Featurettes / What's Next?"), "featurettes/Whats Next");
        assert_eq!(read("s1e2-3"), "S01E02-E03");
        assert_eq!(read("trailers/1/2"), "trailers/1-2");
        assert_eq!(read("season 2 / Clips/A"), "Season 02/clips/A");
    }

    #[test]
    fn mistakes_are_explained() {
        let error = |text: &str| text.parse::<Choice>().unwrap_err();
        assert!(error("featurets/On Set").contains("isn't"));
        assert!(error("featurettes").contains("needs a name"));
        assert!(error("featurettes/").contains("no name"));
        assert!(error("S01E05-E02").contains("backwards"));
        assert!(error("").contains("isn't"));
        assert!(error("Season 01/film").contains("after the season"));
        assert!(error("Season 01/On Set").contains("isn't"));
    }
}
