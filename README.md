# disc-backup

Tools for archiving optical-disc rips as spec-correct ISO images on macOS and shipping them to the NAS.

| File | What it is |
|---|---|
| `mkbdiso` | Self-contained Python 3 writer for **UDF 2.50 Blu-ray images** (metadata partition + mirror, extended file entries, long allocation descriptors), laid out like ImgBurn's BD-ROM images. Also has a `check` mode that walks every descriptor, CRC and extent. No dependencies beyond the Python that ships with Xcode CLT. |
| `backup-movie.fish` | Fish function: detects UHD / BD / DVD, refuses encrypted MakeMKV backups, images the folder (`mkbdiso` for Blu-ray, `hdiutil makehybrid` for DVD), verifies, hashes, deletes the folder, rsyncs to `nas:/mnt/tank/media/backup/`. Resumable. |
| `install.fish` | Symlinks the two above into `~/.local/bin` and `~/.config/fish/functions`. |
| `tools/udfdump.py` | Dumps a BD ISO's UDF structure (used to reverse-engineer ImgBurn's layout; handy if a player ever rejects an image). |
| `legacy/` | The one-off Windows-VM batch that decrypted the original 102 encrypted backups in Sep 2026, kept for the record. |

## Install

```
git clone git@github.com:mcmehrtens/disc-backup.git ~/code/disc-backup
fish ~/code/disc-backup/install.fish
brew install libbluray      # optional: bd_info validator
```

## Use

```
backup-movie <folder>           # MakeMKV backup folder, made with "Decrypt video files" ticked
backup-movie --local <folder>   # build + verify + hash only; keep the folder, don't sync
backup-movie <file.iso>         # ship an existing ISO
backup-movie --help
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

Validated readers (Batman Begins Special Features disc, 315 files):
MakeMKV 1.18 (title info byte-identical to the ImgBurn image), libbluray 1.5 `bd_info`
(identical output), macOS UDF driver (all files, byte-identical samples), Linux 6.12 kernel UDF
driver, and `mkbdiso check`.

## Format stability

UDF 2.50 was published in 2003 and Blu-ray mandates it; the last UDF revision (2.60, 2005) only
added write-once features and OSTA has since disbanded. There is no newer format to migrate to. The
images are plain files: nothing about them depends on this tool continuing to exist.
