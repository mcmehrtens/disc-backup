//! `nas-stage` and `nas-fix-perms`, against a folder that plays the NAS.

mod common;

use std::os::unix::fs::symlink;

use common::{HOST, World};

const FILM: &str = "Film (2024) [tmdbid-1]";

/// Puts files where rsync would, then publishes them.
fn publish(world: &World, library: &str, folder: &str, files: &[&str]) -> (bool, String) {
    let stage = stage(world, library, folder);
    for file in files {
        let file = format!("{stage}/new/{folder}/{file}");
        world.write(file.strip_prefix("/").unwrap(), "new");
    }
    let library = world.path(library);
    world.script(
        "nas-stage",
        &[HOST, library.to_str().unwrap(), "publish", folder],
    )
}

fn stage(world: &World, library: &str, folder: &str) -> String {
    let path = world.path(library);
    let run = |command| {
        world.script(
            "nas-stage",
            &[HOST, path.to_str().unwrap(), command, folder],
        )
    };
    let (ok, said) = run("begin");
    assert!(ok, "{said}");
    let (_, stage) = run("path");
    let root = world.path("");
    let root = root.to_str().unwrap().trim_end_matches('/');
    stage.trim().strip_prefix(root).unwrap().to_owned()
}

#[test]
fn a_new_movie_appears_whole() {
    let world = World::new();
    let film = format!("{FILM}.mkv");
    let (ok, said) = publish(&world, "nas/movies", FILM, &[&film, "trailers/Teaser.mkv"]);
    assert!(ok, "{said}");
    assert_eq!(
        world.files("nas/movies"),
        [
            ".staging/.ignore".to_owned(),
            format!("{FILM}/{film}"),
            format!("{FILM}/trailers/Teaser.mkv"),
        ]
    );
}

#[test]
fn a_new_movie_without_a_film_is_held_back() {
    let world = World::new();
    let (ok, said) = publish(&world, "nas/movies", FILM, &["trailers/Teaser.mkv"]);
    assert!(!ok);
    assert!(said.contains("no movie file"), "{said}");
    assert!(!world.exists(&format!("nas/movies/{FILM}")));
}

#[test]
fn a_show_needs_no_film() {
    let world = World::new();
    let episode = "Season 01/Show S01E01.mkv";
    let (ok, said) = publish(&world, "nas/shows", "Show", &[episode]);
    assert!(ok, "{said}");
    assert!(world.exists("nas/shows/Show/Season 01/Show S01E01.mkv"));
}

#[test]
fn a_movie_can_be_a_link_to_its_iso() {
    let world = World::new();
    let link = |world: &World| {
        let stage = stage(world, "nas/movies", FILM);
        world.write(&format!("{stage}/new/{FILM}/trailers/a.mkv")[1..], "new");
        let link = world.path(&format!("{stage}/new/{FILM}/{FILM}.iso")[1..]);
        symlink("../../backup/Film (2024) [UHD].iso", link).unwrap();
        publish(world, "nas/movies", FILM, &[])
    };
    let (ok, said) = link(&world);
    assert!(!ok, "the ISO isn't there yet");
    assert!(said.contains("which isn't there"), "{said}");
    assert!(!world.exists(&format!("nas/movies/{FILM}")));

    let world = World::new();
    world.write("nas/backup/Film (2024) [UHD].iso", "disc");
    let (ok, said) = link(&world);
    assert!(ok, "{said}");
    assert_eq!(world.read(&format!("nas/movies/{FILM}/{FILM}.iso")), "disc");
}

#[test]
fn more_extras_join_a_movie_that_is_there() {
    let world = World::new();
    world.write(&format!("nas/movies/{FILM}/{FILM}.mkv"), "old");
    world.write(&format!("nas/movies/{FILM}/trailers/Teaser.mkv"), "old");
    let (ok, said) = publish(&world, "nas/movies", FILM, &["trailers/Trailer.mkv"]);
    assert!(ok, "{said}");
    assert_eq!(
        world.read(&format!("nas/movies/{FILM}/trailers/Teaser.mkv")),
        "old"
    );
    assert_eq!(
        world.read(&format!("nas/movies/{FILM}/trailers/Trailer.mkv")),
        "new"
    );
}

#[test]
fn a_half_sent_file_stops_publishing() {
    let world = World::new();
    let film = format!("{FILM}.mkv");
    let half = ".rsync-partial/other.mkv";
    let (ok, said) = publish(&world, "nas/movies", FILM, &[&film, half]);
    assert!(!ok);
    assert!(said.contains("only partly sent"), "{said}");
}

#[test]
fn permissions_are_what_the_library_passes_on() {
    let world = World::new();
    let film = format!("nas/movies/{FILM}");
    world.write(&format!("{film}/{FILM}.mkv"), "film");
    world.write("nas/backup/Howl's [BD].iso", "disc");
    symlink("elsewhere", world.path(&format!("{film}/link.iso"))).unwrap();
    let path = |relative: &str| world.path(relative).to_str().unwrap().to_owned();
    let (ok, said) = world.script(
        "nas-fix-perms",
        &[
            HOST,
            &path("nas/movies"),
            &path(&film),
            "--",
            &path("nas/backup"),
            &path("nas/backup/Howl's [BD].iso"),
        ],
    );
    assert!(ok, "{said}");
    let folder = "owner@:rwxpDdaARWcCos:fd----I:allow,\
                  group:builtin_administrators:rwxpDdaARWcCos:fd----I:allow,\
                  user:jellyfin:r-x---a-R-c---:fd----I:allow";
    let inherited = folder.replace("fd----I", "------I");
    let acl = world.read("log/acl");
    let mut set: Vec<_> = acl.lines().map(ToOwned::to_owned).collect();
    set.sort();
    let mut expected = [
        format!("{}\t{inherited}", path("nas/backup/Howl's [BD].iso")),
        format!("{}\t{folder}", path(&film)),
        format!("{}\t{inherited}", path(&format!("{film}/{FILM}.mkv"))),
    ];
    expected.sort();
    assert_eq!(set, expected, "links have no permissions of their own");
    assert_eq!(world.read("log/ssh").lines().count(), 1, "one connection");
    // Asking for a password would stop everything until someone comes back.
    assert_eq!(world.read("log/sudo"), "");
}

#[test]
fn permissions_are_only_set_inside_the_library() {
    let world = World::new();
    world.write("nas/backup/a.iso", "disc");
    let path = |relative: &str| world.path(relative).to_str().unwrap().to_owned();
    let refused = [
        path("nas/backup/a.iso"),
        path("nas/movies"),
        path("nas/movies/../backup/a.iso"),
        path("nas/movies/missing"),
    ];
    for target in refused {
        let (ok, said) = world.script("nas-fix-perms", &[HOST, &path("nas/movies"), &target]);
        assert!(!ok, "{target}: {said}");
    }
    assert_eq!(world.read("log/acl"), "");
}
