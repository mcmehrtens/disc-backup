//! The whole program, from backup folders to a library, on a make-believe NAS.
//!
//! Only on macOS, because that's where the ISOs can be mounted and checked.
#![cfg(target_os = "macos")]

mod common;

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

use common::playlist::playlist;
use common::video;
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
    make_old(&world.path(&stream));
}

/// Makes a file look an hour old, because `disc` leaves discs alone that `MakeMKV` may be busy with.
fn make_old(path: &Path) {
    let file = File::options().write(true).open(path).unwrap();
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    file.set_modified(hour_ago).unwrap();
}

/// An index file with tables at the given sectors, whose numbers are written at the given places.
fn index_file(tables: [(usize, usize, Vec<u8>); 2]) -> Vec<u8> {
    let mut file = vec![0; 2048];
    for (place, sector, table) in tables {
        file.resize(sector * 2048, 0);
        file[place..place + 4].copy_from_slice(&u32::try_from(sector).unwrap().to_be_bytes());
        file.extend(table);
    }
    file
}

/// The index files of a DVD whose title 02 lasts 4:51, whatever `MakeMKV` says.
fn write_dvd_index(world: &World, titles: &str) {
    let mut list = vec![0, 2, 0, 0, 0, 0, 0, 0];
    for title in 1..=2 {
        list.extend([0, 1, 0, 1, 0, 0, 1, title, 0, 0, 0, 0]);
    }
    let main = index_file([(0xc4, 1, list), (0xc0, 2, titles.as_bytes().to_vec())]);
    // Two titles of one chapter each, in chains 1 and 2.
    let chapters = [
        &[0, 2, 0, 0, 0, 0, 0, 23][..],
        &[0, 0, 0, 16, 0, 0, 0, 20],
        &[0, 1, 0, 1, 0, 2, 0, 1],
    ];
    let chains = [
        &[0, 2, 0, 0, 0, 0, 0, 39][..],
        &[0x81, 0, 0, 0, 0, 0, 0, 24, 0x82, 0, 0, 0, 0, 0, 0, 32],
        &[0, 0, 1, 1, 0x02, 0x00, 0x00, 0x40],
        &[0, 0, 1, 1, 0x00, 0x04, 0x51, 0x40],
    ];
    let set = index_file([(0xc8, 1, chapters.concat()), (0xcc, 2, chains.concat())]);
    fs::create_dir_all(world.path("dvd/VIDEO_TS")).unwrap();
    fs::write(world.path("dvd/VIDEO_TS/VIDEO_TS.IFO"), main).unwrap();
    fs::write(world.path("dvd/VIDEO_TS/VTS_01_0.IFO"), set).unwrap();
}

/// An image of a DVD, like the ones `MakeMKV` makes. `flags` are those of its video.
fn fake_dvd(world: &World, name: &str, titles: &[&str], flags: u8) {
    let titles = format!("TITLES\n{}\nEND", titles.join("\n"));
    write_dvd_index(world, &titles);
    let mut video = vec![0; 2048 * 400];
    for sector in video.as_chunks_mut::<2048>().0 {
        sector[..4].copy_from_slice(&[0, 0, 1, 0xba]);
        sector[14..18].copy_from_slice(&[0, 0, 1, 0xe0]);
        sector[20] = flags;
    }
    fs::write(world.path("dvd/VIDEO_TS/VTS_01_1.VOB"), video).unwrap();
    for file in world.files("dvd") {
        make_old(&world.path(&format!("dvd/{file}")));
    }
    let image = world.path(&format!("home/Movies/backup/{name}.iso"));
    let made = Command::new("hdiutil")
        .args(["makehybrid", "-quiet", "-iso", "-udf", "-udf-version"])
        .args(["1.02", "-o"])
        .args([&image, &world.path("dvd")])
        .status();
    assert!(made.unwrap().success());
    make_old(&image);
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
    // Deleting a mounted image has crashed macOS, so nothing may stay behind, whatever happened.
    let mounted = Command::new("mount").output().unwrap();
    let home = world.path("");
    assert!(
        !String::from_utf8_lossy(&mounted.stdout).contains(home.to_str().unwrap()),
        "an image is still mounted"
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
    assert!(!world.exists("home/.cache/disc/Film (2024)"));
    assert!(!world.exists("home/Movies/disc"));
    assert!(
        world
            .read("home/.local/state/disc/Film (2024)/case.txt")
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

const DVD_TITLES: [&str; 3] = [
    "title 01 | 7200 | 5000000 | 1-20",
    // Too short by more than a match allows. The disc's index has the exact runtime.
    "title 02 | 284 | 1000000 | 1-2 | 291",
    "title 03 | 17 | 60000 | 1",
];

#[test]
fn a_movie_on_dvd() {
    let world = World::new();
    fake_dvd(&world, "Film (2024) [DVD]", &DVD_TITLES, 0x80);
    let image = "home/Movies/backup/Film (2024) [DVD].iso";
    let original = fs::read(world.path(image)).unwrap();
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(ok, "{said}");
    assert_eq!(
        world.files("nas/movies"),
        [
            ".staging/.ignore".to_owned(),
            format!("{FILM}/{FILM}.iso"),
            format!("{FILM}/featurettes/The Making Of - Part One.mkv"),
        ]
    );
    // It's the disc's own image, so it has to arrive as it was.
    let arrived = fs::read(world.path("nas/backup/Film (2024) [DVD].iso")).unwrap();
    assert!(arrived == original);
    assert_eq!(world.read("log/rips"), "title 02\n");
    assert!(!world.exists(image), "{said}");
}

/// A real disc ends right after the video, without the cover pictures that it lists.
#[test]
fn a_dvd_without_the_files_after_its_video() {
    let world = World::new();
    world.write("dvd/JACKET_P/J00___5L.MP2", "cover");
    fake_dvd(&world, "Film (2024) [DVD]", &DVD_TITLES, 0x80);
    let image = "home/Movies/backup/Film (2024) [DVD].iso";
    let mut original = fs::read(world.path(image)).unwrap();
    // hdiutil decides where files go. So have the image say that this one comes after everything
    // that's there, and that the disc goes on until its end.
    let end = u32::try_from(original.len() / 2048).unwrap();
    let name = b"J00___5L.MP2";
    let at = original
        .windows(name.len())
        .position(|w| w == name)
        .unwrap();
    original[at - 31..at - 27].copy_from_slice(&end.to_le_bytes());
    original[16 * 2048 + 80..][..4].copy_from_slice(&(end + 1).to_le_bytes());
    fs::write(world.path(image), &original).unwrap();
    make_old(&world.path(image));

    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(ok, "{said}");
    assert!(said.contains("ends before JACKET_P/J00___5L.MP2"), "{said}");
    let arrived = fs::read(world.path("nas/backup/Film (2024) [DVD].iso")).unwrap();
    assert!(arrived == original);
    assert_eq!(world.read("log/rips"), "title 02\n");
}

#[test]
fn a_dvd_that_is_no_use_is_refused() {
    let world = World::new();
    fake_dvd(&world, "Film (2024) [DVD]", &DVD_TITLES, 0xb0);
    let image = "home/Movies/backup/Film (2024) [DVD].iso";
    let path = world.path(image);
    let (ok, said) = disc(&world, &["backup", path.to_str().unwrap()], "", "");
    assert!(!ok && said.contains("copy-protected"), "{said}");

    let file = File::options().write(true).open(&path).unwrap();
    file.set_len(file.metadata().unwrap().len() / 2).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_hours(1))
        .unwrap();
    let (ok, said) = disc(&world, &["backup", path.to_str().unwrap()], "", "");
    assert!(!ok && said.contains("cut short"), "{said}");
    assert!(world.exists(image));
    assert_eq!(world.files("nas/backup"), [""; 0]);
}

/// Runs `disc rip`, which asks nothing.
fn rip(world: &World, name: &str) -> (bool, String) {
    let output = world.run(Command::new(env!("CARGO_BIN_EXE_disc")).args(["rip", name]));
    (output.status.success(), said(&output))
}

#[test]
fn a_blu_ray_from_the_drive_to_the_library() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES[..2]);
    fs::rename(
        world.path("home/Movies/backup/Film (2024) [UHD]"),
        world.path("drive"),
    )
    .unwrap();
    // The name is wrong about the kind of disc.
    let (ok, said) = rip(&world, "Film (2024) [BD]");
    assert!(ok, "{said}");
    assert!(
        said.contains("50%") && said.contains("Backup done"),
        "{said}"
    );
    let copy = "home/Movies/backup/Film (2024) [UHD]";
    assert_eq!(world.files("drive"), world.files(copy));
    assert_eq!(
        fs::read_dir(world.path("home/Movies/backup"))
            .unwrap()
            .count(),
        1,
        "nothing else is left behind"
    );

    // It can go on right away, without waiting to see if MakeMKV is done.
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(ok, "{said}");
    assert!(
        world
            .path(&format!("nas/movies/{FILM}/{FILM}.iso"))
            .is_file()
    );
}

#[test]
fn no_name_on_the_nas_has_an_apostrophe() {
    let world = World::new();
    fake_disc(&world, "Jo's Film (2024) [UHD]", &TITLES[..2]);
    let folder = "Jos Film (2024) [tmdbid-7]";
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "Jo's Film (2024)", "--extras", &list],
        "",
        &format!("{LINK}Go ahead? => y"),
    );
    assert!(ok, "{said}");
    assert_eq!(
        world.files("nas/movies"),
        [
            ".staging/.ignore".to_owned(),
            format!("{folder}/{folder}.iso"),
            format!("{folder}/featurettes/The Making Of - Part One.mkv"),
        ]
    );
    let isos = [
        "Jos Film (2024) [UHD].iso",
        "Jos Film (2024) [UHD].iso.sha256",
    ];
    assert_eq!(world.files("nas/backup"), isos);
    assert!(
        world
            .read(&format!("nas/backup/{}", isos[1]))
            .ends_with("  Jos Film (2024) [UHD].iso\n")
    );
    assert!(
        world
            .path(&format!("nas/movies/{folder}/{folder}.iso"))
            .is_file()
    );

    let sorted = "home/Movies/Other (2024) [tmdbid-8]";
    world.write(&format!("{sorted}/trailers/Jo's.mkv"), "video");
    make_old(&world.path(&format!("{sorted}/trailers/Jo's.mkv")));
    let path = world.path(sorted);
    let (ok, said) = disc(&world, &["send", path.to_str().unwrap()], "", "");
    assert!(!ok && said.contains("has an apostrophe"), "{said}");
}

#[test]
fn a_dvd_from_the_drive() {
    let world = World::new();
    fake_dvd(&world, "Film (2024) [DVD]", &DVD_TITLES, 0x80);
    let copy = world.path("home/Movies/backup/Film (2024) [DVD].iso");
    fs::create_dir(world.path("drive")).unwrap();
    fs::rename(&copy, world.path("drive/disc.iso")).unwrap();
    let (ok, said) = rip(&world, "Film (2024)");
    assert!(ok, "{said}");
    assert!(fs::read(&copy).unwrap() == fs::read(world.path("drive/disc.iso")).unwrap());
    assert_eq!(world.files("home/Movies/backup"), ["Film (2024) [DVD].iso"]);
}

#[test]
fn a_bad_copy_of_a_disc_is_kept_apart() {
    let world = World::new();
    let (ok, said) = rip(&world, "Film (2024)");
    assert!(!ok && said.contains("no disc"), "{said}");

    fake_disc(&world, "Film (2024) [BD]", &TITLES[..2]);
    let copy = "home/Movies/backup/Film (2024) [BD]";
    fs::rename(world.path(copy), world.path("drive")).unwrap();
    let problem = "Backup done but 1 files failed hash check";
    world.write("log/backup-says", problem);
    let (ok, said) = rip(&world, "Film (2024)");
    assert!(!ok && said.contains(problem), "{said}");
    assert!(!world.exists(copy));
    let apart = "home/Movies/backup/.disc-rip/Film (2024)";
    assert!(world.exists(&format!("{apart}/BDMV/index.bdmv")));
    assert!(said.contains(".disc-rip/Film (2024)"), "{said}");
    // The next try starts over.
    world.write(&format!("{apart}/BDMV/leftover"), "");

    fs::remove_file(world.path("log/backup-says")).unwrap();
    let (ok, said) = rip(&world, "Film (2024)");
    assert!(ok, "{said}");
    assert!(!world.exists("home/Movies/backup/.disc-rip"));
    assert_eq!(world.files("drive"), world.files(copy));

    // A copy that's there is never replaced.
    let index = format!("{copy}/BDMV/index.bdmv");
    world.write(&index, "INDX0200 mine");
    let (ok, said) = rip(&world, "Film (2024)");
    assert!(!ok && said.contains("is there already"), "{said}");
    assert_eq!(world.read(&index), "INDX0200 mine");
    // Another Blu-ray of the same set needs a name of its own.
    assert!(said.contains("\"Film (2024) Special Features\""), "{said}");
    let (ok, said) = rip(&world, "Film (2024) Special Features");
    assert!(ok, "{said}");
    assert!(world.exists("home/Movies/backup/Film (2024) Special Features [BD]/BDMV"));
}

#[test]
fn a_disc_that_macos_mistakes_for_the_last_one_is_not_copied() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [BD]", &TITLES[..2]);
    let copy = world.path("home/Movies/backup/Film (2024) [BD]");
    fs::rename(copy, world.path("drive")).unwrap();
    let old = world.path("Volumes/LAST_DISC");
    fs::create_dir_all(&old).unwrap();
    let mounts = format!("/dev/disk999 on {} (udf, local)\n", old.display());
    world.write("log/mounts", &mounts);
    let (ok, said) = rip(&world, "Film (2024)");
    assert!(!ok && said.contains("macOS still shows"), "{said}");
    assert!(
        said.contains("FAKE_DISC") && said.contains("LAST_DISC"),
        "{said}"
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
            format!("{show}/Season 01/{show} S01E01.mkv"),
            format!("{show}/Season 01/{show} S01E02.mkv"),
            format!("{show}/Season 01/{show} S01E03.mkv"),
            format!("{show}/Season 01/interviews/The Writer.mkv"),
        ]
    );
    assert_eq!(world.files("nas/backup").len(), 4);
}

#[test]
fn episodes_that_only_play_all_together() {
    let world = World::new();
    let show = "Show (2009) [tmdbid-9]";
    let name = "Show (2009) Disc 01 [BD]";
    // The second one also has its own playlist, and the files aren't numbered in order.
    fake_disc(
        &world,
        name,
        &[
            "00006.mpls | 1377 | 5000000000 | 2",
            "90000.mpls | 1376 | 5000000001 | 12",
            "90001.mpls | 1378 | 5000000002 | 0",
            "00014.mpls | 4136 | 15000000000 | 12,2,0,11",
        ],
    );
    let folder = world.path(&format!("home/Movies/backup/{name}/BDMV/PLAYLIST"));
    fs::create_dir_all(&folder).unwrap();
    let whole = playlist(&[(12, 1376), (2, 1377), (0, 1378), (11, 5)]);
    fs::write(folder.join("00014.mpls"), whole).unwrap();
    fs::write(folder.join("00006.mpls"), playlist(&[(2, 1377)])).unwrap();
    let list = list(&world);
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        "themoviedb.org link => https://www.themoviedb.org/tv/9\nGo ahead? => y",
    );
    assert!(ok, "{said}");
    let episode = |number: u32| {
        world.read(&format!(
            "nas/shows/{show}/Season 01/{show} S01E0{number}.mkv"
        ))
    };
    assert_eq!(episode(1), "1376.5\n");
    assert_eq!(episode(2), "1377.5\n");
    assert_eq!(episode(3), "1378.5\n");
    assert_eq!(world.files("nas/shows").len(), 4, "with .ignore");
}

#[test]
fn episodes_of_the_same_length() {
    let world = World::new();
    let show = "Show (2009) [tmdbid-9]";
    let name = "Show (2009) Disc 02 [BD]";
    fake_disc(
        &world,
        name,
        &[
            "00001.mpls | 1377 | 5000000000 | 1",
            "00002.mpls | 1377 | 5000000001 | 2",
            "00003.mpls | 1377 | 5000000002 | 3",
        ],
    );
    let backup = format!("home/Movies/backup/{name}/BDMV");
    fs::create_dir_all(world.path(&format!("{backup}/PLAYLIST"))).unwrap();
    for (clip, shows) in [(1, "three"), (2, "four"), (3, "five")] {
        let list = world.path(&format!("{backup}/PLAYLIST/{clip:05}.mpls"));
        fs::write(list, playlist(&[(clip, 1377)])).unwrap();
        let stream = format!("{backup}/STREAM/{clip:05}.m2ts");
        world.write(&stream, &format!("pictures={shows}"));
        make_old(&world.path(&stream));
    }
    // They all last equally long. The fourth is missing.
    let episode = |number| format!("nas/shows/{show}/Season 01/{show} S01E0{number}.mkv");
    for (number, shows) in [(1, "one"), (2, "two"), (3, "three"), (5, "five")] {
        world.write(
            &episode(number),
            &format!("format|duration=1377.4\npictures={shows}\n"),
        );
    }
    let list = list(&world);
    let (ok, said) = disc(&world, &["add", "--extras", &list], "", "Go ahead? => n");
    assert!(ok && said.contains("Nothing was changed"), "{said}");
    assert!(!world.exists(&episode(4)));
    let (ok, said) = disc(
        &world,
        &["add", "--extras", &list],
        "",
        "Go ahead? => what\nGo ahead? => e\nGo ahead? => y",
    );
    assert!(ok, "{said}");
    assert_eq!(
        said.matches("1 to rip, 1 ISOs to make").count(),
        2,
        "{said}"
    );
    assert_eq!(world.read(&episode(4)), "1377.5\n");
    assert!(world.read(&episode(3)).contains("pictures=three"));
    assert_eq!(world.files("nas/shows").len(), 6, "with .ignore");
}

/// The stand-in for ffmpeg believes what a file says about itself. This is the real one, reading
/// real videos.
#[test]
fn lookalikes_in_real_videos() {
    let world = World::new();
    world.use_real_ffmpeg();
    let show = "Show (2009) [tmdbid-9]";
    let name = "Show (2009) Disc 02 [BD]";
    let length = video::SECONDS;
    let titles = [
        ("00001.mpls", 1),
        ("00002.mpls", 2),
        ("00003.mpls", 3),
        ("00010.m2ts", 10),
        ("00011.m2ts", 11),
    ];
    let titles = titles
        .map(|(key, clip)| format!("{key} | {length} | {} | {clip}", 5_000_000_000_u64 + clip));
    fake_disc(&world, name, &titles.each_ref().map(String::as_str));

    let backup = format!("home/Movies/backup/{name}/BDMV");
    fs::create_dir_all(world.path(&format!("{backup}/PLAYLIST"))).unwrap();
    let season = format!("nas/shows/{show}/Season 01");
    fs::create_dir_all(world.path(&format!("{season}/featurettes"))).unwrap();
    for (clip, file) in [
        (1, format!("{show} S01E03")),
        // The library lacks the second one.
        (3, format!("{show} S01E05")),
        // The list has this name and runtime, and they fit the other extra just as well.
        (10, "featurettes/How It Was Made".to_owned()),
        // These aren't on the disc.
        (21, format!("{show} S01E01")),
        (22, format!("{show} S01E02")),
        (2, String::new()),
        (11, String::new()),
    ] {
        let stream = world.path(&format!("{backup}/STREAM/{clip:05}.m2ts"));
        video::on_disc(&stream, clip);
        if !file.is_empty() {
            video::rip(&stream, &world.path(&format!("{season}/{file}.mkv")));
        }
        if clip > 20 {
            fs::remove_file(stream).unwrap();
            continue;
        }
        make_old(&stream);
        if clip < 10 {
            let list = world.path(&format!("{backup}/PLAYLIST/{clip:05}.mpls"));
            // Some playlists say that they end long before the video does.
            let length = if clip == 3 { 150 } else { length };
            fs::write(list, playlist(&[(clip, length)])).unwrap();
        }
    }

    world.write("list.txt", "\"How It Was Made\" featurette (11:40)\n");
    let list = world.path("list.txt").to_str().unwrap().to_owned();
    let args = ["add", "--extras", &list, "--plan"];
    let (ok, said) = disc(&world, &args, "s|= ?.*|= skip|", "");
    let draft = world.read("home/.local/state/disc/Show (2009)/suggested.txt");
    let choice = |key: &str| {
        let line = draft.lines().find(|line| line.starts_with(key));
        line.and_then(|line| Some(line.split_once("= ")?.1.to_owned()))
    };
    let found = ["00001", "00002", "00003", "00010", "00011"].map(choice);
    let right = [
        "S01E03",
        "S01E04",
        "S01E05",
        "Season 01/featurettes/How It Was Made",
        "?",
    ];
    assert_eq!(
        found.each_ref().map(|found| found.as_deref()),
        right.map(Some),
        "{said}{draft}"
    );
    assert!(ok && said.contains("1 to rip"), "{said}");
}

#[test]
fn an_extra_that_the_library_has_under_another_name() {
    let world = World::new();
    let name = "Film (2024) [UHD]";
    fake_disc(&world, name, &TITLES[..3]);
    let backup = format!("home/Movies/backup/{name}/BDMV/STREAM");
    for (file, shows) in [("00076", "making"), ("00077", "teaser")] {
        let file = format!("{backup}/{file}.m2ts");
        world.write(&file, &format!("pictures={shows}"));
        make_old(&world.path(&file));
    }
    let extra = |path: &str| format!("nas/movies/{FILM}/{path}.mkv");
    // The first is the same video as one on the disc. The second only has the same name.
    world.write(
        &extra("interviews/How It Was Made"),
        "format|duration=291.4\npictures=making\n",
    );
    world.write(
        &extra("trailers/Teaser"),
        "format|duration=30.0\npictures=other\n",
    );
    world.write(
        "list.txt",
        "\"The Making Of\" featurette (4:52)\n\"Teaser\" trailer (8:00)\n",
    );
    let list = world.path("list.txt");
    let args = ["add", "--extras", list.to_str().unwrap(), "--plan"];
    let (_, said) = disc(&world, &args, "s|^#||", "go on editing => q");
    let draft = world.read("home/.local/state/disc/Film (2024)/suggested.txt");
    assert!(
        draft.contains("= interviews/How It Was Made"),
        "{said}{draft}"
    );
    assert!(
        draft.contains("a different video with this name"),
        "{draft}"
    );
    assert!(draft.contains("= ? trailers/Teaser"), "{draft}");
}

#[test]
fn a_finished_disc_can_be_read_again_from_the_nas() {
    let world = World::new();
    fake_disc(&world, "Film (2024) [UHD]", &TITLES);
    let list = list(&world);
    let args = ["add", "Film (2024)", "--extras", &list];
    let go = format!("{LINK}Go ahead? => y");
    let (ok, said) = disc(&world, &args, "s|= ?.*|= skip|", &go);
    assert!(ok, "{said}");
    assert!(said.contains("make the ISO"), "{said}");
    assert_eq!(world.files("home/Movies/backup"), [""; 0]);
    let iso = world.path("nas/backup/Film (2024) [UHD].iso");
    let made = fs::metadata(&iso).unwrap().modified().unwrap();

    // This time, the extra that was skipped is wanted.
    let edit = "s|^\\(00077.*\\)= .*|\\1= trailers/Teaser|";
    let (ok, said) = disc(&world, &args, edit, "Go ahead? => y");
    assert!(ok, "{said}");
    assert!(said.contains("1 to rip, 0 ISOs to make"), "{said}");
    assert!(world.exists(&format!("nas/movies/{FILM}/trailers/Teaser.mkv")));
    assert_eq!(world.read("log/rips"), "00076.m2ts\n00077.m2ts\n");
    assert_eq!(fs::metadata(&iso).unwrap().modified().unwrap(), made);
    assert_eq!(world.files("nas/backup").len(), 2);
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
    assert_eq!(world.files("home/.cache/disc/isos"), [""; 0]);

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
    assert!(world.exists("home/.cache/disc/Film (2024)/isos/Film (2024) [UHD].iso"));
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
