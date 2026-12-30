//! Reads the list of extras that's copied from dvdcompare.net.
//!
//! The site's lines look like `"Name" featurette (1080p) (4:51)`, but every page is typed by
//! hand, so nothing here insists on a format: a line without a runtime is only context.

use std::fmt;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::text::{file_name, pattern};

/// The folders Jellyfin recognizes extras by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    BehindTheScenes,
    Clips,
    DeletedScenes,
    Extras,
    Featurettes,
    Interviews,
    Other,
    Samples,
    Scenes,
    Shorts,
    Trailers,
}

impl Kind {
    pub const ALL: [Self; 11] = [
        Self::BehindTheScenes,
        Self::Clips,
        Self::DeletedScenes,
        Self::Extras,
        Self::Featurettes,
        Self::Interviews,
        Self::Other,
        Self::Samples,
        Self::Scenes,
        Self::Shorts,
        Self::Trailers,
    ];

    pub fn folder(self) -> &'static str {
        match self {
            Self::BehindTheScenes => "behind the scenes",
            Self::Clips => "clips",
            Self::DeletedScenes => "deleted scenes",
            Self::Extras => "extras",
            Self::Featurettes => "featurettes",
            Self::Interviews => "interviews",
            Self::Other => "other",
            Self::Samples => "samples",
            Self::Scenes => "scenes",
            Self::Shorts => "shorts",
            Self::Trailers => "trailers",
        }
    }

    /// What the words in a line say it is. The first match wins.
    fn from_words(line: &str) -> Option<Self> {
        let line = line.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| line.contains(word));
        // A heading that is simply a folder's name.
        let bare = line.trim_end_matches(':').trim();
        if let Some(kind) = Self::ALL.into_iter().find(|kind| kind.folder() == bare) {
            return Some(kind);
        }
        if has(&["trailer", "teaser", "tv spot"]) {
            Some(Self::Trailers)
        } else if has(&["gag reel", "outtake", "blooper", "gallery", "textless"]) {
            Some(Self::Extras)
        } else if has(&["additional scene"]) {
            Some(Self::Scenes)
        } else if has(&[
            "deleted",
            "extended scene",
            "alternate scene",
            "alternate ending",
            "alternate opening",
            "alternate take",
        ]) {
            Some(Self::DeletedScenes)
        } else if has(&["interview"]) {
            Some(Self::Interviews)
        } else if bare
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .starts_with("behind the scenes")
        {
            Some(Self::BehindTheScenes)
        } else if has(&["short film", "animated short"]) {
            Some(Self::Shorts)
        } else if has(&[
            "featurette",
            "documentary",
            "making of",
            "behind the scenes",
        ]) {
            Some(Self::Featurettes)
        } else {
            None
        }
    }
}

/// An extra with a runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extra {
    pub kind: Kind,
    /// Already in the form of a file name.
    pub name: String,
    pub seconds: u32,
}

impl fmt::Display for Extra {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.kind.folder(), self.name)
    }
}

static CLOCK: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(?:(\d{1,2}):)?(\d{1,3}):(\d{2})\b"));
static WORDS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:(\d+)\s*(?:hours?|hrs?|h)\b[\s,]*)?(\d+)\s*(?:minutes?|mins?|m)\b(?:[\s,]*(\d+)\s*(?:seconds?|secs?|s)\b)?",
    )
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| pattern(r#"["“]([^"“”]+)["”]"#));
/// Names that say what kind of trailer it is, such as `Trailer 2`, `TV Spots` or `First Look`.
static SAYS_TRAILER: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\b(?:trailers?|teasers?|spots?)\b|\b(?:look|peek|previews?|promos?)$")
});
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| pattern(r"\([^()]*\)|\[[^\[\]]*\]"));

fn runtime(line: &str) -> Option<u32> {
    let seconds = |found: &Captures| {
        let part = |i| {
            found
                .get(i)
                .map_or(Some(0), |m| m.as_str().parse::<u32>().ok())
        };
        Some(part(1)? * 3600 + part(2)? * 60 + part(3)?)
    };
    // The runtime comes last; an earlier one may be part of the name.
    CLOCK
        .captures_iter(line)
        .last()
        .or_else(|| WORDS.captures_iter(line).last())
        .and_then(|found| seconds(&found))
        .filter(|&seconds| seconds > 0)
}

fn name(line: &str) -> String {
    if let Some(quoted) = QUOTED.captures(line) {
        return file_name(&quoted[1]);
    }
    let plain = BRACKETS.replace_all(line, " ");
    let plain = CLOCK.replace_all(&plain, " ");
    let plain = WORDS.replace_all(&plain, " ");
    file_name(plain.trim_matches(|c: char| c.is_whitespace() || ":-–,.".contains(c)))
}

/// Whether a line or heading is about trailers, and not also about teasers or TV spots. Those are
/// for the film itself and have names of their own.
fn is_about_trailers(line: &str) -> bool {
    let line = line.to_lowercase();
    line.contains("trailer") && !line.contains("teaser") && !line.contains("spot")
}

/// Whether a line is about storyboards. They're often listed without quotes, but they go with the
/// featurettes unless the line or its heading says otherwise.
fn is_storyboards(line: &str) -> bool {
    line.to_lowercase().contains("storyboard")
}

/// Finds every extra with a runtime in the text.
pub fn parse(text: &str) -> Vec<Extra> {
    let mut extras: Vec<Extra> = Vec::new();
    // `Deleted Scenes:` says what the lines below it are.
    let mut heading: Option<Kind> = None;
    let mut trailers_below = false;
    for line in text.lines() {
        let line = line
            .trim_start_matches(|c: char| c.is_whitespace() || "-–—*•·".contains(c))
            .trim_end();
        if line.is_empty() {
            continue;
        }
        let kind = Kind::from_words(line);
        let is_heading = line.ends_with(':') || line.to_lowercase().contains("play all");
        let seconds = runtime(line);
        if is_heading || (seconds.is_none() && kind.is_some()) {
            heading = kind;
            trailers_below = is_about_trailers(line);
        }
        let Some(seconds) = seconds else { continue };
        let quoted = QUOTED.is_match(line);
        let mut name = name(line);
        let is_trailer = match kind {
            Some(kind) => kind == Kind::Trailers && is_about_trailers(line),
            None => trailers_below,
        };
        // Trailers for other films are listed by the film's title alone.
        if is_trailer && !name.is_empty() && !SAYS_TRAILER.is_match(&name) {
            name.push_str(" Trailer");
        }
        let extra = Extra {
            kind: kind
                .or(heading)
                .unwrap_or(if quoted || is_storyboards(line) {
                    Kind::Featurettes
                } else {
                    Kind::Extras
                }),
            name,
            seconds,
        };
        // A 4K and Blu-ray set lists the same extras once per disc.
        if !extra.name.is_empty() && !extras.contains(&extra) {
            extras.push(extra);
        }
    }
    extras
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str) -> Vec<String> {
        parse(text)
            .iter()
            .map(|extra| format!("{} {extra}", extra.seconds))
            .collect()
    }

    #[test]
    fn reads_a_typical_page() {
        let text = r#"
DISC ONE
* The Film
* Audio commentary by the director
* "Building the Village" featurette (1080p) (4:51)
* "The Long Road: Part One" 2024 documentary (1:02:03)
* Theatrical Trailer (2:30)
* 2 Deleted Scenes (with Play All) (3:05):
- "At the Well" (1:23)
- "Who’s There?" (1:42)
DISC TWO
* "Building the Village" featurette (1080p) (4:51)
"#;
        assert_eq!(
            list(text),
            [
                "291 featurettes/Building the Village",
                "3723 featurettes/The Long Road - Part One",
                "150 trailers/Theatrical Trailer",
                "185 deleted scenes/2 Deleted Scenes",
                "83 deleted scenes/At the Well",
                "102 deleted scenes/Whos There",
            ]
        );
    }

    #[test]
    fn reads_runtimes_in_words() {
        assert_eq!(runtime("Gallery (4 mins 51 secs)"), Some(291));
        assert_eq!(runtime("Gallery (1 hour, 2 minutes)"), Some(3720));
        assert_eq!(runtime("Gallery - 12m 5s"), Some(725));
        assert_eq!(runtime("Gallery (1080p)"), None);
        assert_eq!(runtime("5 Featurettes (Dolby Digital 2.0)"), None);
    }

    #[test]
    fn kinds_follow_the_library() {
        assert_eq!(
            list(
                "\"Gag Reel\" (3:00)\n\"Concept Art\" gallery (1:00)\n\"Additional Scenes\" (25:01)\n\
                 \"Behind the Scenes with Rylan\" (2:51)\n\"Lost\" deleted scene (2:00)\n\"The Making Of\" (9:00)\nOther:\n\"Soundtrack\" (38:40)"
            ),
            [
                "180 extras/Gag Reel",
                "60 extras/Concept Art",
                "1501 scenes/Additional Scenes",
                "171 behind the scenes/Behind the Scenes with Rylan",
                "120 deleted scenes/Lost",
                "540 featurettes/The Making Of",
                "2320 other/Soundtrack",
            ]
        );
    }

    #[test]
    fn a_heading_covers_the_lines_below_it() {
        let text = "Interviews:\n- The Director (5:00)\n- The Writer (6:00)\nFeaturettes:\n- On Set (7:00)";
        assert_eq!(
            list(text),
            [
                "300 interviews/The Director",
                "360 interviews/The Writer",
                "420 featurettes/On Set",
            ]
        );
    }

    #[test]
    fn storyboards_are_featurettes_unless_something_says_otherwise() {
        let text = "Original Japanese Storyboards for the entire movie (Japanese Dolby Digital 2.0 - 103:04)\n\
                    Storyboard gallery (3:00)\nImage montage (4:00)\n\
                    Deleted Scenes:\n- At the Well storyboards (1:00)";
        assert_eq!(
            list(text),
            [
                "6184 featurettes/Original Japanese Storyboards for the entire movie",
                "180 extras/Storyboard gallery",
                "240 extras/Image montage",
                "60 deleted scenes/At the Well storyboards",
            ]
        );
    }

    #[test]
    fn trailers_for_other_films_say_so() {
        let text = "Trailer (2:07)\nBonus Trailers\n\
                    - The Librarian: Quest for the Spear (0:58)\n- Evel Knievel (2:01)\n\
                    - \"Don't Look Up\" (2:00)\n- Trailer 2 (1:30)\n- First Look (5:00)\n\
                    \"Adore\" trailer (1:46)\n\"On Set\" featurette (3:00)\n\
                    Interviews:\n- The Director (6:00)";
        assert_eq!(
            list(text),
            [
                "127 trailers/Trailer",
                "58 trailers/The Librarian - Quest for the Spear Trailer",
                "121 trailers/Evel Knievel Trailer",
                "120 trailers/Dont Look Up Trailer",
                "90 trailers/Trailer 2",
                "300 trailers/First Look",
                "106 trailers/Adore Trailer",
                "180 featurettes/On Set",
                "360 interviews/The Director",
            ]
        );
    }

    #[test]
    fn spots_and_teasers_keep_their_names() {
        let text = "TV Spots:\n- \"Lover\" (0:32)\n\"Countdown\" teaser (1:00)\n\
                    \"Up to His Ears\" TV spot (0:32)\nTrailers and TV Spots:\n- \"Eclipse\" (1:10)";
        assert_eq!(
            list(text),
            [
                "32 trailers/Lover",
                "60 trailers/Countdown",
                "32 trailers/Up to His Ears",
                "70 trailers/Eclipse",
            ]
        );
    }

    #[test]
    fn other_text_yields_nothing() {
        assert_eq!(parse("https://example.com/page\nsome note"), []);
    }
}
