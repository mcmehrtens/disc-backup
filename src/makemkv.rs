//! Runs `MakeMKV`'s command line and reads its machine-readable output.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};

use crate::playlist::{self, View};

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

/// How much shorter it may be on a DVD if it has all the data. A DVD can hold a picture still for
/// a while, which counts as runtime there but not in an MKV.
const STILL_SECONDS: f64 = 30.0;

/// One thing on the disc that can be played.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Title {
    /// `MakeMKV`'s number for it, which rips need.
    pub index: u32,
    /// What it's called on the disc: `00800.mpls`, `00076.m2ts`, or `title 02` on a DVD. A
    /// video that's only in a longer playlist is `00014.mpls part 2`.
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
    fn is_on_dvd(&self) -> bool {
        self.key.starts_with("title ")
    }

    /// Whether a rip is all there, going by its runtime and size.
    fn is_whole(&self, seconds: f64, bytes: u64) -> bool {
        let short = f64::from(self.seconds) - seconds;
        let has_all_data = bytes.saturating_mul(10) >= self.bytes.saturating_mul(9);
        short.abs() <= RIP_TOLERANCE
            || self.is_on_dvd() && has_all_data && (0.0..=STILL_SECONDS).contains(&short)
    }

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
fn message(line: &str) -> Option<String> {
    let (_, message) = line.strip_prefix("MSG:")?.split_once(",\"")?;
    message.split("\",\"").next().map(unquote)
}

/// A backup, the way `MakeMKV` gets to see it.
///
/// Rips have to use the same kind of source as the scan, because it decides how `MakeMKV` numbers
/// the titles.
pub struct Source {
    name: String,
    view: Option<View>,
}

impl Source {
    /// Takes the backup as it is.
    pub fn new(backup: &Path) -> Self {
        let kind = if backup.is_dir() { "file" } else { "iso" };
        Self {
            name: format!("{kind}:{}", backup.display()),
            view: None,
        }
    }

    /// Also offers videos one by one if the disc only plays them all together.
    pub fn with_parts(backup: &Path) -> Result<Self> {
        Ok(match playlist::view(backup)? {
            Some(view) => Self {
                name: Self::new(view.folder.path()).name,
                view: Some(view),
            },
            None => Self::new(backup),
        })
    }
}

/// Lists everything on the disc in a backup.
pub fn scan(source: &Source) -> Result<Vec<Title>> {
    let program = makemkvcon();
    let output = Command::new(&program)
        // --noscan leaves the disc drive alone, which may be busy with another backup.
        .args(["-r", "--noscan", "--cache=1"])
        .arg(format!("--minlength={MIN_SECONDS}"))
        .args(["info", &source.name])
        .output()
        .with_context(|| format!("couldn't run {program}; is MakeMKV installed?"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut titles = parse_titles(&text);
    if !output.status.success() || titles.is_empty() {
        let messages: Vec<_> = text.lines().filter_map(message).collect();
        bail!(
            "MakeMKV found nothing to play:\n  {}",
            messages.join("\n  ")
        );
    }
    if let Some(view) = &source.view {
        for title in &mut titles {
            let name = match title.clips[..] {
                [clip] if title.is_bare_clip() => view.clips.get(&clip),
                _ => view.names.get(&title.key),
            };
            if let Some(name) = name {
                title.key.clone_from(name);
            }
        }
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

/// Runs `MakeMKV` and shows how far it is. Each thing it says goes to `said`.
fn watch(command: &mut Command, mut said: impl FnMut(&str)) -> Result<ExitStatus> {
    let mut child = command
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("couldn't run {}", command.get_program().display()))?;
    if let Some(output) = child.stdout.take() {
        for line in BufReader::new(output).split(b'\n') {
            let line = line?;
            let line = String::from_utf8_lossy(&line);
            if let Some(percent) = progress(&line) {
                print!("\r  {percent:>3}%");
                io::stdout().flush()?;
            } else if let Some(message) = message(&line) {
                said(&message);
            }
        }
    }
    print!("\r      \r");
    Ok(child.wait()?)
}

/// A drive with a disc in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drive {
    /// `MakeMKV`'s number for it.
    pub index: u32,
    pub has_dvd: bool,
    /// What the disc calls itself.
    pub disc: String,
    /// As in `/dev/rdisk4`.
    pub device: String,
}

/// Reads the `DRV:index,state,enabled,contents,"drive","disc","device"` lines, of which there's one
/// for every drive there could be.
fn parse_drives(output: &str) -> Vec<Drive> {
    const HAS_DISC: u32 = 2;
    const DVD_FILES: u32 = 1;
    let drive = |line: &str| {
        let (numbers, names) = line.trim_end().strip_prefix("DRV:")?.split_once(",\"")?;
        let numbers: Vec<u32> = numbers.split(',').filter_map(|n| n.parse().ok()).collect();
        let [index, HAS_DISC, _, contents] = numbers[..] else {
            return None;
        };
        let names: Vec<_> = names.trim_end_matches('"').split("\",\"").collect();
        Some(Drive {
            index,
            has_dvd: contents & DVD_FILES != 0,
            disc: (*names.get(1)?).to_owned(),
            device: names.get(2).copied().unwrap_or_default().to_owned(),
        })
    };
    output.lines().filter_map(drive).collect()
}

/// Every drive with a disc in it.
pub fn drives() -> Result<Vec<Drive>> {
    let program = makemkvcon();
    let output = Command::new(&program)
        // There's no such disc, so all it does is list the drives.
        .args(["-r", "--cache=1", "info", "disc:9999"])
        .output()
        .with_context(|| format!("couldn't run {program}; is MakeMKV installed?"))?;
    Ok(parse_drives(&String::from_utf8_lossy(&output.stdout)))
}

/// Fails unless the last thing that `MakeMKV` said about a backup is that all of it is there.
fn check_outcome(messages: &[String]) -> Result<()> {
    let outcome = messages
        .iter()
        .rev()
        .find(|message| message.starts_with("Backup "));
    match outcome.map(|message| message.trim_end_matches('.')) {
        Some("Backup done") => Ok(()),
        // "Backup done but 2 files failed hash check"
        Some(problem) => bail!("MakeMKV says: {problem}"),
        None => bail!("MakeMKV stopped before it was done"),
    }
}

/// Copies a whole disc, with its video decrypted: a Blu-ray to a folder, and a DVD to an `.iso`.
pub fn back_up(drive: &Drive, to: &Path) -> Result<()> {
    let mut messages = Vec::new();
    let status = watch(
        Command::new(makemkvcon())
            .args(["-r", "--noscan", "--progress=-same", "--cache=128"])
            .args(["backup", "--decrypt"])
            .arg(format!("disc:{}", drive.index))
            .arg(to),
        |message| {
            // Read errors show up here, so say everything.
            println!("\r  {message}");
            messages.push(message.to_owned());
        },
    )?;
    check_outcome(&messages)?;
    if !status.success() {
        bail!("MakeMKV failed ({status})");
    }
    Ok(())
}

/// Rips one title from a backup folder. `to` only appears once it's complete and has been
/// checked, so if it's there already, it was finished before.
pub fn rip(source: &Source, title: &Title, to: &Path) -> Result<()> {
    if to.exists() {
        return Ok(());
    }
    let parent = to.parent().context("no folder to rip into")?;
    fs::create_dir_all(parent)?;
    let scratch = tempfile::Builder::new()
        .prefix(".ripping-")
        .tempdir_in(parent)?;
    let mut messages = Vec::new();
    let status = watch(
        Command::new(makemkvcon())
            .args(["-r", "--noscan", "--progress=-same"])
            .arg(format!("--minlength={MIN_SECONDS}"))
            .arg("mkv")
            .arg(&source.name)
            .arg(title.index.to_string())
            .arg(scratch.path()),
        |message| messages.push(message.to_owned()),
    )?;
    let ripped: Vec<_> = fs::read_dir(scratch.path())?.collect::<Result<_, _>>()?;
    let [file] = &ripped[..] else {
        bail!(
            "MakeMKV didn't rip {} ({status}):\n  {}",
            title.key,
            messages.join("\n  ")
        );
    };
    let seconds = file_seconds(&file.path())?;
    if !title.is_whole(seconds, file.metadata()?.len()) {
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
    fn a_rip_has_to_be_whole() {
        // As on the DVD of The Big Short, which holds a picture still for five seconds.
        let dvd = Title {
            key: "title 03".to_owned(),
            seconds: 531,
            bytes: 358_346_752,
            ..Title::default()
        };
        assert!(dvd.is_whole(526.1, 350_000_000));
        assert!(dvd.is_whole(531.4, 350_000_000));
        assert!(!dvd.is_whole(526.1, 300_000_000));
        assert!(!dvd.is_whole(400.0, 350_000_000));
        assert!(!dvd.is_whole(540.0, 350_000_000));
        let blu_ray = Title {
            key: "00076.m2ts".to_owned(),
            ..dvd
        };
        assert!(blu_ray.is_whole(531.4, 300_000_000));
        assert!(!blu_ray.is_whole(526.1, 350_000_000));
    }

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
            Some("Copy complete. 1 titles saved.".to_owned())
        );
    }

    #[test]
    fn quotes_in_messages_are_undone() {
        let line = r#"MSG:2010,0,1,"Optical drive \"BD-RE\" opened.","Optical drive \"%1\" opened.","BD-RE""#;
        assert_eq!(
            message(line),
            Some("Optical drive \"BD-RE\" opened.".to_owned())
        );
    }

    #[test]
    fn finds_the_drives_with_a_disc() {
        let output = r#"MSG:1005,0,1,"MakeMKV started","%1 started","MakeMKV"
DRV:0,0,999,0,"BD-RE HL-DT-ST","","/dev/rdisk4"
DRV:1,2,999,12,"BD-RE HL-DT-ST","SNEAKERS","/dev/rdisk26"
DRV:2,2,999,1,"DVD-ROM","FILM, THE","/dev/rdisk27"
DRV:3,256,999,0,"","",""
"#;
        let drives = parse_drives(output);
        let found: Vec<_> = drives
            .iter()
            .map(|d| (d.index, d.has_dvd, d.disc.as_str(), d.device.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                (1, false, "SNEAKERS", "/dev/rdisk26"),
                (2, true, "FILM, THE", "/dev/rdisk27"),
            ]
        );
    }

    #[test]
    fn only_a_whole_backup_counts() {
        let check = |messages: &[&str]| {
            let messages: Vec<_> = messages.iter().map(|&m| m.to_owned()).collect();
            check_outcome(&messages).map_err(|error| error.to_string())
        };
        assert_eq!(
            check(&["Backing up disc into folder", "Backup done"]),
            Ok(())
        );
        assert_eq!(check(&["Backup done."]), Ok(()));
        for bad in ["Backup failed", "Backup done but 2 files failed hash check"] {
            assert_eq!(check(&[bad]), Err(format!("MakeMKV says: {bad}")));
        }
        assert!(check(&["Backing up disc into folder"]).is_err());
        assert!(check(&[]).is_err());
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
