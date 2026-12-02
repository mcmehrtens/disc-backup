function transfer-movie --description "Move staged movie folders into the NAS library (nas:/mnt/tank/media/movies); resumable on re-run"
    argparse h/help n/dry-run -- $argv
    or return 1

    if set -q _flag_help
        echo "\
transfer-movie — move staged movie folders from this Mac into the NAS library

USAGE
    transfer-movie <movie dir> [<movie dir> ...]
    transfer-movie -n <movie dir>     # dry run: show what would be sent
    transfer-movie -h | --help

WHAT IT DOES
    rsyncs each folder to nas:/mnt/tank/media/movies/<folder name>/ (falls back
    to 10.0.0.21), then DELETES each local FILE once it has arrived intact.
    Local folders are left in place (empty ones too), so you can stage the
    next batch into them. macOS clutter (.DS_Store, ._*, etc.) is not sent.
    Finally nas-fix-perms makes every transferred folder on the NAS root:root
    with the ACL (and so the mode) it inherits from the library, using sudo
    over ssh: you're asked for your NAS password once at the end.

SAFETY
    - Every transferred file is verified with a whole-file checksum.
    - --checksum: a file already on the NAS is only treated as done (and
      deleted locally) if its contents match, not just its size and date.
    - --fsync: the NAS flushes each file to disk before rsync calls it done.
    - Asks for confirmation if any file in the folder changed in the last
      minute (e.g. MakeMKV still writing). A file that grows mid-transfer
      would be sent incomplete and then deleted locally.

RESUMABILITY
    Re-run the same command after a failure or Ctrl-C. Partly sent files are
    kept in .rsync-partial/ on the NAS and resumed; finished files are already
    gone locally and are not sent again. Re-running also re-applies the
    owner and permissions, e.g. after a mistyped sudo password."
        return 0
    end

    if test (count $argv) -lt 1
        echo "Usage: transfer-movie [-n] <movie dir> [<movie dir> ...]   (see transfer-movie --help)" >&2
        return 1
    end

    # Check every folder before sending anything.
    set -l dirs
    for arg in $argv
        set -l dir (string trim -r -c '/' -- "$arg")
        if not test -d "$dir"
            echo "Error: '$arg' is not a directory." >&2
            return 1
        end
        set -l busy (find "$dir" -type f -mmin -1 -not -name .DS_Store 2>/dev/null)
        if test (count $busy) -gt 0
            echo "Warning: files in '$dir' changed in the last minute (still being written?):" >&2
            printf '    %s\n' $busy >&2
            # A dry run deletes nothing, so there's nothing to confirm.
            if not set -q _flag_dry_run
                read -l -P "Transfer and delete them anyway? [y/N] " reply
                or return 1
                if not string match -qi -r '^y(es)?$' -- "$reply"
                    echo "Aborted; nothing sent." >&2
                    return 1
                end
            end
        end
        set -a dirs "$dir"
    end

    set -l nas_host nas
    if not ping -c 1 -W 2000 nas >/dev/null 2>&1
        echo "--- Host 'nas' unreachable (DNS may be bypassed by VPN), falling back to 10.0.0.21 ---"
        set nas_host 10.0.0.21
    end

    set -l remote_dir /mnt/tank/media/movies

    # -rlt, not -a: don't push Mac owners/permissions onto the NAS; new files
    # inherit the dataset's ACLs instead.
    # --omit-dir-times: a movie folder that's already in the library (e.g.
    # adding a 480p next to an existing 1080p) is root:root after
    # nas-fix-perms, and only the owner may set a directory's mtime, so
    # rsync would fail with "failed to set times ... Operation not permitted"
    # (exit 23). Folder mtimes don't matter to Jellyfin; file mtimes are kept.
    set -l opts -rlt --omit-dir-times --checksum --partial-dir=.rsync-partial --fsync \
        --remove-source-files --human-readable --info=progress2,stats1 \
        --exclude=.DS_Store --exclude='._*' --exclude=.localized \
        --exclude=.Spotlight-V100 --exclude=.fseventsd --exclude=.Trashes \
        --exclude=.TemporaryItems --exclude=(printf 'Icon\r')
    if set -q _flag_dry_run
        set -a opts --dry-run --itemize-changes
    end

    set -l failed
    set -l sent
    for dir in $dirs
        echo "--- "(basename -- "$dir")" -> $nas_host:$remote_dir/ ---"
        if rsync $opts -- "$dir" "$nas_host":$remote_dir/
            set -a sent "$remote_dir/"(basename -- "$dir")
        else
            set -a failed "$dir"
        end
    end

    # rsync creates everything as the ssh user with Mac-derived modes; give the
    # folders the library's root:root owner and inherited ACL. One call covers
    # them all, so sudo on the NAS asks for the password once.
    set -l owner_failed false
    if not set -q _flag_dry_run; and test (count $sent) -gt 0
        set -l tool (command -s nas-fix-perms; or echo "$HOME/.local/bin/nas-fix-perms")[1]
        if not test -x "$tool"
            echo "Error: nas-fix-perms not found; run install.fish from the disc-backup repo, then re-run." >&2
            set owner_failed true
        else if not "$tool" "$nas_host" $remote_dir $sent
            echo "Error: fixing permissions on $nas_host failed; the files are on the NAS but not yet root-owned." >&2
            echo "       Re-run the same command to retry." >&2
            set owner_failed true
        end
    end

    if test (count $failed) -gt 0
        echo "Error: rsync failed for:" >&2
        printf '    %s\n' $failed >&2
        echo "Local files that didn't make it are still there; re-run to resume." >&2
        return 1
    end
    $owner_failed; and return 1

    if set -q _flag_dry_run
        echo "--- Dry run complete; nothing sent or deleted ---"
    else
        echo "--- Transfer complete ---"
    end
end
