//! Makes real videos with ffmpeg, for the tests that compare pictures.
//!
//! They're small and quick to make, but otherwise as awkward as real ones: every one has the same
//! opening, length and chapters, and only the pictures after the opening tell them apart.

use std::path::Path;
use std::process::Command;

/// How long they all are, in seconds.
pub const SECONDS: u32 = 700;
const OPENING: u32 = 90;
/// Blu-ray video files rarely start at zero. This is where the playlists of the tests do.
const START: &str = "4200";

fn ffmpeg(command: &mut Command) {
    let output = command.output().expect("these tests need ffmpeg");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "ffmpeg: {said}");
}

/// A video file as it is on a Blu-ray. Each number gives different pictures after the opening.
pub fn on_disc(path: &Path, number: u32) {
    let rest = SECONDS - OPENING;
    let noise = |seed: u32| format!("noise=alls=7:allf=t:all_seed={seed},format=yuv420p,setsar=1");
    let opening = format!("testsrc2=s=320x180:r=5:d={OPENING},{}", noise(1));
    let after = format!(
        "gradients=s=320x180:r=5:d={rest}:speed=0.05:seed={number},{}",
        noise(number)
    );
    ffmpeg(
        Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", &opening])
            .args(["-f", "lavfi", "-i", &after])
            .args(["-filter_complex", "[0:v][1:v]concat=n=2:v=1[v]"])
            .args(["-map", "[v]", "-c:v", "libx264", "-preset", "ultrafast"])
            .args(["-crf", "23", "-g", "5", "-output_ts_offset", START])
            .args(["-muxdelay", "0", "-muxpreload", "0"])
            .args(["-f", "mpegts", "-mpegts_m2ts_mode", "1"])
            .arg(path),
    );
}

/// The same video as an MKV with chapters, like a rip. Nothing is encoded again.
pub fn rip(from: &Path, to: &Path) {
    let chapters: String = [0, 150, 300, 450]
        .map(|time| {
            let end = time + 150;
            format!("[CHAPTER]\nTIMEBASE=1/1\nSTART={time}\nEND={end}\n")
        })
        .concat();
    let list = to.with_extension("chapters");
    std::fs::write(&list, format!(";FFMETADATA1\n{chapters}")).unwrap();
    ffmpeg(
        Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(from)
            .arg("-i")
            .arg(&list)
            .args(["-map", "0:v", "-map_chapters", "1", "-c", "copy"])
            .arg(to),
    );
    std::fs::remove_file(list).unwrap();
}
