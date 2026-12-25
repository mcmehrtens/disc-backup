//! The whole program, from backup folders to a library, on a make-believe NAS.
//!
//! Only on macOS, because that's where the ISOs can be mounted and checked.
#![cfg(target_os = "macos")]

mod common;

use std::fs::{self, File};
use std::process::Command;
use std::time::{Duration, SystemTime};

use common::{HOST, World, repo, said};

const FILM: &str = "Film (2024) [tmdbid-7]";

/// A backup folder with the given titles, as `key | seconds | bytes | clips`.
fn fake_disc(world: &World, folder: &str, titles: &[&str]) {
    let index = if folder.ends_with("[UHD]") {
        "INDX0300"
    } else {
        "INDX0200"
    };
    let root = format!("home/Movies/backup/{folder}");
    world.write(&format!("{root}/BDMV/index.bdmv"), index);
    world.write(
        &format!("{root}/BDMV/titles.txt"),
        &(titles.join("\n") + "\n"),
    );
    world.write(&format!("{root}/BDMV/CLIPINF/00001.clpi"), "clip");
    world.write(&format!("{root}/.DS_Store"), "clutter");
    let stream = format!("{root}/BDMV/STREAM/00001.m2ts");
    world.write(&stream, &"video ".repeat(5000));
    let file = File::options()
        .write(true)
        .open(world.path(&stream))
        .unwrap();
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    file.set_modified(hour_ago).unwrap();
}

/// Runs `disc`, answering questions. The "editor" makes the given `sed` changes to the draft.
fn disc(world: &World, args: &[&str], edits: &str, answers: &str) -> (bool, String) {
    let output = world.run(
        Command::new(repo().join("tests/fakes/terminal.py"))
            .arg(answers)
            .arg(env!("CARGO_BIN_EXE_disc"))
            .args(args)
            .args(["--host", HOST])
            .env("VISUAL", format!("sed -i '' '{edits}'")),
    );
    (output.status.success(), said(&output))
}

const TITLES: [&str; 4] = [
    "00800.mpls | 7200 | 28800000 | 75",
    "00076.m2ts | 291 | 116400000 | 76",
    "00077.m2ts | 480 | 192000000 | 77",
    "00006.m2ts | 17 | 6800000 | 6",
];
const LINK: &str = "themoviedb.org link => https://www.themoviedb.org/movie/7-film\n";

fn list(world: &World) -> String {
    world.write(
        "list.txt",
        "\"The Making Of: Part One\" featurette (4:52)\n",
    );
    world.path("list.txt").to_str().unwrap().to_owned()
}

#[test]
fn a_new_movie() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES);
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "s|= ?.*|= trailers/Teaser|",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(ok, "{said}");

    assert_eq!(
        world.files("nas/movies"),
        [
            ".staging/.ignore".to_owned(),
            format!("{FILM}/{FILM}.iso"),
            format!("{FILM}/featurettes/The Making Of - Part One.mkv"),
            format!("{FILM}/trailers/Teaser.mkv"),
        ]
    );
    assert_eq!(
        world.files("nas/backup"),
        ["Film (2024) [UHD].iso", "Film (2024) [UHD].iso.sha256"]
    );
    let link = fs::read_link(world.path(&format!("nas/movies/{FILM}/{FILM}.iso"))).unwrap();
    assert_eq!(link.to_str(), Some("../../backup/Film (2024) [UHD].iso"));
    assert!(
        world
            .path(&format!("nas/movies/{FILM}/deleted scenes"))
            .is_dir()
    );

    // Everything new got its permissions, without a password.
    let acl = world.read("log/acl");
    for name in [
        "Teaser.mkv",
        "[UHD].iso",
        "[UHD].iso.sha256",
        "/deleted scenes",
    ] {
        assert!(acl.contains(&format!("{name}\t")), "{name} isn't in {acl}");
    }
    let connections = world.read("log/ssh");
    assert!(connections.lines().count() > 0);
    // Nothing local is left but the record of what was decided.
    assert_eq!(world.files("home/Movies/backup"), [""; 0]);
    assert!(!world.exists("home/Movies/disc/Film (2024)/new"));
    assert!(!world.exists("home/Movies/disc/Film (2024)/isos"));
    assert!(
        world
            .read("home/Movies/disc/Film (2024)/case.txt")
            .contains("? trailers/Teaser")
    );
}

#[test]
fn an_iso_replaces_the_mkv_in_the_library() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES[..2]);
    let mkv = format!("nas/movies/{FILM}/{FILM}.mkv");
    let extra = format!("nas/movies/{FILM}/featurettes/The Making Of - Part One.mkv");
    world.write(&mkv, "film");
    world.write(&extra, "extra");
    let list = list(&world);
    let args = ["add", "--extras", &list];

    let (ok, said) = disc(&world, &args, "", "Go ahead? => y\nDelete the MKV => n");
    assert!(!ok, "{said}");
    assert!(world.exists(&mkv));
    assert_eq!(
        world.files("nas/backup"),
        [""; 0],
        "nothing starts without a yes"
    );

    let (ok, said) = disc(&world, &args, "", "Go ahead? => y\nDelete the MKV => y");
    assert!(ok, "{said}");
    assert!(!world.exists(&mkv));
    assert!(
        world
            .path(&format!("nas/movies/{FILM}/{FILM}.iso"))
            .is_file()
    );
    assert_eq!(
        world.read(&extra),
        "extra",
        "what was there isn't ripped again"
    );
    assert_eq!(world.read("log/rips"), "");
}

#[test]
fn a_failed_rip_changes_nothing() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES[..2]);
    world.write("log/rips-fail", "");
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(!ok);
    assert!(said.contains("didn't rip 00076.m2ts"), "{said}");
    assert!(world.exists("home/Movies/backup/Film (2024) [UHD]/BDMV/index.bdmv"));
    assert_eq!(world.files("nas"), [""; 0]);
}

#[test]
fn it_goes_on_after_failing_to_set_permissions() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES[..2]);
    world.write("log/acl-fails", "");
    let list = list(&world);
    let args = ["add", "--extras", &list];
    let (ok, said) = disc(
        &world,
        &args,
        "",
        &format!("{LINK}Go ahead? => y\ntry again => q"),
    );
    assert!(!ok, "{said}");
    assert!(world.exists("home/Movies/backup/Film (2024) [UHD]/BDMV/index.bdmv"));
    assert!(
        !world.exists(&format!("nas/movies/{FILM}")),
        "not published yet"
    );

    fs::remove_file(world.path("log/acl-fails")).unwrap();
    let (ok, said) = disc(&world, &args, "", "Go ahead? => y");
    assert!(ok, "{said}");
    assert!(
        world
            .path(&format!("nas/movies/{FILM}/{FILM}.iso"))
            .is_file()
    );
    assert_eq!(world.read("log/rips").lines().count(), 1, "ripped once");
    assert!(
        !said.contains("Making Film"),
        "the ISO is built once: {said}"
    );
    assert_eq!(world.files("home/Movies/backup"), [""; 0]);
}

#[test]
fn a_show_across_two_discs() {
    let world = World::new();
    let show = "Show (2009) [tmdbid-9]";
    fake_disc(
        &world,
        "Show (2009) S01 Disc 01 [BD]",
        &[
            "00801.mpls | 2520 | 10080000 | 1",
            "00802.mpls | 2530 | 10120000 | 2",
        ],
    );
    fake_disc(
        &world,
        "Show (2009) S01 Disc 02 [BD]",
        &[
            "00801.mpls | 2540 | 10160000 | 1",
            "00005.m2ts | 100 | 40000000 | 5",
        ],
    );
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "Show (2009)", "--extras", &list],
        "s|= ?.*|= interviews/The Writer|",
        "themoviedb.org link => https://www.themoviedb.org/tv/9\nGo ahead? => y",
    );
    assert!(ok, "{said}");
    assert_eq!(
        world.files("nas/shows"),
        [
            ".staging/.ignore".to_owned(),
            format!("{show}/Season 00/interviews/The Writer.mkv"),
            format!("{show}/Season 01/{show} S01E01.mkv"),
            format!("{show}/Season 01/{show} S01E02.mkv"),
            format!("{show}/Season 01/{show} S01E03.mkv"),
        ]
    );
    assert_eq!(world.files("nas/backup").len(), 4);
}

#[test]
fn a_backup_that_is_on_the_nas_is_never_replaced() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [BD]", &TITLES[..2]);
    world.write("nas/backup/Film (2024) [BD].iso", "the first one");
    let folder = world.path("home/Movies/backup/Film (2024) [BD]");
    let (ok, said) = disc(&world, &["backup", folder.to_str().unwrap()], "", "");
    assert!(ok, "{said}");
    assert!(said.contains("left as it is"), "{said}");
    assert_eq!(
        world.read("nas/backup/Film (2024) [BD].iso"),
        "the first one"
    );
    assert!(folder.is_dir(), "and the folder here is kept");
}

#[test]
fn backup_and_send() {
    let world = World::new();
    fake_disc(&world, "Box Set Special Features [BD]", &TITLES[..2]);
    let folder = world.path("home/Movies/backup/Box Set Special Features [BD]");
    let (ok, said) = disc(&world, &["backup", folder.to_str().unwrap()], "", "");
    assert!(ok, "{said}");
    assert_eq!(world.files("nas/backup").len(), 2);
    assert!(!folder.exists());
    assert_eq!(world.files("home/Movies/disc/isos"), [""; 0]);

    let movie = format!("home/Movies/{FILM}/{FILM}.mkv");
    world.write(&movie, "film");
    let folder = world.path(&format!("home/Movies/{FILM}"));
    let send = ["send", folder.to_str().unwrap()];
    let (ok, said) = disc(&world, &send, "", "");
    assert!(!ok && said.contains("less than a minute ago"), "{said}");
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    let file = File::options()
        .write(true)
        .open(world.path(&movie))
        .unwrap();
    file.set_modified(hour_ago).unwrap();
    let (ok, said) = disc(&world, &send, "", "");
    assert!(ok, "{said}");
    assert_eq!(world.read(&format!("nas/movies/{FILM}/{FILM}.mkv")), "film");
    assert!(!folder.exists());
}

#[test]
fn a_damaged_iso_is_noticed_before_anything_is_deleted() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES[..2]);
    world.write("log/damage", "");
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(!ok);
    assert!(said.contains("doesn't match the one here"), "{said}");
    assert!(world.exists("home/Movies/backup/Film (2024) [UHD]/BDMV/index.bdmv"));
    assert!(world.exists("home/Movies/disc/Film (2024)/isos/Film (2024) [UHD].iso"));
    assert_eq!(world.files("nas/movies"), [""; 0]);
}

#[test]
fn a_title_can_use_an_iso_that_is_on_the_nas() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES[..2]);
    world.write("nas/backup/Film (2024) [UHD].iso", "the first one");
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(ok, "{said}");
    assert_eq!(
        world.read(&format!("nas/movies/{FILM}/{FILM}.iso")),
        "the first one"
    );
    // The two could differ, so the folder here is for a person to delete.
    assert!(world.exists("home/Movies/backup/Film (2024) [UHD]/BDMV/index.bdmv"));
}

#[test]
fn it_goes_on_when_the_connection_dropped_mid_upload() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [BD]", &TITLES[..2]);
    let folder = world.path("home/Movies/backup/Film (2024) [BD]");
    let args = ["backup", folder.to_str().unwrap()];
    // The first rsync, with the checksum, works. The second one, with the ISO, doesn't.
    world.write("log/rsync-fails-after", "1");
    let (ok, said) = disc(&world, &args, "", "");
    assert!(!ok, "{said}");
    assert!(folder.is_dir());
    assert_eq!(world.files("nas/backup"), ["Film (2024) [BD].iso.sha256"]);

    fs::remove_file(world.path("log/rsync-fails-after")).unwrap();
    let (ok, said) = disc(&world, &args, "", "");
    assert!(ok, "{said}");
    assert!(!said.contains("left as it is"), "it's our own: {said}");
    assert!(world.exists("nas/backup/Film (2024) [BD].iso"));
    assert!(!folder.exists());
}
