function transfer-movie --description "Move staged movie folders into the NAS library (nas:/mnt/tank/media/movies); resumable on re-run"
    argparse h/help n/dry-run -- $argv
    or return 1

    if set -q _flag_help
        echo "\
transfer-movie — move movie folders from this Mac into the NAS library

USAGE
    transfer-movie <movie dir> [<movie dir> ...]
    transfer-movie -n <movie dir>     # dry run: show what would be sent
    transfer-movie -h | --help

WHAT IT DOES
    1. Send     rsyncs each folder to a hidden staging area on the NAS,
                /mnt/tank/media/movies/.staging/, which Jellyfin ignores (falls
                back to 10.0.0.21 if 'nas' is unreachable). Each local FILE is
                DELETED once it has arrived intact. Local folders are left in
                place (empty ones too), so you can stage the next batch into
                them. macOS clutter (.DS_Store, ._*, etc.) is not sent.
    2. Perms    nas-fix-perms makes the staged folders root:root with the ACL
                (and so the mode) they inherit from the library, using sudo
                over ssh: you're asked for your NAS password once.
    3. Publish  nas-stage renames each folder into the library, so Jellyfin
                sees the whole movie at once, never half of it. If the movie is
                already in the library, the new files are renamed into its
                folder instead, replacing any of the same name.

SAFETY
    - Every transferred file is verified with a whole-file checksum.
    - --checksum: a file already on the NAS is only treated as done (and
      deleted locally) if its contents match, not just its size and date.
    - --fsync: the NAS flushes each file to disk before rsync calls it done.
    - Nothing is published unless the whole folder arrived and its permissions
      are set. A movie that's new to the library also needs its main video.
    - Asks for confirmation if any file in the folder changed in the last
      minute (e.g. MakeMKV still writing). A file that grows mid-transfer
      would be sent incomplete and then deleted locally.

INTERRUPTIONS
    A dropped connection is retried for several minutes, and the Mac is kept
    from idle-sleeping meanwhile. After anything else (Ctrl-C, a crash, a power
    cut, a mistyped sudo password), re-run the same command, even if the local
    folder is empty by now: it picks up at whichever step it had reached. Partly
    sent files are resumed, finished ones are not sent again. Folders still
    waiting in staging are listed at the end of every run."
        return 0
    end

    if test (count $argv) -lt 1
        echo "Usage: transfer-movie [-n] <movie dir> [<movie dir> ...]   (see transfer-movie --help)" >&2
        return 1
    end

    # Find the helpers now, not after an hour of copying.
    set -l fix_perms (command -s nas-fix-perms; or echo "$HOME/.local/bin/nas-fix-perms")[1]
    set -l nas_stage (command -s nas-stage; or echo "$HOME/.local/bin/nas-stage")[1]
    for tool in $fix_perms $nas_stage
        if not test -x "$tool"
            echo "Error: "(basename -- $tool)" not found; run install.fish from the disc-backup repo, then re-run." >&2
            return 1
        end
    end

    # Check every folder before sending anything.
    set -l dirs
    set -l names
    for arg in $argv
        if not test -d "$arg"
            echo "Error: '$arg' is not a directory." >&2
            return 1
        end
        # Absolute, so '.' gets its real name and a ':' in a title can't be
        # mistaken for a remote host by rsync.
        set -l dir (path resolve -- "$arg")
        set -l name (path basename -- "$dir")
        if string match -q '.*' -- "$name"; or test "$dir" = /
            echo "Error: '$arg' is not a movie folder." >&2
            return 1
        end
        set -l quoted (begin; echo "$name"; find "$dir" | string replace -- "$dir" ""; end | string match -r ".*['’‘].*")
        if test (count $quoted) -gt 0
            echo "Error: these names have an apostrophe; rename them first:" >&2
            printf '    %s\n' $quoted >&2
            return 1
        end
        if contains -- "$name" $names
            echo "Error: more than one folder named '$name' given." >&2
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
        set -a names "$name"
    end

    set -l nas_host nas
    if not ping -c 1 -W 2000 nas >/dev/null 2>&1
        echo "--- Host 'nas' unreachable (DNS may be bypassed by VPN), falling back to 10.0.0.21 ---"
        set nas_host 10.0.0.21
    end

    set -l remote_dir /mnt/tank/media/movies

    # -rlt, not -a: don't push Mac owners/permissions onto the NAS; new files
    # inherit the dataset's ACLs instead.
    # --omit-dir-times: a staged folder is root:root after nas-fix-perms, and
    # only the owner may set a directory's mtime, so re-running after that
    # point would fail with "failed to set times ... Operation not permitted"
    # (exit 23). Folder mtimes don't matter to Jellyfin; file mtimes are kept.
    # --compare-dest: files already in the library aren't sent again.
    # --partial-dir, not --inplace: a file in staging under its real name is
    # always complete, so a cut-off one can never be published.
    # ServerAlive*: notice a dead connection within a minute instead of hanging.
    set -l opts -rlt --omit-dir-times --checksum --partial-dir=.rsync-partial --fsync \
        --compare-dest=$remote_dir --remove-source-files \
        --human-readable --info=progress2,stats1 \
        -e 'ssh -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=4' \
        --exclude=.DS_Store --exclude='._*' --exclude=.localized \
        --exclude=.Spotlight-V100 --exclude=.fseventsd --exclude=.Trashes \
        --exclude=.TemporaryItems --exclude=(printf 'Icon\r')
    if set -q _flag_dry_run
        set -a opts --dry-run --itemize-changes
    end

    # Ctrl-C reaches rsync and its ssh, not fish, and depending on which dies
    # first rsync exits 20 or 255, the latter just like a dropped connection.
    # So run it under a sh that remembers the Ctrl-C and exits 130.
    set -l catch_int 'trap "int=1" INT; "$@"; rc=$?; [ -z "$int" ] || exit 130; exit $rc'

    set -l failed
    set -l sent
    for i in (seq (count $dirs))
        set -l dir $dirs[$i]
        set -l name $names[$i]
        # Not the plain name: rsync can't send to a path containing [..].
        set -l stage ("$nas_stage" $nas_host $remote_dir path "$name")
        or return 1

        if set -q _flag_dry_run
            echo "--- $name -> $nas_host:$remote_dir/ (dry run) ---"
            rsync $opts -- "$dir" "$nas_host:$stage/new/"
            or set -a failed "$name"
            continue
        end

        # nas-stage begin stops leftover rsyncs on the NAS, so make sure there
        # isn't a live one, e.g. in another terminal.
        if ps -axww -o command= | string match -q -- "*rsync *$stage/new/*"
            echo "Error: '$name' is already being transferred by another rsync on this Mac." >&2
            set -a failed "$name"
            continue
        end

        echo "--- $name -> $nas_host:$remote_dir/.staging/ ---"
        set -l rc 1
        for attempt in (seq 10)
            "$nas_stage" $nas_host $remote_dir begin "$name"
            set rc $status
            if test $rc -eq 0
                sh -c $catch_int sh caffeinate -i rsync $opts --temp-dir="$stage/tmp" -- "$dir" "$nas_host:$stage/new/"
                set rc $status
            end
            # Only connection trouble is worth retrying: 10 socket I/O,
            # 12 protocol stream, 30/35 timeouts, 255 ssh.
            contains -- $rc 10 12 30 35 255; and test $attempt -lt 10
            or break
            set -l wait (math "min($attempt * 10, 60)")
            echo "--- Connection lost (exit $rc); resuming in $wait s (Ctrl-C to stop) ---" >&2
            sleep $wait
            or return 130
        end

        switch $rc
            case 0
                set -a sent "$name"
            case 20 130
                # 130 is Ctrl-C (see catch_int), 20 another signal to rsync.
                echo "Interrupted; nothing lost. Re-run the same command to resume." >&2
                return 130
            case '*'
                set -a failed "$name"
        end
    end

    if set -q _flag_dry_run
        if test (count $failed) -gt 0
            echo "Error: dry run failed for:" >&2
            printf '    %s\n' $failed >&2
            return 1
        end
        echo "--- Dry run complete; nothing sent or deleted ---"
        return 0
    end

    # rsync creates everything as the ssh user with Mac-derived modes; give the
    # folders the library's root:root owner and inherited ACL before Jellyfin
    # can see them. One call covers them all, so sudo asks for the password
    # once. It gives up if nobody types it in time, hence the offer to retry.
    set -l unpublished
    if test (count $sent) -gt 0
        set -l staged
        for name in $sent
            set -a staged ("$nas_stage" $nas_host $remote_dir path "$name")"/new/$name"
        end
        set -l perms_ok true
        while not "$fix_perms" $nas_host $remote_dir $staged
            set perms_ok false
            isatty stdin; or break
            read -l -P "Setting permissions failed. Try again? [Y/n] " reply
            or break
            string match -qi -r '^no?$' -- "$reply"; and break
            set perms_ok true
        end

        if $perms_ok
            echo "--- Publishing to the library ---"
            for name in $sent
                "$nas_stage" $nas_host $remote_dir publish "$name"
                or set -a unpublished "$name"
            end
        else
            set unpublished $sent
        end
    end

    set -l result 0
    if test (count $failed) -gt 0
        echo "Error: transfer failed for:" >&2
        printf '    %s\n' $failed >&2
        echo "Local files that didn't make it are still there; re-run to resume." >&2
        set result 1
    end
    if test (count $unpublished) -gt 0
        echo "Error: not in the library yet:" >&2
        printf '    %s\n' $unpublished >&2
        echo "What was sent is safe in $remote_dir/.staging/; re-run the same command to finish." >&2
        set result 1
    end
    for name in ("$nas_stage" $nas_host $remote_dir list)
        contains -- "$name" $failed $unpublished; and continue
        echo "Note: '$name' is still in staging from an earlier run; run transfer-movie on it to finish." >&2
    end

    test $result -eq 0; and echo "--- Transfer complete ---"
    return $result
end
