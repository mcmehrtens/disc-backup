//! A make-believe home folder and NAS, with stand-ins for the programs that need real ones.

#![allow(dead_code, reason = "each test file uses its own part")]

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

pub mod playlist;
pub mod video;

/// A name that can never exist (RFC 2606), so a mistake in the stand-ins can't reach a real NAS.
pub const HOST: &str = "nas.invalid";

pub struct World {
    dir: TempDir,
}

pub fn repo() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

impl World {
    pub fn new() -> Self {
        let world = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in [
            "home/Movies/backup",
            "nas/backup",
            "nas/movies",
            "nas/shows",
            "log",
            "tmp",
        ] {
            fs::create_dir_all(world.path(folder)).unwrap();
        }
        world
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    pub fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap_or_default()
    }

    pub fn exists(&self, relative: &str) -> bool {
        self.path(relative).symlink_metadata().is_ok()
    }

    /// Every file and link under a folder, relative to it.
    pub fn files(&self, relative: &str) -> Vec<String> {
        let root = self.path(relative);
        let mut found = Vec::new();
        let mut folders = vec![root.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() && !path.is_symlink() {
                    folders.push(path);
                } else {
                    let path = path.strip_prefix(&root).unwrap();
                    found.push(path.to_str().unwrap().to_owned());
                }
            }
        }
        found.sort();
        found
    }

    /// Has videos read by the real ffmpeg from now on.
    pub fn use_real_ffmpeg(&self) {
        let folder = self.path("fakes");
        fs::create_dir(&folder).unwrap();
        for fake in fs::read_dir(repo().join("tests/fakes")).unwrap() {
            let fake = fake.unwrap().path();
            let name = fake.file_name().unwrap();
            if name != "ffmpeg" && name != "ffprobe" {
                symlink(&fake, folder.join(name)).unwrap();
            }
        }
    }

    pub fn run(&self, command: &mut Command) -> Output {
        let some = self.path("fakes");
        let fakes = if some.is_dir() {
            some
        } else {
            repo().join("tests/fakes")
        };
        let path = format!("{}:{}", fakes.display(), env::var("PATH").unwrap());
        command
            .env("PATH", path)
            .env("HOME", self.path("home"))
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env("FAKE_LOG", self.path("log"))
            .env("TMPDIR", self.path("tmp"))
            .env("DISC_MEDIA", self.path("nas"))
            .env("DISC_SHARE", self.path("nas"))
            .env("DISC_MAKEMKVCON", fakes.join("makemkvcon"))
            .output()
            .unwrap()
    }

    /// Runs one of the repo's scripts and returns whether it worked, and what it said.
    pub fn script(&self, name: &str, args: &[&str]) -> (bool, String) {
        let output = self.run(Command::new(repo().join(name)).args(args));
        (output.status.success(), said(&output))
    }
}

pub fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}
