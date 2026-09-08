# Decrypting the Blu-ray / UHD backups: setup and run guide

Goal: turn every encrypted MakeMKV backup (`*.tar` in `/mnt/tank/media/backup`) into a decrypted,
spec-correct **UDF 2.50 Blu-ray ISO** (`Title [BD].iso` + `.iso.sha256`, same convention as the DVDs),
then delete the encrypted tar. The DVD ISOs are already decrypted and are left alone.

Why a Windows VM: MakeMKV will only decrypt a backup that is presented as an optical drive, and only
Windows can both mount an ISO as a drive natively and build UDF 2.50 images (ImgBurn). See the plan
file for the research behind this.

Everything below happens once; after that `Decrypt-Backups.ps1` runs unattended for ~2 days.

---

## 1. TrueNAS: create the VM (web UI, ~20 min)

1. Download on the Mac, then drop into the `media` SMB share or upload in the VM wizard:
   - **Windows 11 ISO** from microsoft.com (unactivated is fine; it just shows a watermark).
   - **virtio-win.iso** (Fedora "stable virtio-win" ISO) for VirtIO disk + NIC drivers.
   Upload target on the NAS: `/mnt/tank/vm/isos/` (the Ubuntu ISO there is no longer needed).
2. **Virtualization → Virtual Machines → Add**:
   | Setting | Value |
   |---|---|
   | Guest OS / name | Windows / `decrypt` |
   | Boot | UEFI, **Secure Boot on**, **TPM on** (Windows 11 requires both) |
   | CPU | 2 vCPU, 1 core, 1 thread, mode Host Passthrough |
   | Memory | 8192 MiB |
   | Disk | new zvol on `tank/vm`, 80 GiB, **VirtIO** |
   | NIC | **VirtIO**, attach to **`br0`** (same bridge the UniFi VM uses) |
   | Install media | the Windows ISO |
   | Display | VNC |
3. After creation, **Devices → Add**:
   - **Disk**: new zvol on `tank/vm`, **300 GiB**, VirtIO, sparse. This is the local scratch drive
     (Windows refuses to mount ISOs from a network path, so staging must be local).
   - **CD-ROM**: `virtio-win.iso`.
4. If the VM refuses to start with a memory error, ZFS ARC has not released RAM yet: wait a minute
   and start it again (ARC shrinks under pressure; it was ~41 GiB of 62 when I looked).

## 2. Windows: install and configure (~30 min)

1. Install Windows via the VNC console. When the installer shows no disks: **Load driver** → virtio CD
   → `viostor\w11\amd64`. Also load `NetKVM\w11\amd64` if you want network during setup.
2. First boot: run `virtio-win-guest-tools.exe` from the virtio CD (all VirtIO drivers + QEMU agent).
   Initialise the 300 GiB disk in Disk Management as **`D:`**, NTFS.
3. Enable **Remote Desktop** (Settings → System → Remote Desktop) and use the Windows App on the Mac
   from here on. VNC is only needed for the installer.
4. Housekeeping so nothing interrupts a 2-day run:
   - Power plan: never sleep, never turn off disks.
   - Settings → Windows Update → **Pause updates** (max period).
   - Windows Security → Virus & threat protection → Exclusions: add `D:\` and `\\10.0.0.21\media`.
5. Install **MakeMKV** for Windows (makemkv.com) and register the purchased key
   (Help → Register, or `"C:\Program Files (x86)\MakeMKV\makemkvcon64.exe" reg KEY`).
6. Install **ImgBurn 2.5.8.0** (imgburn.com; pick a mirror without bundled offers, or decline them).
   Open it once, then Tools → Settings → Build: uncheck every "prompt"/"confirm" option you find
   (settings persist and are honoured when run from the command line).
7. Map the share (run in PowerShell, once):
   ```powershell
   cmdkey /add:10.0.0.21 /user:mcmehrtens /pass
   net use M: \\10.0.0.21\media /persistent:yes
   ```
   Check `dir M:\backup` lists the tars.
8. Create `C:\decrypt\` and copy `Decrypt-Backups.ps1` into it (drag through RDP, or fetch it from
   the `media` share after copying it there from the Mac).
9. Allow local scripts once: `Set-ExecutionPolicy -Scope CurrentUser RemoteSigned`.

## 3. Validation (do this before the long run)

Run everything in a normal PowerShell window **inside the RDP session** (ImgBurn is a GUI app and
must have a desktop). Do not log the session off; disconnecting RDP is fine.

```powershell
cd C:\decrypt
.\Decrypt-Backups.ps1 -DryRun                     # lists what would run, smallest BD first
.\Decrypt-Backups.ps1 -KeepOriginals -Only 'Batman Begins (2005) Special Features*'   # 7.9 GB
```

Watch the first run: if an ImgBurn dialog appears, answer it and turn that prompt off in ImgBurn's
settings; the script's per-step timeouts will otherwise mark the disc failed after 2 hours.

Then check the result:

- `M:\backup\Batman Begins (2005) Special Features [BD].iso` and `.iso.sha256` exist.
- On the NAS the image is really UDF 2.50 (`NSR03`; the Apple-made DVD ISOs show `NSR02`):
  ```bash
  ssh nas 'dd if="/mnt/tank/media/backup/Batman Begins (2005) Special Features [BD].iso" bs=2048 skip=16 count=48 2>/dev/null | strings | grep -E "NSR0|ImgBurn"'
  ssh nas 'cd /mnt/tank/media/backup && sha256sum -c "Batman Begins (2005) Special Features [BD].iso.sha256"'
  ```
- Play it with menus in your real target player (Kodi / Dune / Zidoo), and open it in MakeMKV on the
  Mac (`File → Open files` → the ISO) to confirm re-import.
- Repeat with a UHD to exercise the AACS 2.0 path: `-KeepOriginals -Only 'WALL-E (2008) [[]UHD[]]*'`
  (45 GB, only 4 streams). Square brackets must be escaped like that in `-Only`.

Because `-KeepOriginals` was used, the two test tars still exist; delete their `done` markers
(`M:\backup\.work\done\<name>`) *and* the produced ISOs if you want the full run to redo them, or
just delete the two tars by hand.

## 4. The full run

After the last disc (`Code Geass S02 Disc 04 [BD]`) has finished transferring from the Mac:

```powershell
cd C:\decrypt
.\Decrypt-Backups.ps1          # all remaining tars, BD first then UHD, each smallest first; deletes originals
```

- Progress: the console, `M:\backup\.work\logs\_master.log`, and one `<name>.log` per disc (plus the
  raw ImgBurn and MakeMKV logs beside it).
- Interrupt/resume: Ctrl-C or a reboot is safe. Done discs are skipped on re-run via
  `M:\backup\.work\done\`; a half-done disc is redone from scratch.
- Failures are recorded in `M:\backup\.work\failed\<name>` with the reason and the batch moves on.
  Re-run the script later and it retries only what is not done.
- Expect ~15–25 min per BD and ~35–45 min per UHD, roughly two days total. Scratch peak is about
  2× the largest disc (~200 GB) on `D:`.

Deletion only happens after: MakeMKV exit 0, decrypted folder has `MAKEMKV\` and the same number of
`.m2ts` files as the source, MakeMKV can open the folder, the final ISO's file list and sizes match
the folder, MakeMKV can open the final ISO, and the copy on the NAS hashes successfully.

## 5. Afterwards

- Delete `M:\backup\.work\` (or keep the logs), then remove the VM, both zvols, and the two ISOs in
  `/mnt/tank/vm/isos/`.
- Your `backup-movie` fish function still produces encrypted tars. For future discs, tick
  **Decrypt video files** in MakeMKV's backup dialog and image the folder as UDF 2.50 (ImgBurn on
  Windows, or on the Mac: `hdiutil create` a blank image, `newfs_udf -r 2.50` on it, copy the folder
  in, detach), and the tar step is no longer needed.

## Troubleshooting

- **MakeMKV never lists the mounted drive** (`MakeMKV never listed drive X:`): open MakeMKV's GUI
  with the ISO mounted and see whether the drive shows in the source dropdown. If it does, it was a
  timing issue; raise the wait in `Wait-MakeMkvDiscIndex`. If it does not, MakeMKV's CdRom arbiter is
  hiding virtual drives; the MakeMKV forum thread on "Unencrypted Backup from Encrypted Backup" is the
  reference for this workflow on Windows 10/11.
- **`no MAKEMKV folder`**: MakeMKV wrote an *encrypted* backup, meaning it did not treat the drive as
  decryptable. Check the `.makemkv-backup.log` for the disc; usually the staging ISO lost
  `discatt.dat` (it is at the root of every tar I inspected).
- **ImgBurn timed out**: a dialog was waiting. Look at the RDP session, answer it, and disable that
  prompt in ImgBurn's Build settings.
- **`m2ts count` mismatch**: MakeMKV skipped or merged streams. Keep the tar; investigate that disc
  manually in the MakeMKV GUI.

---

## Postscript (2026-09-07): the batch is done, the VM is gone, and future discs are imaged on the Mac

The 102-disc batch completed with zero failures; every ISO on the NAS has a verified `.sha256`. The
Windows VM, its zvols, the installer ISOs and the snapshots holding the old tars were all deleted.

**Future discs** no longer need the VM. The `backup-movie` fish function was rewritten:

```
backup-movie <folder>        # MakeMKV backup folder, "Decrypt video files" ticked
backup-movie --local <folder>  # build + verify + hash only, keep the folder, don't sync
```

- It detects UHD / BD / DVD from the folder, refuses encrypted Blu-ray backups, images the folder,
  verifies the image, hashes it, deletes the folder, and rsyncs ISO + `.sha256` to the NAS.
- **BD/UHD images are written by `~/.local/bin/mkbdiso`**, a self-contained Python 3 UDF 2.50 writer
  that reproduces ImgBurn's BD-ROM layout (Metadata partition + mirror, extended file entries, long
  allocation descriptors). It runs entirely in user space. It exists because Apple's kernel UDF
  driver (a) kernel-panicked this MacBook once during testing, (b) corrupted the volume when its
  Metadata partition had to grow mid-copy, and (c) even when it worked, stored small files inline in
  a way MakeMKV's parser rejects ("Failed to parse UDF file record for index.bdmv"). No other native
  macOS tool writes UDF 2.50.
- **DVD images** use `hdiutil makehybrid` (ISO 9660 + UDF 1.02), the same format as the existing DVD
  ISOs on the NAS.
- Every BD/UHD image must pass, before the source folder is deleted: a read-only mount with a
  name+size comparison of every file, `mkbdiso check` (walks every descriptor, CRC and extent), a
  MakeMKV `info iso:` open with at least one title, and libbluray's `bd_info` (`brew install
  libbluray`), the parser Kodi and VLC use.
- Validation on the Batman Begins Special Features disc: MakeMKV title info byte-identical to the
  ImgBurn image, `bd_info` output identical, macOS lists all 315 files with sample files
  byte-identical.

Copies of `mkbdiso`, `backup-movie.fish`, and `udfdump.py` (descriptor dumper used to reverse
ImgBurn's layout) live in this folder. Original function: `backup-movie.fish.orig`.
