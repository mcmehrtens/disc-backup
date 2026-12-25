//! Questions, the clipboard and the editor.

use std::env;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::process::Command;
use std::thread::sleep;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustix::termios::{QueueSelector, tcflush};

/// Asks a question and returns the answer, trimmed.
pub fn ask(question: &str) -> Result<String> {
    if !io::stdin().is_terminal() {
        bail!("this has to run in a terminal, because it asks questions");
    }
    print!("{question} ");
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer)? == 0 {
        bail!("stopped");
    }
    Ok(answer.trim().to_owned())
}

/// Drops anything typed ahead, so that pasting a whole list where one line was expected
/// doesn't answer the questions after it.
pub fn drop_typed_ahead() {
    sleep(Duration::from_millis(300));
    // Without a terminal there's nothing to drop.
    _ = tcflush(io::stdin(), QueueSelector::IFlush);
}

/// Reads the clipboard. Pasting into the terminal instead would lose very long lines.
pub fn clipboard() -> Result<String> {
    let output = Command::new("pbpaste")
        .env("LC_CTYPE", "UTF-8")
        .output()
        .context("couldn't read the clipboard with pbpaste")?;
    Ok(String::from_utf8_lossy(&output.stdout).replace('\r', "\n"))
}

/// Opens a file in the editor and waits for it to close.
pub fn edit(path: &Path) -> Result<()> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|name| env::var(name).ok())
        .find(|editor| !editor.trim().is_empty())
        .unwrap_or_else(|| "nano".to_owned());
    // Through a shell, because the setting can include options, as in `zed --wait`.
    let status = Command::new("sh")
        .args(["-c", &format!("{editor} \"$1\""), "sh"])
        .arg(path)
        .status()
        .with_context(|| format!("couldn't start {editor}"))?;
    if !status.success() {
        bail!("{editor} reported a problem, so nothing was changed");
    }
    Ok(())
}
