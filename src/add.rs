//! `disc add`: from finished `MakeMKV` backups to a movie or show in the library.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use clap::Args;
use regex::Regex;
use tempfile::TempDir;

use crate::ask;
use crate::case::Case;
use crate::disc::{DiscName, Format, backup_name, backup_path, check_backup};
use crate::draft::{self, Choices, Item};
use crate::dvd;
use crate::extras::{self, Extra};
use crate::iso::Mounted;
use crate::known::{self, Videos};
use crate::library::{self, Shelf};
use crate::makemkv::{self, Source};
use crate::nas::{Nas, media};
use crate::ship::Job;
use crate::state;
use crate::suggest::{self, Disc, Library};
use crate::text::{pattern, without_apostrophes};

#[derive(Args)]
pub struct Add {
    /// The movie or show, as in "Some Film (2024)". Not needed if it's the only one there
    title: Option<String>,

    /// Where the `MakeMKV` backups are [default: ~/Movies/backup]
    #[arg(long, value_name = "FOLDER")]
    from: Option<PathBuf>,

    /// Read the extras list from a file instead of the clipboard
    #[arg(long, value_name = "FILE")]
    extras: Option<PathBuf>,

    /// Ask for the extras list again, even if there's one from last time
    #[arg(long)]
    new_list: bool,

    /// Stop after the draft, without ripping or sending anything
    #[arg(long)]
    plan: bool,

    /// The NAS, as ssh knows it
    #[arg(long, default_value = "nas")]
    host: String,
}

/// The backup folders in `root`, with what their names say.
fn backups(root: &Path) -> Result<Vec<(String, DiscName)>> {
    let entries =
        fs::read_dir(root).with_context(|| format!("couldn't open {}", root.display()))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Some(folder) = backup_name(&entry.path())
            && let Some(name) = DiscName::parse(&folder)
        {
            found.push((folder, name));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(twice) = found.windows(2).find(|pair| pair[0].0 == pair[1].0) {
        bail!(
            "{} is there as a folder and as an .iso; remove one",
            twice[0].0
        );
    }
    Ok(found)
}

/// Keeps the backups of one title, asking for nothing unless it's unclear which.
fn choose(
    backups: Vec<(String, DiscName)>,
    wanted: Option<&str>,
    root: &Path,
) -> Result<Vec<(String, DiscName)>> {
    let mut titles: Vec<_> = backups.iter().map(|(_, name)| name.title.clone()).collect();
    titles.dedup();
    let title = match (wanted, &titles[..]) {
        (_, []) => bail!(
            "there are no backups in {} named like \"Some Film (2024) [UHD]\"",
            root.display()
        ),
        (Some(wanted), _) => titles
            .iter()
            .find(|title| title.eq_ignore_ascii_case(wanted.trim()))
            .with_context(|| {
                format!(
                    "no backup of \"{wanted}\" in {}. There is:\n  {}",
                    root.display(),
                    titles.join("\n  ")
                )
            })?,
        (None, [only]) => only,
        (None, _) => bail!("which one?\n  {}", titles.join("\n  ")),
    };
    Ok(backups
        .into_iter()
        .filter(|(_, name)| name.title == *title)
        .collect())
}

fn scan(root: &Path, backups: Vec<(String, DiscName)>) -> Result<Vec<Disc>> {
    let mut discs = Vec::new();
    for (folder, mut name) in backups {
        println!("Reading {folder}");
        let path = backup_path(root, &folder);
        let format = check_backup(&path).with_context(|| format!("can't use {folder}"))?;
        name.check_format(format)
            .with_context(|| format!("can't use {folder}"))?;
        name.format = Some(format);
        let mut titles = makemkv::scan(&Source::with_parts(&path)?)
            .with_context(|| format!("couldn't read {folder}"))?;
        if format == Format::Dvd {
            dvd::correct_runtimes(&path, &mut titles);
        }
        discs.push(Disc {
            folder,
            name,
            titles,
        });
    }
    Ok(discs)
}

/// The ISOs on the NAS, opened over the network so that they look like backups on this Mac.
struct OnNas {
    /// Links to the discs, under their names.
    root: TempDir,
    /// Closes them again in the end.
    _open: Vec<Mounted>,
}

impl OnNas {
    /// Opens the discs of one title, or returns nothing if the NAS has none.
    fn open(nas: &Nas, title: &str) -> Result<Option<Self>> {
        let list = nas.run(&format!("ls {}/backup", media()))?;
        let isos: Vec<_> = list
            .lines()
            .filter_map(|file| Some((file, DiscName::parse(file.strip_suffix(".iso")?)?)))
            .filter(|(_, name)| name.title.eq_ignore_ascii_case(title.trim()))
            .collect();
        if isos.is_empty() {
            return Ok(None);
        }
        println!("There's no backup of it on this Mac, so this uses the ISOs on the NAS");
        let share = env::var("DISC_SHARE").unwrap_or_else(|_| "/Volumes/media".to_owned());
        let share = Path::new(&share).join("backup");
        let root = tempfile::tempdir()?;
        let mut open = Vec::new();
        for (file, name) in isos {
            let iso = share.join(file);
            if !iso.is_file() {
                bail!(
                    "{} isn't there. Connect to the NAS's media folder in Finder, then try again",
                    iso.display()
                );
            }
            let stem = file.strip_suffix(".iso").unwrap_or(file);
            if name.format == Some(Format::Dvd) {
                symlink(iso, root.path().join(file))?;
                continue;
            }
            Mounted::check_unused(&iso)?;
            let disc = Mounted::new(&iso)?;
            symlink(disc.folder(), root.path().join(stem))?;
            open.push(disc);
        }
        Ok(Some(Self { root, _open: open }))
    }
}

static TMDB: LazyLock<Regex> = LazyLock::new(|| pattern(r"themoviedb\.org/(movie|tv)/(\d+)"));

/// Reads a TMDB link: which library it belongs in, and its number.
fn parse_tmdb(link: &str) -> Option<(Library, String)> {
    let found = TMDB.captures(link)?;
    let library = if &found[1] == "movie" {
        Library::Movies
    } else {
        Library::Shows
    };
    Some((library, found[2].to_owned()))
}

/// The title's place in the library: the one it has, or a new one.
fn shelf(nas: &Nas, title: &str, state: &Path) -> Result<Shelf> {
    println!("Looking for {title} in the library");
    if let Some(shelf) = library::find(nas, title)? {
        println!("Found it: {}/{}", shelf.library.folder(), shelf.folder);
        return Ok(shelf);
    }
    let saved = state.join("tmdb.txt");
    let mut link = fs::read_to_string(&saved).unwrap_or_default();
    loop {
        if let Some((library, id)) = parse_tmdb(&link) {
            fs::write(&saved, &link)?;
            return Ok(Shelf {
                library,
                folder: format!("{title} [tmdbid-{id}]"),
                files: BTreeSet::new(),
            });
        }
        if !link.is_empty() {
            println!("That isn't a link like https://www.themoviedb.org/movie/693134");
        }
        link = ask::ask("It's new. Paste its themoviedb.org link:")?;
    }
}

/// The extras list, from a file, from last time, or from the clipboard.
fn listed_extras(options: &Add, state: &Path) -> Result<Vec<Extra>> {
    let saved = state.join("extras.txt");
    if let Some(file) = &options.extras {
        let text = fs::read_to_string(file)
            .with_context(|| format!("couldn't read {}", file.display()))?;
        fs::write(&saved, text)?;
    } else if options.new_list || !saved.exists() {
        println!("\nCopy the extras list from the disc's page on dvdcompare.net.");
        loop {
            let answer = ask::ask("Press Enter once it's copied, or type s to do without:")?;
            // The list may have been pasted here, in which case it's on the clipboard too.
            ask::drop_typed_ahead();
            if answer.eq_ignore_ascii_case("s") {
                fs::write(&saved, "")?;
                break;
            }
            let text = ask::clipboard()?;
            if !extras::parse(&text).is_empty() {
                fs::write(&saved, text)?;
                break;
            }
            let start: String = text.trim().chars().take(60).collect();
            println!("There are no runtimes in what you copied, which starts: {start}");
        }
    }
    let extras = extras::parse(&fs::read_to_string(&saved)?);
    println!("{} extras with a runtime on the list", extras.len());
    Ok(extras)
}

/// What was changed by hand in an earlier draft, compared with what was suggested then.
fn earlier_choices(state: &Path, discs: &[Disc]) -> Choices {
    let read = |name: &str| {
        let text = fs::read_to_string(state.join(name)).unwrap_or_default();
        draft::parse(&text, discs).0
    };
    let suggested = read("suggested.txt");
    let mut choices = read("draft.txt");
    choices.retain(|title, choice| suggested.get(title) != Some(choice));
    choices
}

/// Has the draft edited until everything in it is settled.
fn settle(draft: &Path, discs: &[Disc], shelf: &Shelf) -> Result<(Choices, Vec<Item>)> {
    loop {
        ask::edit(draft)?;
        let (choices, errors) = draft::parse(&fs::read_to_string(draft)?, discs);
        let problems = if errors.is_empty() {
            match draft::resolve(discs, &choices, shelf) {
                Ok(items) => return Ok((choices, items)),
                Err(problems) => problems,
            }
        } else {
            errors
        };
        println!("\nNot settled yet:");
        for problem in problems.iter().take(12) {
            println!("  {problem}");
        }
        if problems.len() > 12 {
            println!("  and {} more", problems.len() - 12);
        }
        if ask::ask("Press Enter to go on editing, or type q to stop here:")?
            .eq_ignore_ascii_case("q")
        {
            bail!("stopped. Your edits are saved, so run the same command to go on");
        }
    }
}

/// Says what will happen. `on_nas` are the ISOs that are there already.
fn print_plan(items: &[Item], discs: &[Disc], shelf: &Shelf, on_nas: &BTreeSet<String>) {
    println!("\nFor the library:");
    let mut rips = 0;
    // In the order of the library, where a wrong number stands out.
    let mut items: Vec<_> = items.iter().collect();
    items.sort_by_key(|item| &item.path);
    for item in items {
        let title = &discs[item.disc].titles[item.title];
        let how = if shelf.has(&item.path) {
            "already there"
        } else if item.from_iso {
            "link to the ISO"
        } else {
            rips += 1;
            "rip"
        };
        println!(
            "  {how:<16}{:>8}  {}/{}",
            makemkv::clock(title.seconds),
            shelf.library.folder(),
            item.path
        );
    }
    println!("\nFull discs:");
    let mut to_make = 0;
    for iso in discs.iter().map(Disc::iso) {
        let how = if on_nas.contains(&iso) {
            "already there"
        } else {
            to_make += 1;
            "make the ISO"
        };
        println!("  {how:<16}{:>8}  backup/{iso}", "");
    }
    println!("\n{rips} to rip, {to_make} ISOs to make");
}

/// Keeps what was decided in the form of a test, for `tests/cases/`.
fn save_case(state: &Path, case: &Case) -> Result<()> {
    let (text, wrong) = case.render()?;
    let file = state.join("case.txt");
    fs::write(&file, text)?;
    if !wrong.is_empty() {
        println!("\nYou changed some of the suggestions:");
        for change in &wrong {
            println!("  {change}");
        }
        println!(
            "If disc should have known better, copy {} into",
            file.display()
        );
        println!("tests/cases/ in the disc-backup repo, so the fix can be tested.");
    }
    Ok(())
}

pub fn run(options: &Add) -> Result<()> {
    let nas = Nas::find(&options.host);
    let mut root = match &options.from {
        Some(folder) => folder.clone(),
        None => state::movies()?.join("backup"),
    };
    let mut found = backups(&root)?;
    let wanted = options.title.as_deref().map(without_apostrophes);
    let is_here = |title: &str| {
        let mut names = found.iter().map(|(_, name)| &name.title);
        names.any(|name| name.eq_ignore_ascii_case(title.trim()))
    };
    let on_nas = match wanted.as_deref() {
        Some(title) if options.from.is_none() && !is_here(title) => OnNas::open(&nas, title)?,
        _ => None,
    };
    if let Some(on_nas) = &on_nas {
        on_nas.root.path().clone_into(&mut root);
        found = backups(&root)?;
    }
    let chosen = choose(found, wanted.as_deref(), &root)?;
    let title = chosen
        .first()
        .map(|(_, name)| name.title.clone())
        .context("no backups")?;
    let state = state::answers()?.join(&title);
    fs::create_dir_all(&state)?;

    let shelf = shelf(&nas, &title, &state)?;
    let mut discs = scan(&root, chosen)?;
    suggest::sort_discs(&mut discs, shelf.library);
    let listed = listed_extras(options, &state)?;

    let mut videos = Videos::read(&nas, &shelf)?;
    let mut known = videos.find(&nas, shelf.library, &root, &discs)?;
    let mut suggestions = suggest::suggest(&discs, &shelf, &known, &listed);
    videos.find_by_name(&mut known, &shelf, &discs, &suggestions);
    known::apply(&known, &shelf, &discs, &mut suggestions);
    let earlier = earlier_choices(&state, &discs);
    let render = |choices: &Choices| draft::render(&root, &discs, &suggestions, choices, &shelf);
    let draft = state.join("draft.txt");
    fs::write(state.join("suggested.txt"), render(&Choices::new()))?;
    fs::write(&draft, render(&earlier))?;

    let isos = nas.run(&format!("ls {}/backup", media()))?;
    let isos = isos.lines().map(ToOwned::to_owned).collect();
    let mut case = Case {
        about: String::new(),
        shelf,
        discs,
        known,
        list: fs::read_to_string(state.join("extras.txt"))?,
        answers: Choices::new(),
        known_wrong: BTreeSet::new(),
    };
    let items = loop {
        let (answers, items) = settle(&draft, &case.discs, &case.shelf)?;
        print_plan(&items, &case.discs, &case.shelf, &isos);
        case.answers = answers;
        save_case(&state, &case)?;
        if options.plan {
            return Ok(());
        }
        match go_ahead()? {
            Go::Ahead => break items,
            Go::Back => {}
            Go::Nowhere => {
                println!(
                    "\nNothing was changed. Your answers are saved, so run the same command to go on"
                );
                return Ok(());
            }
        }
    };
    let job = Job {
        nas: &nas,
        tools: &state::tools()?,
        shelf: &case.shelf,
        discs: &case.discs,
        items: &items,
        root: &root,
        from_nas: on_nas.is_some(),
        work: &state::work()?.join(&title),
    };
    job.run()?;
    println!("\nDone: {title} is in the library");
    Ok(())
}

enum Go {
    Ahead,
    /// To the draft, to change something.
    Back,
    Nowhere,
}

fn go_ahead() -> Result<Go> {
    loop {
        let answer = ask::ask("\nGo ahead? [Y/n, or e to edit the draft again]")?;
        match answer.to_lowercase().as_str() {
            "" | "y" | "yes" => return Ok(Go::Ahead),
            "e" | "edit" => return Ok(Go::Back),
            "n" | "no" => return Ok(Go::Nowhere),
            _ => println!("That's not one of the answers"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tmdb_links() {
        assert_eq!(
            parse_tmdb("https://www.themoviedb.org/movie/693134-dune-part-two?language=en-US"),
            Some((Library::Movies, "693134".to_owned()))
        );
        assert_eq!(
            parse_tmdb("www.themoviedb.org/tv/21510"),
            Some((Library::Shows, "21510".to_owned()))
        );
        assert_eq!(parse_tmdb("693134"), None);
    }

    #[test]
    fn picks_the_backups_of_one_title() {
        let folders = [
            "A Film (2001) [BD]",
            "A Film (2001) [UHD]",
            "B Film (2002) [BD]",
        ];
        let all: Vec<_> = folders
            .iter()
            .map(|folder| ((*folder).to_owned(), DiscName::parse(folder).unwrap()))
            .collect();
        let root = Path::new("/backups");
        let picked = choose(all.clone(), Some("a film (2001)"), root).unwrap();
        assert_eq!(picked.len(), 2);
        assert!(choose(all.clone(), None, root).is_err());
        assert!(choose(all, Some("C Film (2003)"), root).is_err());
    }
}
