//! Small helpers for text.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// Compiles a pattern that's written into the program.
#[expect(
    clippy::expect_used,
    reason = "a bad pattern is a bug that the tests hit"
)]
pub fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern should be valid")
}

static Q_AND_A: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\bQ ?[&+] ?A\b"));
static PLUS_AT_END: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\w)\+(\s|$)"));

/// Turns a title into a file name in the library's style: `Captain's Log: Part 1/2` becomes
/// `Captains Log - Part 1-2`.
pub fn file_name(title: &str) -> String {
    let title = Q_AND_A.replace_all(title, "Q and A");
    let title = PLUS_AT_END.replace_all(&title, "$1 Plus$2");
    let mut name = String::with_capacity(title.len());
    for c in title.chars() {
        match c {
            ':' => name.push_str(" - "),
            '+' => name.push_str(" and "),
            '/' | '\\' | '|' => name.push('-'),
            c if is_apostrophe(c) => {}
            '"' | '“' | '”' | '?' | '*' | '<' | '>' | '#' => {}
            '…' => name.push_str("..."),
            c if c.is_control() => name.push(' '),
            c => name.push(c),
        }
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    // A leading dot would hide the file.
    name.trim_start_matches('.').trim().to_owned()
}

/// Whether it's an apostrophe, straight or curly. No name on the NAS has one.
pub fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '’' | '‘')
}

/// Takes the apostrophes out of a title: `Howl's Moving Castle` becomes `Howls Moving Castle`.
pub fn without_apostrophes(title: &str) -> String {
    title.replace(is_apostrophe, "")
}

/// Quotes text for a shell.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Adds to the end of a path's file name.
pub fn join_name(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote("Howl's"), r"'Howl'\''s'");
    }

    #[test]
    fn file_names_follow_the_library() {
        assert_eq!(
            file_name("Deeper Into the Desert: The Sounds of Dune"),
            "Deeper Into the Desert - The Sounds of Dune"
        );
        assert_eq!(file_name("Captain’s Log"), "Captains Log");
        assert_eq!(file_name("Trailer #1"), "Trailer 1");
        assert_eq!(file_name("Q+A with the Cast"), "Q and A with the Cast");
        assert_eq!(file_name("Cast Q&A"), "Cast Q and A");
        assert_eq!(file_name("Sound + Vision"), "Sound and Vision");
        assert_eq!(file_name("Disney+ Promo"), "Disney Plus Promo");
        assert_eq!(file_name("Black & White"), "Black & White");
        assert_eq!(file_name("  Who's There? 1/2 "), "Whos There 1-2");
        assert_eq!(file_name("…and Then"), "and Then");
    }
}
