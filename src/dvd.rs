//! Reads the exact runtimes of a DVD's titles from its index files.
//!
//! `MakeMKV` drops the fraction of a second at the end of every cell, so its runtimes for DVDs
//! come out short: by 14 seconds for an extra with 38 chapters. That's too far off to match
//! anything on a list.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::iso;
use crate::makemkv::Title;

const SECTOR: usize = 2048;

fn byte(data: &[u8], at: usize) -> Option<usize> {
    data.get(at).copied().map(usize::from)
}

fn number16(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(usize::from(u16::from_be_bytes(*bytes)))
}

fn number32(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..)?.first_chunk()?;
    usize::try_from(u32::from_be_bytes(*bytes)).ok()
}

/// A part of the file, found by the sector number that's written at `at`.
fn table(data: &[u8], at: usize) -> Option<&[u8]> {
    data.get(number32(data, at)?.checked_mul(SECTOR)?..)
}

/// Decodes a playback time to milliseconds. Its digits are written as in 0x59 for 59.
fn milliseconds(time: [u8; 4]) -> u64 {
    let digits = |byte: u8| u64::from(byte >> 4) * 10 + u64::from(byte & 0xf);
    let [hours, minutes, seconds, frames] = time;
    let whole = (digits(hours) * 60 + digits(minutes)) * 60 + digits(seconds);
    let frame = digits(frames & 0x3f);
    if frames >> 6 == 1 {
        whole * 1000 + frame * 40
    } else {
        // It counts 30 frames to the second, but plays 29.97.
        (whole * 30 + frame) * 1001 / 30
    }
}

/// The runtime of one title in a title set.
fn runtime(set: &[u8], title: usize) -> Option<u64> {
    let chapters = table(set, 0xc8)?;
    let programs = table(set, 0xcc)?;
    let start = number32(chapters, 8 + 4 * title.checked_sub(1)?)?;
    let end = if title < number16(chapters, 0)? {
        number32(chapters, 8 + 4 * title)?
    } else {
        number32(chapters, 4)? + 1
    };
    // Each chapter says which program chain it's in. Mostly, that's one for the whole title.
    let mut chains = Vec::new();
    for chapter in chapters.get(start..end)?.as_chunks::<4>().0 {
        let chain = number16(chapter, 0)?;
        if !chains.contains(&chain) {
            chains.push(chain);
        }
    }
    if chains.is_empty() {
        return None;
    }
    let mut total = 0;
    for chain in chains {
        let at = number32(programs, 8 + 8 * chain.checked_sub(1)? + 4)?;
        total += milliseconds(*programs.get(at.checked_add(4)?..)?.first_chunk()?);
    }
    Some(total)
}

/// Every title's runtime in seconds, by its number on the disc.
fn runtimes(video_ts: &Path) -> Result<BTreeMap<u32, u32>> {
    let index = fs::read(video_ts.join("VIDEO_TS.IFO"))?;
    let titles = table(&index, 0xc4).context("no list of titles")?;
    let count = number16(titles, 0).unwrap_or(0);
    let mut sets: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut found = BTreeMap::new();
    for i in 0..count {
        let entry = 8 + 12 * i;
        let (Some(set), Some(title)) = (byte(titles, entry + 6), byte(titles, entry + 7)) else {
            break;
        };
        let data = match sets.entry(set) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => {
                new.insert(fs::read(video_ts.join(format!("VTS_{set:02}_0.IFO")))?)
            }
        };
        if let Some(time) = runtime(data, title) {
            found.insert(u32::try_from(i + 1)?, u32::try_from(time / 1000)?);
        }
    }
    Ok(found)
}

/// Corrects the runtimes of a DVD's titles. Those that can't be read stay as they are.
pub fn correct_runtimes(backup: &Path, titles: &mut [Title]) {
    let read = |root: &Path| runtimes(&root.join("VIDEO_TS"));
    let exact = if backup.is_dir() {
        read(backup)
    } else {
        iso::with_files(backup, read)
    };
    let exact = match exact {
        Ok(exact) => exact,
        Err(error) => {
            println!("Couldn't read the exact runtimes, so they may be a bit short: {error:#}");
            return;
        }
    };
    for title in titles {
        let number = title
            .key
            .strip_prefix("title ")
            .and_then(|key| key.split(' ').next()?.parse().ok());
        if let Some(&seconds) = number.and_then(|number: u32| exact.get(&number)) {
            // A chain can hold more than the title plays, so only believe small differences.
            if seconds >= title.seconds && seconds - title.seconds <= title.chapters.max(10) + 10 {
                title.seconds = seconds;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_decoded() {
        // Both are from real discs, next to the runtimes of the MKVs made from them.
        assert_eq!(milliseconds([0x02, 0x29, 0x09, 0x40 | 0x21]), 8_949_840);
        assert_eq!(milliseconds([0x00, 0x41, 0x52, 0xc0 | 0x11]), 2_514_879);
    }

    #[test]
    fn nonsense_is_no_runtime() {
        for data in [&[][..], &[0xff; 4096], &[0; 4096], &[1; 300]] {
            assert_eq!(runtime(data, 1), None);
            assert_eq!(runtime(data, 0), None);
        }
    }
}
