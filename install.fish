#!/usr/bin/env fish
# Symlink the tools from this repo into place so edits here are live.
set -l repo (cd (dirname (status filename)); and pwd)
mkdir -p ~/.local/bin ~/.config/fish/functions
ln -sfn "$repo/mkbdiso" ~/.local/bin/mkbdiso
ln -sfn "$repo/backup-movie.fish" ~/.config/fish/functions/backup-movie.fish
chmod +x "$repo/mkbdiso"
echo "installed:"
ls -l ~/.local/bin/mkbdiso ~/.config/fish/functions/backup-movie.fish
echo
echo "optional validator for backup-movie's Blu-ray checks: brew install libbluray   (provides bd_info)"
echo "MakeMKV.app in /Applications is used as a validator when present."
