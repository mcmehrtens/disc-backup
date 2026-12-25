//! Small helpers for text.

use std::path::{Path, PathBuf};

use regex::Regex;

/// Compiles a pattern that's written into the program.
#[expect(
    clippy::expect_used,
    reason = "a bad pattern is a bug that the tests hit"
)]
pub fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern should be valid")
}

/// Turns a title into a file name in the library's style: `Captain's Log: Part 1/2` becomes
/// `Captains Log - Part 1-2`.
pub fn file_name(title: &str) -> String {
    let mut name = String::with_capacity(title.len());
    for c in title.chars() {
        match c {
            ':' => name.push_str(" - "),
            '/' | '\\' | '|' => name.push('-'),
            '\'' | '’' | '‘' | '"' | '“' | '”' | '?' | '*' | '<' | '>' => {}
            '…' => name.push_str("..."),
            c if c.is_control() => name.push(' '),
            c => name.push(c),
        }
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    // A leading dot would hide the file.
    name.trim_start_matches('.').trim().to_owned()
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
        assert_eq!(file_name("  Who's There? 1/2 "), "Whos There 1-2");
        assert_eq!(file_name("…and Then"), "and Then");
    }
}
