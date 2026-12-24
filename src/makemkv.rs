//! Runs `MakeMKV`'s command line and reads its machine-readable output.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

const MAKEMKVCON: &str = "/Applications/MakeMKV.app/Contents/MacOS/makemkvcon";

/// Titles shorter than this are left out of the scan. Rips have to use the same value,
/// because it decides how `MakeMKV` numbers the titles.
const MIN_SECONDS: u32 = 10;

/// One thing on the disc that can be played.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Title {
    /// `MakeMKV`'s number for it, which rips need.
    pub index: u32,
    /// What it's called on the disc: `00800.mpls`, `00076.m2ts`, or `title 02` on a DVD.
    pub key: String,
    /// More than 1 for alternate versions, such as on-screen text in another language.
    pub angle: u32,
    pub seconds: u32,
    pub bytes: u64,
    pub chapters: u32,
    /// The video files it plays, in order. Empty for DVDs, which don't work that way.
    pub clips: Vec<u32>,
}

impl Title {
    /// A video file listed by itself, rather than a playlist.
    pub fn is_bare_clip(&self) -> bool {
        self.key.contains(".m2ts")
    }
}

/// `H:MM:SS`, or `M:SS` under an hour.
pub fn clock(seconds: u32) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// Reads `H:MM:SS` or `M:SS`.
pub fn parse_clock(text: &str) -> Option<u32> {
    text.split(':').try_fold(0_u32, |total, part| {
        total.checked_mul(60)?.checked_add(part.parse().ok()?)
    })
}

/// The value of a `"…"` field, with `\"` and `\\` undone.
fn unquote(field: &str) -> String {
    let inner = field
        .strip_prefix('"')
        .and_then(|f| f.strip_suffix('"'))
        .unwrap_or(field);
    let mut value = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        value.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    value
}

/// Reads a list of clips such as `1,4,9` or `(1,3),7` (the brackets are angles).
fn parse_clips(text: &str) -> Vec<u32> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect()
}

/// Reads the `TINFO:title,attribute,code,"value"` lines of `makemkvcon -r info`.
fn parse_titles(output: &str) -> Vec<Title> {
    let mut raw: BTreeMap<u32, BTreeMap<u32, String>> = BTreeMap::new();
    for line in output.lines() {
        let Some(rest) = line.trim_end().strip_prefix("TINFO:") else {
            continue;
        };
        let fields: Vec<_> = rest.splitn(4, ',').collect();
        if let [title, attribute, _, value] = fields[..]
            && let (Ok(title), Ok(attribute)) = (title.parse(), attribute.parse())
        {
            raw.entry(title)
                .or_default()
                .insert(attribute, unquote(value));
        }
    }
    raw.into_iter()
        .map(|(index, attributes)| {
            let text = |id| attributes.get(&id).map_or("", String::as_str);
            let number = |id| text(id).parse().unwrap_or(0);
            let on_dvd = text(16).is_empty();
            let angle = number(15).max(1);
            let mut key = if on_dvd {
                format!("title {}", text(24))
            } else {
                // Playlists can carry a suffix like `00214.mpls(13)`.
                text(16).split('(').next().unwrap_or_default().to_owned()
            };
            if angle > 1 {
                key = format!("{key} angle {angle}");
            }
            Title {
                index,
                key,
                angle,
                seconds: parse_clock(text(9)).unwrap_or(0),
                bytes: text(11).parse().unwrap_or(0),
                chapters: number(8),
                // A DVD numbers its cells from 1 in every title, so they say nothing
                // about what titles share.
                clips: if on_dvd {
                    Vec::new()
                } else {
                    parse_clips(text(26))
                },
            }
        })
        .collect()
}

/// Lists everything on the disc in a backup folder.
pub fn scan(folder: &Path) -> Result<Vec<Title>> {
    let output = Command::new(MAKEMKVCON)
        // --noscan leaves the disc drive alone, which may be busy with another backup.
        .args(["-r", "--noscan", "--cache=1"])
        .arg(format!("--minlength={MIN_SECONDS}"))
        .arg("info")
        .arg(format!("file:{}", folder.display()))
        .output()
        .with_context(|| format!("couldn't run {MAKEMKVCON}; is MakeMKV installed?"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let titles = parse_titles(&text);
    if !output.status.success() || titles.is_empty() {
        let messages: Vec<_> = text
            .lines()
            .filter_map(|line| line.strip_prefix("MSG:")?.split_once(",\""))
            .filter_map(|(_, message)| message.split("\",\"").next())
            .collect();
        bail!(
            "MakeMKV found nothing to play:\n  {}",
            messages.join("\n  ")
        );
    }
    Ok(titles)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_titles() {
        let output = r#"MSG:1005,0,1,"MakeMKV started","%1 started","MakeMKV"
TCOUNT:2
TINFO:0,2,0,"A \"Quoted\" Film, with commas"
TINFO:0,8,0,"17"
TINFO:0,9,0,"2:45:49"
TINFO:0,11,0,"77324003328"
TINFO:0,16,0,"00200.mpls"
TINFO:0,15,0,"2"
TINFO:0,26,0,"101,102,104"
SINFO:0,0,1,6201,"Video"
TINFO:1,9,0,"0:04:51"
TINFO:1,11,0,"473174016"
TINFO:1,16,0,"00214.mpls(13)"
TINFO:1,26,0,"76"
"#;
        let titles = parse_titles(output);
        assert_eq!(titles.len(), 2);
        assert_eq!(titles[0].key, "00200.mpls angle 2");
        assert_eq!(titles[0].seconds, 9949);
        assert_eq!(titles[0].clips, [101, 102, 104]);
        assert_eq!((titles[0].angle, titles[0].chapters), (2, 17));
        assert_eq!(titles[1].key, "00214.mpls");
        assert_eq!((titles[1].angle, titles[1].bytes), (1, 473_174_016));
    }

    #[test]
    fn reads_dvd_titles() {
        let titles =
            parse_titles("TINFO:0,9,0,\"0:09:00\"\nTINFO:0,24,0,\"03\"\nTINFO:0,26,0,\"1-2\"\n");
        assert_eq!(titles[0].key, "title 03");
        assert_eq!(titles[0].clips, [0_u32; 0]);
    }

    #[test]
    fn unquotes() {
        assert_eq!(unquote(r#""say \"hi\" \\ bye""#), r#"say "hi" \ bye"#);
    }

    #[test]
    fn clocks() {
        assert_eq!(clock(291), "4:51");
        assert_eq!(clock(9949), "2:45:49");
        assert_eq!(parse_clock("2:45:49"), Some(9949));
        assert_eq!(parse_clock("4:51"), Some(291));
        assert_eq!(parse_clock("4:x"), None);
    }
}
