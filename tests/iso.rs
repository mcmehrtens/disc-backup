//! Builds a small made-up disc into an ISO with `mkbdiso` and checks the result.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

fn mkbdiso() -> Command {
    let mut command = Command::new("python3");
    command.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("mkbdiso"));
    command
}

fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "{command:?} failed:\n{stdout}\n{stderr}"
    );
    stdout
}

/// Bytes that differ from block to block, so a misplaced block is noticed.
fn pattern(len: usize, seed: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i / 2048 + i + seed) % 251).unwrap())
        .collect()
}

/// File sizes sit on and around the 2048-byte block, where layout mistakes hide.
fn fake_disc(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = vec![
        ("BDMV/index.bdmv".into(), b"INDX0200".to_vec()),
        ("BDMV/MovieObject.bdmv".into(), pattern(2048, 1)),
        ("BDMV/PLAYLIST/00000.mpls".into(), pattern(2047, 2)),
        ("BDMV/CLIPINF/00000.clpi".into(), pattern(2049, 3)),
        ("BDMV/STREAM/00000.m2ts".into(), pattern(6_144 * 700, 4)),
        ("BDMV/META/DL/empty.xml".into(), Vec::new()),
        ("BDMV/META/DL/Café – menu.xml".into(), pattern(10, 5)),
    ];
    // Enough entries that one directory needs more than one block.
    for i in 1..150 {
        files.push((
            format!("BDMV/STREAM/{i:05}.m2ts").into(),
            pattern(192 * i, i),
        ));
    }
    for (path, data) in &files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    fs::create_dir_all(root.join("CERTIFICATE/BACKUP")).unwrap();
    files
}

fn build(dir: &TempDir) -> (PathBuf, Vec<(PathBuf, Vec<u8>)>) {
    let source = dir.path().join("Made Up (2024) [BD]");
    let files = fake_disc(&source);
    let iso = dir.path().join("made-up.iso");
    run(mkbdiso()
        .args(["build", "--quiet", "--label", "MADE_UP"])
        .arg(&source)
        .arg(&iso));
    (iso, files)
}

#[test]
fn image_passes_the_structural_check() {
    let dir = TempDir::new().unwrap();
    let (iso, files) = build(&dir);
    let listing = run(mkbdiso().arg("check").arg(&iso));
    for (path, _) in &files {
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(listing.contains(name), "{name} is missing from:\n{listing}");
    }
}

/// macOS has its own UDF reader, so this doesn't rely on `mkbdiso` marking its own work.
#[cfg(target_os = "macos")]
#[test]
fn macos_reads_every_file_back() {
    let dir = TempDir::new().unwrap();
    let (iso, files) = build(&dir);
    let attached = run(Command::new("hdiutil")
        .args(["attach", "-readonly", "-nomount"])
        .args(["-imagekey", "diskimage-class=CRawDiskImage"])
        .arg(&iso));
    let device = attached.split_whitespace().next().unwrap().to_owned();
    let mount = dir.path().join("mount");
    fs::create_dir(&mount).unwrap();
    let mounted = Command::new("mount")
        .args(["-t", "udf", "-o", "rdonly,nobrowse", &device])
        .arg(&mount)
        .output()
        .unwrap();

    // Collect first and assert after detaching, so a failure can't leave it mounted.
    let wrong: Vec<_> = files
        .iter()
        .filter(|(path, data)| fs::read(mount.join(path)).ok().as_ref() != Some(data))
        .map(|(path, _)| path)
        .collect();
    run(Command::new("hdiutil").args(["detach", &device]));

    assert!(
        mounted.status.success(),
        "{}",
        String::from_utf8_lossy(&mounted.stderr)
    );
    assert!(wrong.is_empty(), "missing or different: {wrong:?}");
}
