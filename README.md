# disc-backup

Tools for archiving optical-disc rips as spec-correct ISO images on macOS and shipping them to the NAS.

A Rust program, `disc`, is replacing the fish functions below: one command that names the extras,
rips them, builds the ISOs and publishes everything to the library, for movies and shows. The fish
functions stay until it has handled a real movie and a real show.

| File | What it is |
|---|---|
| `mkbdiso` | Self-contained Python 3 writer for **UDF 2.50 Blu-ray images** (metadata partition + mirror, extended file entries, long allocation descriptors), laid out like ImgBurn's BD-ROM images. Also has a `check` mode that walks every descriptor, CRC and extent. No dependencies beyond the Python that ships with Xcode CLT. |
| `backup-movie.fish` | Fish function: detects UHD / BD / DVD, refuses encrypted MakeMKV backups, images the folder (`mkbdiso` for Blu-ray, `hdiutil makehybrid` for DVD), verifies, hashes, deletes the folder, rsyncs to `nas:/mnt/tank/media/backup/`, fixes owner/permissions there. Resumable. |
| `transfer-movie.fish` | Fish function: rsyncs movie folders to a hidden staging area on the NAS, checksum-verified, deleting local files as they land, then publishes each complete folder into `/mnt/tank/media/movies/`. Reconnects by itself; resumable. |
| `nas-stage` | Python script `transfer-movie` uses to manage that staging area (`movies/.staging/`) and rename finished folders into the library, so Jellyfin never scans a half-copied movie. |
| `nas-fix-perms` | Shell script both functions run after a sync (for movies, before publishing): chowns the new NAS files to `root:root` and resets their NFSv4 ACL (and so their mode) to what they inherit from the library root, in one `sudo` over `ssh -t`. |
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

Work in progress: it reads the discs and works out what's on them, then stops before ripping.

1. In MakeMKV, back up each disc with "Decrypt video files" ticked, into `~/Movies/backup/` as
   `Title (Year) [UHD]`. Shows: `Title (Year) S01 Disc 01 [BD]`. Other words go before the bracket:
   `Title (Year) Special Features [BD]`, `Title (Year) Black and Chrome Edition [UHD]`.
2. Run `disc add "Title (Year)"`.
3. Copy the extras list from the disc's page on dvdcompare.net and press Enter, or type `s` to do without.
4. Your editor opens a draft with a line per title on the discs. Settle every `?`, then save and close.

The discs decide what exists; the list only suggests names. A name is filled in only if one title and one
listed extra fit each other within 2 seconds. Anything else is a `?` with a note. The film plays straight
from the ISO, unless Infuse, which starts a disc's longest title, would start something else.

The draft and the list are kept in `~/Movies/disc/Title (Year)/`, so running it again keeps your answers.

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

CI also runs the tests on a Mac, where they build a made-up disc into an ISO and read it back through
macOS's own UDF driver. No test uses content from a real disc.

## Format stability

UDF 2.50 was published in 2003 and Blu-ray mandates it; the last UDF revision (2.60, 2005) only
added write-once features and OSTA has since disbanded. There is no newer format to migrate to. The
images are plain files: nothing about them depends on this tool continuing to exist.
