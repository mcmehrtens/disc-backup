//! `disc add`: from finished `MakeMKV` backups to a movie or show in the library.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use clap::Args;
use regex::Regex;

use crate::ask;
use crate::disc::{DiscName, check_backup};
use crate::draft::{self, Choices, Item};
use crate::extras::{self, Extra};
use crate::library::{self, Shelf};
use crate::makemkv;
use crate::suggest::{self, Disc, Library};
use crate::text::pattern;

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

    /// The NAS, as ssh knows it
    #[arg(long, default_value = "nas")]
    host: String,
}

fn movies_folder() -> Result<PathBuf> {
    let home = std::env::home_dir().context("couldn't find your home folder")?;
    Ok(home.join("Movies"))
}

/// The backup folders in `root`, with what their names say.
fn backups(root: &Path) -> Result<Vec<(String, DiscName)>> {
    let entries =
        fs::read_dir(root).with_context(|| format!("couldn't open {}", root.display()))?;
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Ok(folder) = entry.file_name().into_string()
            && entry.file_type()?.is_dir()
            && let Some(name) = DiscName::parse(&folder)
        {
            found.push((folder, name));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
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
        let path = root.join(&folder);
        let format = check_backup(&path).with_context(|| format!("can't use {folder}"))?;
        if name.format.is_some_and(|named| named != format) {
            bail!(
                "{folder} is really a {} disc, so rename the folder",
                format.tag()
            );
        }
        name.format = Some(format);
        let titles = makemkv::scan(&path).with_context(|| format!("couldn't read {folder}"))?;
        discs.push(Disc {
            folder,
            name,
            titles,
        });
    }
    Ok(discs)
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
fn shelf(host: &str, title: &str, state: &Path) -> Result<Shelf> {
    println!("Looking for {title} in the library");
    if let Some(shelf) = library::find(host, title)? {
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
                files: std::collections::BTreeSet::new(),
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
fn settle(draft: &Path, discs: &[Disc], shelf: &Shelf) -> Result<Vec<Item>> {
    loop {
        ask::edit(draft)?;
        let (choices, errors) = draft::parse(&fs::read_to_string(draft)?, discs);
        let problems = if errors.is_empty() {
            match draft::resolve(discs, &choices, shelf) {
                Ok(items) => return Ok(items),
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

fn print_plan(items: &[Item], discs: &[Disc], shelf: &Shelf) {
    println!("\nFor the library:");
    let mut rips = 0;
    for item in items {
        let title = &discs[item.disc].titles[item.title];
        let how = if item.from_iso {
            "link to the ISO"
        } else if shelf.has(&item.path) {
            "already there"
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
    println!("{rips} to rip, and {} ISOs to make", discs.len());
}

pub fn run(options: &Add) -> Result<()> {
    let movies = movies_folder()?;
    let root = options
        .from
        .clone()
        .unwrap_or_else(|| movies.join("backup"));
    let chosen = choose(backups(&root)?, options.title.as_deref(), &root)?;
    let title = chosen
        .first()
        .map(|(_, name)| name.title.clone())
        .context("no backups")?;
    let state = movies.join("disc").join(&title);
    fs::create_dir_all(&state)?;

    let mut discs = scan(&root, chosen)?;
    let shelf = shelf(&options.host, &title, &state)?;
    suggest::sort_discs(&mut discs, shelf.library);
    let listed = listed_extras(options, &state)?;

    let suggestions = suggest::suggest(&discs, shelf.library, &listed, &|season| {
        shelf.next_episode(season)
    });
    let earlier = earlier_choices(&state, &discs);
    let render = |choices: &Choices| draft::render(&root, &discs, &suggestions, choices, &shelf);
    let draft = state.join("draft.txt");
    fs::write(state.join("suggested.txt"), render(&Choices::new()))?;
    fs::write(&draft, render(&earlier))?;

    let items = settle(&draft, &discs, &shelf)?;
    print_plan(&items, &discs, &shelf);
    println!("\nThis version stops here: ripping and uploading come next.");
    Ok(())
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
