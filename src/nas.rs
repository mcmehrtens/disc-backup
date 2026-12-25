//! Moves finished files to the NAS.

use std::env;
use std::io::IsTerminal;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::ask;
use crate::text::quote;
use crate::tools::Tools;

/// The media folder on the NAS. The tests point it somewhere harmless.
pub fn media() -> String {
    env::var("DISC_MEDIA").unwrap_or_else(|_| "/mnt/tank/media".to_owned())
}

/// Where the NAS is when its name doesn't resolve, as with some VPNs.
const FALLBACK: &str = "10.0.0.21";

pub struct Nas {
    pub host: String,
}

/// Files that arrived in staging, waiting to be published.
pub struct Staged {
    pub library: String,
    pub folder: String,
    /// The staged copy of the folder.
    pub path: String,
}

const SSH_OPTIONS: [&str; 6] = [
    "-o",
    "ConnectTimeout=10",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=4",
];

impl Nas {
    /// Picks the address that answers.
    pub fn find(host: &str) -> Self {
        let answers = Command::new("ping")
            .args(["-c", "1", "-W", "2000", host])
            .output()
            .is_ok_and(|output| output.status.success());
        let host = if answers || host != "nas" {
            host
        } else {
            println!("\"nas\" doesn't answer, so trying {FALLBACK}");
            FALLBACK
        };
        Self {
            host: host.to_owned(),
        }
    }

    /// Runs a command on the NAS and returns what it prints.
    pub fn run(&self, command: &str) -> Result<String> {
        let printed = self.run_for_bytes(command)?;
        Ok(String::from_utf8_lossy(&printed).into_owned())
    }

    fn run_for_bytes(&self, command: &str) -> Result<Vec<u8>> {
        let output = Command::new("ssh")
            .args(SSH_OPTIONS)
            .args(["-o", "BatchMode=yes", &self.host, command])
            .stdin(Stdio::null())
            .output()
            .context("couldn't run ssh")?;
        if !output.status.success() {
            bail!(
                "{}: {}",
                self.host,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(output.stdout)
    }

    /// The first part of each file, which are all in the movies or shows folder.
    pub fn starts_of(&self, kind: &str, paths: &[String], length: usize) -> Result<Vec<Vec<u8>>> {
        let files: Vec<_> = paths.iter().map(|path| quote(path)).collect();
        // Each one follows its size, on a line of its own.
        let printed = self.run_for_bytes(&format!(
            "cd {}/{kind} && for f in {}; do head -c {length} \"$f\" | wc -c; \
             head -c {length} \"$f\"; done",
            media(),
            files.join(" ")
        ))?;
        let mut rest = &printed[..];
        let mut starts = Vec::new();
        for path in paths {
            let start = rest.iter().position(|&byte| byte == b'\n').and_then(|end| {
                let size = str::from_utf8(&rest[..end]).ok()?.trim().parse().ok()?;
                let (start, after) = rest[end + 1..].split_at_checked(size)?;
                rest = after;
                Some(start.to_vec())
            });
            starts.push(start.with_context(|| format!("couldn't read {path}"))?);
        }
        Ok(starts)
    }

    /// The first part of a file, and a part from further in, which are `length` bytes in all.
    pub fn middle_of(
        &self,
        kind: &str,
        path: &str,
        start: usize,
        length: usize,
    ) -> Result<(Vec<u8>, Vec<u8>)> {
        let mut head = self.run_for_bytes(&format!(
            "cd {}/{kind} && f={} && size=$(wc -c < \"$f\") && head -c {start} \"$f\" && \
             tail -c +$((size * 2 / 5 + 1)) \"$f\" | head -c {}",
            media(),
            quote(path),
            length.saturating_sub(start)
        ))?;
        let middle = head.split_off(start.min(head.len()));
        Ok((head, middle))
    }

    /// Runs rsync, resuming after a dropped connection.
    ///
    /// Files get their real names only once they've arrived whole.
    fn rsync(&self, options: &[String], from: &[&Path], to: &str) -> Result<()> {
        for attempt in 1..=10 {
            let status = Command::new("caffeinate")
                .args(["-i", "rsync", "-rlt", "--omit-dir-times"])
                .args(["--partial-dir=.rsync-partial", "--fsync"])
                .args(["--human-readable", "--info=progress2"])
                .args(["-e", &format!("ssh {}", SSH_OPTIONS.join(" "))])
                .args(["--exclude=.DS_Store", "--exclude=._*"])
                .args(options)
                .arg("--")
                .args(from)
                .arg(format!("{}:{to}", self.host))
                .status()
                .context("couldn't run rsync")?;
            match status.code() {
                Some(0) => return Ok(()),
                // The connection, rather than the files: socket, protocol, timeouts, ssh.
                Some(10 | 12 | 30 | 35 | 255) if attempt < 10 => {
                    let wait = (attempt * 10).min(60);
                    println!("Lost the connection. Trying again in {wait} s");
                    sleep(Duration::from_secs(wait));
                }
                _ => bail!("sending failed. Run the same command to pick up where it stopped"),
            }
        }
        bail!("the connection kept dropping. Run the same command to pick up where it stopped")
    }

    /// The checksum of an ISO in the backup folder, if it's there.
    pub fn backup_checksum(&self, iso: &str) -> Result<Option<String>> {
        let folder = media() + "/backup";
        let sums = quote(&format!("{folder}/{iso}.sha256"));
        let iso = quote(&format!("{folder}/{iso}"));
        let text = self.run(&format!(
            "if test -e {iso}; then echo found; test ! -e {sums} || cat {sums}; fi"
        ))?;
        let mut lines = text.lines();
        Ok(lines.next().map(|_| {
            let sums = lines.next().unwrap_or_default();
            sums.split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned()
        }))
    }

    /// Sends an ISO and its checksum file, then has the NAS check what arrived.
    pub fn send_backup(&self, iso: &Path, sums: &Path) -> Result<()> {
        let folder = media() + "/backup";
        // The checksum goes first: an ISO that's there without one is taken for an older backup.
        for file in [sums, iso] {
            self.rsync(&[], &[file], &format!("{folder}/"))?;
        }
        println!("Checking it on the NAS");
        let sums = sums.file_name().unwrap_or_default().to_string_lossy();
        self.run(&format!(
            "cd {folder} && sha256sum --quiet -c {}",
            quote(&sums)
        ))
        .context("the ISO on the NAS doesn't match the one here, which has been kept")?;
        Ok(())
    }

    fn stage(&self, tools: &Tools, library: &str, command: &str, folder: &str) -> Result<String> {
        let output = Command::new(&tools.nas_stage)
            .args([&self.host, library, command, folder])
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .context("couldn't run nas-stage")?;
        if !output.status.success() {
            bail!("nas-stage {command} failed for {folder}");
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Sends a movie or show folder to the staging area, out of Jellyfin's sight.
    pub fn send_library(&self, tools: &Tools, kind: &str, local: &Path) -> Result<Staged> {
        let library = format!("{}/{kind}", media());
        let folder = local
            .file_name()
            .context("no folder name")?
            .to_string_lossy()
            .into_owned();
        self.stage(tools, &library, "begin", &folder)?;
        let stage = self.stage(tools, &library, "path", &folder)?;
        let options = [
            // Files that are in the library already, or staged by an earlier run, aren't resent.
            "--checksum".to_owned(),
            format!("--compare-dest={library}"),
            format!("--temp-dir={stage}/tmp"),
        ];
        self.rsync(&options, &[local], &format!("{stage}/new/"))?;
        Ok(Staged {
            path: format!("{stage}/new/{folder}"),
            library,
            folder,
        })
    }

    /// Gives new files the permissions of the folder they're in.
    pub fn fix_permissions(&self, tools: &Tools, groups: &[(String, Vec<String>)]) -> Result<()> {
        let mut command = Command::new(&tools.nas_fix_perms);
        command.arg(&self.host);
        for (i, (root, paths)) in groups
            .iter()
            .filter(|(_, paths)| !paths.is_empty())
            .enumerate()
        {
            if i > 0 {
                command.arg("--");
            }
            command.arg(root).args(paths);
        }
        if command.get_args().count() == 1 {
            return Ok(());
        }
        loop {
            if command
                .status()
                .context("couldn't run nas-fix-perms")?
                .success()
            {
                return Ok(());
            }
            let again = std::io::stdin().is_terminal()
                && !ask::ask("That didn't work. Press Enter to try again, or type q to stop:")?
                    .eq_ignore_ascii_case("q");
            if !again {
                bail!(
                    "the files are on the NAS, but not in the library yet. Run the same command to finish"
                );
            }
        }
    }

    /// Makes a staged folder appear in the library, all at once.
    pub fn publish(&self, tools: &Tools, staged: &Staged) -> Result<()> {
        let said = self.stage(tools, &staged.library, "publish", &staged.folder)?;
        println!("{said}");
        Ok(())
    }
}
