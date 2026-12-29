# disc-backup

Tools for archiving optical-disc rips as spec-correct ISO images on macOS and shipping them to the NAS.

`disc` is one command that names the extras, rips them, builds the ISOs and publishes everything to the
library, for movies and shows. It's replacing the fish functions below, which stay until it has handled a
real movie and a real show.

| File | What it is |
|---|---|
| `mkbdiso` | Self-contained Python 3 writer for **UDF 2.50 Blu-ray images** (metadata partition + mirror, extended file entries, long allocation descriptors), laid out like ImgBurn's BD-ROM images. Also has a `check` mode that walks every descriptor, CRC and extent. No dependencies beyond the Python that ships with Xcode CLT. |
| `backup-movie.fish` | Fish function: detects UHD / BD / DVD, refuses encrypted MakeMKV backups, images the folder (`mkbdiso` for Blu-ray, `hdiutil makehybrid` for DVD), verifies, hashes, deletes the folder, rsyncs to `nas:/mnt/tank/media/backup/`, fixes owner/permissions there. Resumable. |
| `transfer-movie.fish` | Fish function: rsyncs movie folders to a hidden staging area on the NAS, checksum-verified, deleting local files as they land, then publishes each complete folder into `/mnt/tank/media/movies/`. Reconnects by itself; resumable. |
| `nas-stage` | Python script `transfer-movie` uses to manage that staging area (`movies/.staging/`) and rename finished folders into the library, so Jellyfin never scans a half-copied movie. |
| `nas-fix-perms` | Shell script that runs after a sync (for movies, before publishing): chowns the new NAS files to `root:root` and resets their NFSv4 ACL (and so their mode) to what they inherit from the library root, in one `sudo` over `ssh -t`. |
| `install.fish` | Symlinks the above into `~/.local/bin` and `~/.config/fish/functions`. |
| `tools/udfdump.py` | Dumps a BD ISO's UDF structure (used to reverse-engineer ImgBurn's layout; handy if a player ever rejects an image). |

## Install

```
git clone git@github.com:mcmehrtens/disc-backup.git ~/Developer/disc-backup
fish ~/Developer/disc-backup/install.fish
brew install libbluray      # optional: bd_info validator
cargo install --locked --path ~/Developer/disc-backup --root ~/.local
```

## Use `disc`

1. Put in each disc and run `disc rip "Title (Year)"`. Shows: `"Title (Year) S01 Disc 01"`, or `Book One` for
   a season. Other words go last: `"Title (Year) Special Features"`, `"Title (Year) Black and Chrome Edition"`.
   MakeMKV copies the disc into `~/Movies/backup/` with its video decrypted, and `disc` adds the kind of
   disc: `Title (Year) [UHD]`, `[BD]` or `[DVD]`. Discs of the same kind in one set need different names.
   Apostrophes are left out of every name: `Howl's Moving Castle` becomes `Howls Moving Castle`. A Blu-ray becomes a folder, and a DVD an `.iso` file.
2. Run `disc add "Title (Year)"`.
3. Copy the extras list from the disc's page on dvdcompare.net and press Enter, or type `s` to do without.
4. Your editor opens a draft with a line per title on the discs. Settle every `?`, then save and close.
5. Check the plan it prints, and press Enter. It rips the extras or episodes, builds and checks an ISO of
   every disc, sends it all to the NAS, sets the permissions there, and adds the title to the library.
   It asks nothing after that, so you can leave it running.

The discs decide what exists; the list only suggests names. A name is filled in only if one title and one
listed extra fit each other within 2 seconds. Anything else is a `?` with a note. The film plays straight
from the ISO, unless Infuse, which starts a disc's longest title, would start something else.

If anything goes wrong, run the same command again: it keeps your answers and goes on from where it
stopped. Backup folders are deleted at the very end, once the NAS has checked its copy of the ISO against
the checksum. An ISO that's already on the NAS is never replaced. `--plan` stops after step 4.

**A copy only gets its name once it's whole.** Until then, it's in `~/Movies/backup/.disc-rip/`. If MakeMKV
fails or finds damaged files, it stays there for you to look at, and the next try starts over. MakeMKV's
app works too, with "Decrypt video files" ticked and the same names, but don't use both at once.

**macOS can miss that you swapped discs.** MakeMKV then can't read past where the old disc ended, so
`disc rip` stops before copying if the two disagree about which disc is in the drive. Eject it and put it
in again, or turn the drive off and on. If it's wrong about that, unmount the disc without ejecting it
(`diskutil unmount /Volumes/NAME`) and try again: a disc that isn't mounted isn't compared.

**One disc at a time is fine.** For a show, run `disc add` after each disc or two, in order: it goes on
from the last episode in the library, and frees the space once the NAS has checked the ISO. For a movie,
have the whole set there at once, so that the film gets linked to the best disc.

**What the library has isn't ripped again**, whatever it's called there. MakeMKV writes a different file
every time, so `disc` compares some of the pictures in each video. On DVDs it goes by name and runtime. An
episode that isn't in the library gets its number from the ones next to it that are.

**If the plan looks wrong**, nothing has happened yet. Answer `e` to go back to the draft, and correct the
name after the `=`. The comments say which video file to open if you need to see what a title is. Or answer
`n` to stop: your answers are saved, and the same command picks them up again. If `disc` should have known
better, see [below](#when-disc-gets-a-title-wrong).

**To add something you skipped**, run `disc add "Title (Year)"` again. If the backup isn't on the Mac
anymore, it reads the ISOs on the NAS, which needs the NAS's `media` folder to be open in Finder. It only
reads them.

**Videos that only play in a row** get a line each, such as `00014.mpls part 2`: episodes on a disc whose
menu only has "Play All", or trailers that play before the film.

**Its own files** are in `~/.local/state/disc` (your answers and extras lists, a few small files a title)
and `~/.cache/disc` (rips and ISOs until the NAS has them), or wherever `XDG_STATE_HOME` and
`XDG_CACHE_HOME` say. Don't clear the second while a title is unfinished, or it starts over.

A show's extras go in the folder of the season their disc is from, as Jellyfin's documentation has it. To
put one elsewhere, write the season in front: `Season 02/featurettes/Some Name`.

**Trailers for other films** are often listed by title alone. `disc` adds the word, as in
`trailers/Evel Knievel Trailer`.

DVDs have less to go on: titles have no file names, so copies on the same disc aren't recognized, and some
menus will be a `?`. A DVD whose video is still copy-protected, or whose `.iso` is cut short, is refused.
If all of the video is there and only other files are cut off, such as pictures of the cover, `disc` names
them and carries on.

Photo galleries that last a second or two aren't found, because MakeMKV doesn't list them.

```
disc rip --to <folder> <name>  # copy a disc to somewhere else
disc backup <folder>...        # keep discs as ISOs, without adding them to the library
disc send <folder>...          # move finished "Title (Year) [tmdbid-123]" folders to the library
disc send --shows <folder>...
```

## Use the fish functions

```
backup-movie <folder>           # MakeMKV backup folder, made with "Decrypt video files" ticked
backup-movie --local <folder>   # build + verify + hash only; keep the folder, don't sync
backup-movie <file.iso>         # ship an existing ISO
backup-movie --help

transfer-movie <movie dir> ...  # send to the NAS, then publish; re-run to resume
transfer-movie -n <movie dir>   # dry run
```

Standalone:

```
mkbdiso build --label MY_DISC "My Disc (2024) [BD]" "My Disc (2024) [BD].iso"
mkbdiso check "My Disc (2024) [BD].iso"
```

## Why a home-grown UDF writer

Blu-ray discs and the ISOs players expect are UDF 2.50 with a Metadata partition. On macOS the
only UDF writer is Apple's kernel driver, which (a) kernel-panicked during testing, (b) corrupts the
volume when its metadata partition grows mid-copy, and (c) stores small files inline in a way
MakeMKV's parser rejects. Linux has no UDF 2.50 writer at all; ImgBurn on Windows is the de-facto
tool. `mkbdiso` reproduces ImgBurn's layout in user space.

Validation (2026-09-07), each disc rebuilt from its ImgBurn-made ISO and compared against it:

| Disc | Files | Notes | Result |
|---|---|---|---|
| Batman Begins (2005) Special Features [BD] | 315 | HDMV menus | MakeMKV title/stream info identical, `bd_info` identical, macOS mount: all files listed, samples byte-identical; Linux 6.12 kernel mounts it (315 files) |
| WALL-E (2008) [UHD] | 96 | single 45 GB stream (multi-extent) | all of the above; the 45 GB stream byte-identical |
| White Collar (2009) S01 Disc 03 [BD] | 1,238 | BD-J: 17 JARs, 89 BD-J titles; metadata partition 1,344 blocks | all of the above; **every one of the 1,238 files byte-identical** |

Readers used: MakeMKV 1.18, libbluray 1.5 (`bd_info`, the parser in Kodi/VLC), Apple's UDF
driver (read-only), Linux 6.12 UDF driver, and `mkbdiso check`.

## Development

`scripts/verify.sh` runs every check, and is what CI and the pre-push hook run. It needs rustup, uv
and Docker (`brew install rustup uv`). Turn the hook on once per clone:

```
git config core.hooksPath .githooks
```

The tests are in three layers:

| Where | What it checks |
|---|---|
| `src/` | Each rule on its own |
| `tests/cases/` | The names given to everything on real discs, and the exact paths in the library |
| `tests/end_to_end.rs`, `tests/nas_scripts.rs` | The whole program and the NAS scripts, with a local folder as the NAS and stand-ins (`tests/fakes/`) for MakeMKV and ssh. Includes damaged uploads, failed rips and lost connections. One test has the real ffmpeg tell lookalike videos apart |

CI runs them on Linux and on a Mac. Only the Mac can mount the ISOs that the end-to-end tests build, and
those tests need `brew install ffmpeg rsync`.

CI has neither your discs nor your library, so after a change to `src/known.rs`, which recognizes videos
that the library has already, run this too:

```
scripts/check_library.py                       # every show in tests/cases/
scripts/check_library.py --all                 # the films as well
scripts/check_library.py "Death Note (2006)"   # only this one
```

It has `disc` compare the real ISOs on the NAS with the real library, and checks every name against the
cases. It changes nothing, and all the shows take most of an hour.

### When `disc` gets a title wrong

1. Correct the draft and finish. `disc` leaves the discs' titles, the extras list and your answers in
   `~/.local/state/disc/Title (Year)/case.txt`.
2. Copy that file to `tests/cases/title-year.txt`, with a `#` line at the top saying what's special.
   It holds runtimes, sizes and names, and nothing from the disc itself.
3. `cargo test cases` now fails and shows the wrong names. Fix the rule in `src/suggest.rs` until it
   passes. All the other cases have to keep passing too.

If only a person could know the answer, put a `!` in front of it instead: `! film/Linear Cut`.

After a change that's meant to alter paths or questions, `UPDATE_CASES=1 cargo test cases` rewrites the
files for you to check with `git diff`. It never accepts a wrong name.

## Format stability

UDF 2.50 was published in 2003 and Blu-ray mandates it; the last UDF revision (2.60, 2005) only
added write-once features and OSTA has since disbanded. There is no newer format to migrate to. The
images are plain files: nothing about them depends on this tool continuing to exist.
