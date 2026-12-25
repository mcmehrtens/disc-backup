//! Runs `MakeMKV`'s command line and reads its machine-readable output.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

/// `MakeMKV`'s command line. The tests use a stand-in.
fn makemkvcon() -> String {
    env::var("DISC_MAKEMKVCON")
        .unwrap_or_else(|_| "/Applications/MakeMKV.app/Contents/MacOS/makemkvcon".to_owned())
}

/// Titles shorter than this are left out of the scan. Rips have to use the same value,
/// because it decides how `MakeMKV` numbers the titles.
const MIN_SECONDS: u32 = 10;

/// How far a rip's runtime may be from the disc's, in seconds.
const RIP_TOLERANCE: f64 = 2.5;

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
    // `MakeMKV` splits some playlists into several titles, as in `00008.mpls(1)`. The suffix is only
    // needed then; on its own, as in `00214.mpls(13)`, it says nothing.
    let mut sources: BTreeMap<(String, String), u32> = BTreeMap::new();
    let source = |attributes: &BTreeMap<u32, String>| {
        let text = |id| attributes.get(&id).cloned().unwrap_or_default();
        let name = text(16).split('(').next().unwrap_or_default().to_owned();
        (name, text(15))
    };
    for attributes in raw.values() {
        *sources.entry(source(attributes)).or_default() += 1;
    }
    raw.into_iter()
        .map(|(index, attributes)| {
            let text = |id| attributes.get(&id).map_or("", String::as_str);
            let number = |id| text(id).parse().unwrap_or(0);
            let on_dvd = text(16).is_empty();
            let angle = number(15).max(1);
            let mut key = if on_dvd {
                format!("title {}", text(24))
            } else if sources.get(&source(&attributes)).is_some_and(|&n| n > 1) {
                text(16).to_owned()
            } else {
                source(&attributes).0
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

/// The text of a `MSG:code,flags,count,"text",…` line.
fn message(line: &str) -> Option<&str> {
    let (_, message) = line.strip_prefix("MSG:")?.split_once(",\"")?;
    message.split("\",\"").next()
}

/// Lists everything on the disc in a backup folder.
pub fn scan(folder: &Path) -> Result<Vec<Title>> {
    scan_source(&format!("file:{}", folder.display()))
}

/// Lists everything on the disc in an ISO.
pub fn scan_iso(iso: &Path) -> Result<Vec<Title>> {
    scan_source(&format!("iso:{}", iso.display()))
}

fn scan_source(source: &str) -> Result<Vec<Title>> {
    let program = makemkvcon();
    let output = Command::new(&program)
        // --noscan leaves the disc drive alone, which may be busy with another backup.
        .args(["-r", "--noscan", "--cache=1"])
        .arg(format!("--minlength={MIN_SECONDS}"))
        .args(["info", source])
        .output()
        .with_context(|| format!("couldn't run {program}; is MakeMKV installed?"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let titles = parse_titles(&text);
    if !output.status.success() || titles.is_empty() {
        let messages: Vec<_> = text.lines().filter_map(message).collect();
        bail!(
            "MakeMKV found nothing to play:\n  {}",
            messages.join("\n  ")
        );
    }
    Ok(titles)
}

/// The runtime of a finished file.
fn file_seconds(file: &Path) -> Result<f64> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration"])
        .args(["-of", "csv=p=0"])
        .arg(file)
        .output()
        .context("couldn't run ffprobe; is ffmpeg installed?")?;
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .with_context(|| format!("ffprobe can't read {}", file.display()))
}

/// Reads a `PRGV:current,total,max` line as a percentage.
fn progress(line: &str) -> Option<u64> {
    let mut numbers = line.strip_prefix("PRGV:")?.split(',');
    let total: u64 = numbers.nth(1)?.parse().ok()?;
    let max: u64 = numbers.next()?.parse().ok()?;
    (total * 100).checked_div(max)
}

/// Rips one title from a backup folder. `to` only appears once it's complete and has been
/// checked, so if it's there already, it was finished before.
pub fn rip(folder: &Path, title: &Title, to: &Path) -> Result<()> {
    if to.exists() {
        return Ok(());
    }
    let parent = to.parent().context("no folder to rip into")?;
    fs::create_dir_all(parent)?;
    let scratch = tempfile::Builder::new()
        .prefix(".ripping-")
        .tempdir_in(parent)?;
    let program = makemkvcon();
    let mut child = Command::new(&program)
        .args(["-r", "--noscan", "--progress=-same"])
        .arg(format!("--minlength={MIN_SECONDS}"))
        .arg("mkv")
        .arg(format!("file:{}", folder.display()))
        .arg(title.index.to_string())
        .arg(scratch.path())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("couldn't run {program}"))?;
    let mut messages = Vec::new();
    if let Some(output) = child.stdout.take() {
        for line in BufReader::new(output).split(b'\n') {
            let line = line?;
            let line = String::from_utf8_lossy(&line);
            if let Some(percent) = progress(&line) {
                print!("\r  {percent:>3}%");
                io::stdout().flush()?;
            } else if let Some(message) = message(&line) {
                messages.push(message.to_owned());
            }
        }
    }
    print!("\r      \r");
    let status = child.wait()?;
    let ripped: Vec<_> = fs::read_dir(scratch.path())?.collect::<Result<_, _>>()?;
    let [file] = &ripped[..] else {
        bail!(
            "MakeMKV didn't rip {} ({status}):\n  {}",
            title.key,
            messages.join("\n  ")
        );
    };
    let seconds = file_seconds(&file.path())?;
    if (seconds - f64::from(title.seconds)).abs() > RIP_TOLERANCE {
        bail!(
            "the rip of {} is {seconds:.0} s long, but it should be {} s:\n  {}",
            title.key,
            title.seconds,
            messages.join("\n  ")
        );
    }
    fs::rename(file.path(), to)?;
    Ok(())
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
    fn reads_progress_and_messages() {
        assert_eq!(progress("PRGV:10,32768,65536"), Some(50));
        assert_eq!(progress("PRGT:5018,0,\"Scanning\""), None);
        assert_eq!(
            message(r#"MSG:5036,260,1,"Copy complete. 1 titles saved.","Copy %1","1""#),
            Some("Copy complete. 1 titles saved.")
        );
    }

    #[test]
    fn keeps_the_parts_of_a_split_playlist_apart() {
        let titles = parse_titles(
            "TINFO:0,16,0,\"00008.mpls(1)\"\nTINFO:1,16,0,\"00008.mpls(3)\"\n\
             TINFO:2,16,0,\"00214.mpls(13)\"\n",
        );
        let keys: Vec<_> = titles.iter().map(|title| title.key.as_str()).collect();
        assert_eq!(keys, ["00008.mpls(1)", "00008.mpls(3)", "00214.mpls"]);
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
