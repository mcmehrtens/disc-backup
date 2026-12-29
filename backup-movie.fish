function backup-movie --description "Image a decrypted BD/UHD/DVD rip as an ISO (or take an .iso), hash it, and rsync it to the NAS; resumable on re-run"
    argparse h/help local -- $argv
    or return 1

    if set -q _flag_help
        echo "\
backup-movie — image a disc rip as an ISO, checksum it, and move it to the NAS

USAGE
    backup-movie <directory>      # decrypted MakeMKV backup folder (BD, UHD, or DVD)
    backup-movie <file.iso>       # an ISO you already have (e.g. a DVD image)
    backup-movie --local <dir>    # build + verify + hash only; keep the source, don't sync
    backup-movie -h | --help      # show this help

WHAT IT DOES (in order)
    1. Detect   BDMV/index.bdmv 'INDX0300' => UHD, 'INDX0200'/'0100' => BD,
                VIDEO_TS => DVD. Encrypted Blu-ray backups (AACS/ or
                discatt.dat present) are REFUSED: redo the MakeMKV backup
                with 'Decrypt video files' ticked.
    2. Image    BD/UHD  -> UDF 2.50 with Metadata partition, 2048-byte blocks,
                           laid out like ImgBurn's BD-ROM images. Written in
                           user space by ~/.local/bin/mkbdiso (no kernel UDF
                           driver involved).
                DVD     -> ISO 9660 + UDF 1.02 hybrid via hdiutil makehybrid.
                Output is '<directory> [BD|UHD|DVD].iso' next to the source
                (the tag is only appended if the name lacks one). Before it is
                accepted the image is mounted read-only and every file compared
                with the source, its UDF structure is walked, and (BD/UHD)
                MakeMKV and libbluray's bd_info must both open it. The source
                DIRECTORY IS DELETED after a verified build (unless --local).
    3. Checksum A SHA256 of the ISO is written to <file>.sha256, so the copy
                on the NAS can be verified later:  shasum -a 256 -c <file>.sha256
    4. Sync     Both files are rsync'd to nas:/mnt/tank/media/backup/ (falls
                back to 10.0.0.21). LOCAL FILES ARE DELETED after a verified
                transfer (rsync --remove-source-files). Skipped with --local.
    5. Perms    nas-fix-perms makes both files on the NAS root:root with the
                ACL (and so the mode) they inherit from the backup folder,
                using sudo over ssh: you're asked for your NAS password once.

RESUMABILITY — safe to re-run after any failure or Ctrl-C
    An existing .iso skips imaging, a valid .sha256 skips hashing, rsync
    resumes partial transfers. Half-written .partial files and stale disk
    image attachments from a killed run are cleaned up automatically. If
    nothing is left locally, the NAS is checked to confirm both files arrived
    and their permissions are set again (e.g. after a mistyped sudo password).

NOTES
    Building needs free space equal to the source size on the same volume.
    This MOVES data — it is a one-way trip to the NAS, not a copy."
        return 0
    end

    if test (count $argv) -lt 1
        echo "Usage: backup-movie [--local] <directory_path_or_iso>   (see backup-movie --help)" >&2
        return 1
    end

    set -l input (string trim -r -c '/' -- "$argv[1]")
    if string match -qr "['’‘]" -- (basename -- "$input")
        echo "Error: '$input' has an apostrophe in its name; rename it first." >&2
        return 1
    end
    set -l is_dir
    set -l target_file
    set -l kind

    if string match -q "*.iso" -- "$input"
        set is_dir false
        set target_file "$input"
        set kind iso
    else
        if not test -d "$input"
            if test -e "$input.iso"
                # Source already imaged and removed by an earlier run.
                set is_dir false
                set target_file "$input.iso"
                set kind iso
            else
                # Maybe an earlier run appended a tag; look for '<input> [X].iso'.
                set -l cand
                for t in UHD BD DVD
                    test -e "$input [$t].iso"; and set cand "$input [$t].iso"
                end
                if test -n "$cand"
                    set is_dir false
                    set target_file "$cand"
                    set kind iso
                else
                    echo "Error: '$input' is neither a directory nor an .iso, and no matching .iso exists." >&2
                    return 1
                end
            end
        else
            set is_dir true
            set kind (__backup_movie_detect "$input")
            or return 1
            set -l base (basename -- "$input")
            if string match -qr '\[(BD|UHD|DVD)\]' -- "$base"
                set target_file "$input.iso"
            else
                set target_file "$input [$kind].iso"
            end
        end
    end

    set -l sha_file "$target_file.sha256"
    set -l iso_tmp "$target_file.partial"
    set -l sha_tmp "$sha_file.partial"

    # $target_file and $sha_file are only ever created via atomic rename, so
    # their presence proves the producing stage finished. Discard leftovers,
    # but never while a disk image is still attached to them.
    __backup_movie_detach_image "$iso_tmp"
    or return 1
    rm -f -- "$iso_tmp" "$iso_tmp.iso" "$sha_tmp"

    if $is_dir
        if test -e "$target_file"
            echo "--- Image $target_file already exists; skipping build ---"
        else
            echo "--- Detected $kind backup: $input ---"
            switch $kind
                case UHD BD
                    __backup_movie_make_udf25 "$input" "$iso_tmp" "$target_file"
                    or return 1
                case DVD
                    __backup_movie_make_dvd "$input" "$iso_tmp" "$target_file"
                    or return 1
            end
            __backup_movie_verify "$input" "$iso_tmp" "$kind"
            or begin
                rm -f -- "$iso_tmp"
                echo "Error: verification of the new image failed; source directory kept. Re-run to retry." >&2
                return 1
            end
            if not mv -- "$iso_tmp" "$target_file"
                echo "Error: failed to rename image to $target_file. Aborting." >&2
                return 1
            end
            chmod 644 "$target_file"
            echo "--- Image verified: $target_file ---"
        end
        if set -q _flag_local
            echo "--- --local: keeping source directory $input ---"
        else
            echo "--- Removing source directory $input ---"
            rm -rf -- "$input/"
        end
    end

    if test -e "$target_file"
        set -l existing
        if test -e "$sha_file"
            set existing (head -n 1 "$sha_file" 2>/dev/null)
        end
        if string match -qr "^[a-f0-9]{64}\s" -- "$existing"
            echo "--- Existing $sha_file looks valid, skipping hash stage ---"
        else
            rm -f -- "$sha_file"
            echo "--- Generating SHA256 for $target_file ---"
            if not shasum -a 256 -- "$target_file" > "$sha_tmp"
                echo "Error: shasum failed. Re-run to retry." >&2
                rm -f -- "$sha_tmp"
                return 1
            end
            # shasum records the path as given; store the bare filename so the
            # file verifies from inside the backup folder on the NAS.
            set -l h (cut -d' ' -f1 "$sha_tmp")
            printf '%s  %s\n' "$h" (basename -- "$target_file") > "$sha_tmp"
            if not mv -- "$sha_tmp" "$sha_file"
                echo "Error: failed to rename sha file to $sha_file. Aborting." >&2
                return 1
            end
        end
    end

    if set -q _flag_local
        echo "--- --local: not syncing. Files: ---"
        ls -la -- "$target_file" "$sha_file"
        return 0
    end

    set -l nas_host nas
    if not ping -c 1 -W 2000 nas >/dev/null 2>&1
        echo "--- Host 'nas' unreachable (DNS may be bypassed by VPN), falling back to 10.0.0.21 ---"
        set nas_host 10.0.0.21
    end

    set -l remote_dir /mnt/tank/media/backup

    set -l to_send
    for f in "$target_file" "$sha_file"
        if test -e "$f"
            set -a to_send "$f"
        end
    end

    if test (count $to_send) -eq 0
        set -l esc_target (string replace -a "'" "'\\''" -- "$remote_dir/"(basename -- "$target_file"))
        set -l esc_sha (string replace -a "'" "'\\''" -- "$remote_dir/"(basename -- "$sha_file"))
        echo "--- No local files; verifying on $nas_host ---"
        ssh -o ConnectTimeout=10 "$nas_host" "test -f '$esc_target' && test -f '$esc_sha'"
        set -l rc $status
        if test $rc -eq 0
            echo "--- Verified "(basename -- "$target_file")" and "(basename -- "$sha_file")" on $nas_host ---"
            __backup_movie_fix_owner "$nas_host" "$remote_dir/"(basename -- "$target_file") "$remote_dir/"(basename -- "$sha_file")
            or return 1
            echo "--- Backup already complete ---"
            return 0
        else if test $rc -eq 255
            echo "Error: failed to connect to $nas_host for verification. Check network/VPN." >&2
            return 1
        else
            echo "Error: "(basename -- "$target_file")" or its .sha256 not found at $nas_host:$remote_dir/." >&2
            echo "       Was the input '$input' correct?" >&2
            return 1
        end
    end

    echo "--- Syncing to $nas_host:$remote_dir ---"
    # -rlt, not -a: pushing the Mac's mode would chmod the NAS files and
    # rewrite their inherited ACLs; nas-fix-perms sets owner and ACL after.
    if not rsync -rltv --partial --progress --append-verify --remove-source-files -- $to_send "$nas_host":$remote_dir/
        echo "Error: rsync failed. Source files retained locally; re-run to resume." >&2
        return 1
    end

    __backup_movie_fix_owner "$nas_host" "$remote_dir/"(basename -- "$target_file") "$remote_dir/"(basename -- "$sha_file")
    or return 1

    echo "--- Backup complete ---"
end

# ---------------------------------------------------------------------------
# helpers (autoloaded with backup-movie)
# ---------------------------------------------------------------------------

function __backup_movie_detect --argument-names dir
    # prints UHD, BD or DVD; returns 1 with a message otherwise
    if test -f "$dir/BDMV/index.bdmv"
        if test -d "$dir/AACS"; or test -f "$dir/discatt.dat"
            echo "Error: '$dir' is an ENCRYPTED Blu-ray backup (AACS/ or discatt.dat present)." >&2
            echo "       Redo the MakeMKV backup with 'Decrypt video files' ticked." >&2
            return 1
        end
        if not test -d "$dir/MAKEMKV"
            echo "Warning: no MAKEMKV/ folder; not a MakeMKV decrypted backup? Continuing." >&2
        end
        set -l magic (head -c 8 "$dir/BDMV/index.bdmv" | string sub -s 5)
        switch $magic
            case 0300
                echo UHD
            case 0200 0100
                echo BD
            case '*'
                echo "Error: unknown index.bdmv version '$magic' in '$dir'." >&2
                return 1
        end
        return 0
    else if test -d "$dir/VIDEO_TS"
        echo DVD
        return 0
    end
    echo "Error: '$dir' has neither BDMV/index.bdmv nor VIDEO_TS; not a disc backup." >&2
    return 1
end

function __backup_movie_fix_owner --argument-names host
    # rsync creates files as the ssh user with Mac-derived modes; give them the
    # library's root:root owner and inherited ACL (one sudo password prompt).
    set -l tool (command -s nas-fix-perms; or echo "$HOME/.local/bin/nas-fix-perms")[1]
    if not test -x "$tool"
        echo "Error: nas-fix-perms not found; run install.fish from the disc-backup repo, then re-run." >&2
        return 1
    end
    if not "$tool" "$host" /mnt/tank/media/backup $argv[2..-1]
        echo "Error: fixing permissions on $host failed; the files are on the NAS but not yet root-owned." >&2
        echo "       Re-run the same command to retry." >&2
        return 1
    end
end

function __backup_movie_tool
    # Print the path of mkbdiso, the user-space UDF 2.50 writer this function depends on.
    for cand in "$HOME/.local/bin/mkbdiso" "$HOME/code/disc-backup/mkbdiso"
        if test -x "$cand"
            echo "$cand"
            return 0
        end
    end
    echo "Error: mkbdiso not found. It lives in the disc-backup repo:" >&2
    echo "         git clone git@github.com:mcmehrtens/disc-backup.git ~/code/disc-backup" >&2
    echo "         fish ~/code/disc-backup/install.fish" >&2
    return 1
end

function __backup_movie_label --argument-names path
    # Uppercase A-Z0-9_ volume label, max 30 chars, from the file/folder name.
    set -l s (basename -- "$path" | string replace -r '\.iso$' '' | string upper | string replace -ra '[^A-Z0-9]+' '_' | string trim -c '_')
    string sub -l 30 -- "$s" | string trim -r -c '_'
end

function __backup_movie_clean_source --argument-names dir
    # Strip macOS junk that must not end up on the disc image.
    find "$dir" \( -name '.DS_Store' -o -name '._*' \) -type f -delete 2>/dev/null
    dot_clean -m "$dir" 2>/dev/null
end

function __backup_movie_attached_dev --argument-names image
    # Print the /dev/diskN currently attached to $image, if any.
    set -l abs (realpath -- "$image" 2>/dev/null; or echo "$image")
    hdiutil info | awk -v p="$abs" '/image-path/ && index($0, p) {f=1} f && /^\/dev\/disk[0-9]+[[:space:]]/ {print $1; exit}'
end

function __backup_movie_detach_confirm --argument-names image mnt
    # Detach the device backing $image and PROVE it is gone before returning 0.
    # Apple's UDF driver has kernel-panicked when a path under a still-mounted
    # UDF volume was deleted, so nothing may be removed until this succeeds.
    sync
    for attempt in 1 2 3 4 5 6
        set -l dev (__backup_movie_attached_dev "$image")
        if test -z "$dev"
            if test -n "$mnt"; and mount | grep -qF " on $mnt "
                echo "Error: $mnt still shows as mounted with no backing device; not touching it." >&2
                return 1
            end
            return 0
        end
        if test $attempt -le 3
            hdiutil detach "$dev" >/dev/null 2>&1
        else
            hdiutil detach -force "$dev" >/dev/null 2>&1
        end
        sleep 2
    end
    echo "Error: could not detach the disk image for $image." >&2
    echo "       Run 'hdiutil detach -force "(__backup_movie_attached_dev "$image")"' yourself, then re-run." >&2
    return 1
end

function __backup_movie_detach_image --argument-names image
    # Detach any disk device still attached to $image (e.g. after Ctrl-C).
    test -e "$image"; or return 0
    set -l dev (__backup_movie_attached_dev "$image")
    test -n "$dev"; or return 0
    echo "--- Detaching stale disk image $dev ---"
    __backup_movie_detach_confirm "$image" ""
end

function __backup_movie_make_dvd --argument-names src out final
    __backup_movie_clean_source "$src"
    set -l label (__backup_movie_label "$final")
    echo "--- Building DVD image (ISO 9660 + UDF 1.02), label $label ---"
    if not hdiutil makehybrid -quiet -iso -udf -udf-version 1.02 -default-volume-name "$label" -o "$out" "$src"
        echo "Error: hdiutil makehybrid failed." >&2
        rm -f -- "$out" "$out.iso"
        return 1
    end
    # makehybrid appends .iso to any output name that lacks it.
    test -e "$out.iso"; and mv -- "$out.iso" "$out"
    if not test -e "$out"
        echo "Error: hdiutil makehybrid produced no image at $out." >&2
        return 1
    end
end

function __backup_movie_make_udf25 --argument-names src out final
    __backup_movie_clean_source "$src"
    set -l label (__backup_movie_label "$final")
    set -l tool (__backup_movie_tool)
    or return 1

    # mkbdiso writes the image with ordinary file I/O (no kernel UDF driver,
    # which on macOS both panics and produces images MakeMKV cannot read).
    set -l bytes (find "$src" -type f -exec stat -f %z {} + | awk '{s += $1} END {printf "%d", s}')
    set -l free_kb (df -k -- (dirname -- "$out") | awk 'NR==2 {print $4}')
    if test (math -s0 "$free_kb * 1024") -lt (math -s0 "$bytes + 2147483648")
        echo "Error: not enough free space to build a "(math -s0 "$bytes / 1048576")" MiB image next to the source." >&2
        return 1
    end

    echo "--- Building UDF 2.50 image (mkbdiso), label $label ---"
    rm -f -- "$out"
    if not "$tool" build --label "$label" "$src" "$out"
        echo "Error: mkbdiso failed." >&2
        rm -f -- "$out"
        return 1
    end
end

function __backup_movie_verify --argument-names src image kind
    # Mount the finished image read-only and compare every file (path + size)
    # against the source; refuse any extra entries (macOS metadata etc.).
    echo "--- Verifying image against source ---"
    set -l mnt (mktemp -d -t bdiso-verify)
    set -l dev (hdiutil attach -readonly -imagekey diskimage-class=CRawDiskImage -nomount "$image" 2>/dev/null | awk '/^\/dev\/disk/ {print $1; exit}')
    if test -z "$dev"
        echo "Error: could not attach the new image for verification." >&2
        rmdir "$mnt" 2>/dev/null
        return 1
    end
    # Both image types carry a UDF filesystem (2.50 for BD/UHD, 1.02 in the
    # DVD hybrid), and UDF preserves names exactly, so verify through it.
    if not mount -t udf -o rdonly,nobrowse "$dev" "$mnt" 2>/dev/null
        echo "Error: could not mount the new image (UDF, read-only) for verification." >&2
        __backup_movie_detach_confirm "$image" "$mnt"; and rmdir "$mnt" 2>/dev/null
        return 1
    end

    set -l rc 0
    set -l want (mktemp -t bdiso-want)
    set -l have (mktemp -t bdiso-have)
    pushd "$src" >/dev/null
    # Skip the same macOS junk the builders skip. Finder can write a fresh
    # .DS_Store into the source while a long build runs, after
    # __backup_movie_clean_source has already removed the old one. The image
    # side is listed in full, so junk that reaches the image still fails.
    find . -type f -not -name '._*' -not -name '.DS_Store' -exec stat -f '%z %N' {} + | sort -k2 > "$want"
    popd >/dev/null
    pushd "$mnt" >/dev/null
    find . -type f -exec stat -f '%z %N' {} + | sort -k2 > "$have"
    popd >/dev/null

    if not cmp -s "$want" "$have"
        echo "Error: image contents differ from source:" >&2
        diff "$want" "$have" | head -20 >&2
        set rc 1
    else
        echo "--- "(wc -l < "$want" | string trim)" files match (names and sizes) ---"
    end

    switch $kind
        case UHD BD
            if not dd if="$image" bs=2048 skip=16 count=48 2>/dev/null | strings -n 5 | grep -q NSR03
                echo "Error: image is not UDF 2.50 (no NSR03 descriptor)." >&2
                set rc 1
            end
            # Structural walk of every descriptor, CRC and extent (independent of the OS reader).
            if test $rc -eq 0
                set -l tool (__backup_movie_tool)
                if test -z "$tool"; or not "$tool" check --no-list "$image"
                    echo "Error: mkbdiso structural check failed." >&2
                    set rc 1
                end
            end
            # The two consumers that matter: MakeMKV (re-import) and libbluray (Kodi/VLC-class players).
            set -l mkcon /Applications/MakeMKV.app/Contents/MacOS/makemkvcon
            if test $rc -eq 0; and test -x "$mkcon"
                set -l mklog (mktemp -t bdiso-mkv)
                "$mkcon" -r --noscan --minlength=0 info "iso:$image" > "$mklog" 2>&1
                set -l mkrc $status
                set -l titles (grep -o '^TINFO:[0-9]*,' "$mklog" | sort -u | wc -l | string trim)
                if test $mkrc -ne 0; or test "$titles" -lt 1
                    echo "Error: MakeMKV could not open the image (exit $mkrc, $titles titles); log: $mklog" >&2
                    set rc 1
                else
                    echo "--- MakeMKV opens the image: $titles title(s) ---"
                    rm -f -- "$mklog"
                end
            end
            if test $rc -eq 0; and command -q bd_info
                if bd_info "$image" 2>/dev/null | grep -q '^BluRay detected *: yes'
                    echo "--- libbluray (bd_info) recognises the image as a Blu-ray ---"
                else
                    echo "Error: libbluray (bd_info) does not recognise the image as a Blu-ray." >&2
                    set rc 1
                end
            end
        case DVD
            if not dd if="$image" bs=2048 skip=16 count=48 2>/dev/null | strings -n 5 | grep -q CD001
                echo "Error: image has no ISO 9660 descriptor." >&2
                set rc 1
            end
    end

    rm -f -- "$want" "$have"
    if not __backup_movie_detach_confirm "$image" "$mnt"
        echo "       Leaving $mnt in place." >&2
        return 1
    end
    rmdir "$mnt" 2>/dev/null
    return $rc
end
