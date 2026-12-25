#!/usr/bin/env python3
"""Checks `disc` against the real discs and library, without changing either.

    scripts/check_library.py                         # every show in tests/cases/
    scripts/check_library.py --all                   # the films too
    scripts/check_library.py "Death Note (2006)"     # only these

CI can't do this: it has neither the discs nor the library. So run it after a change to how `disc`
recognizes videos. For each title in tests/cases/, it has `disc` read the ISOs on the NAS and
compare them with the library, then checks every name against the case. All the shows take most of
an hour. The network share with the library has to be connected.

`disc` runs with --plan, which stops before anything is ripped or sent, and with folders of its own,
so your drafts and backups stay out of it. Don't run it while the NAS is getting one of the titles.
"""

import argparse
import os
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
CASES = REPO / "tests" / "cases"
# 00800.mpls             42:06   7935 MB  = S01E02   # a note
LINE = re.compile(r"(\S.*?)\s+(?:\d+:)?\d+:\d\d\s+\d+ [MG]B\s+= (.*?)(?:\s+# .*)?")
SEASON = re.compile(r"Season \d+/")
IN_LIBRARY = "# Already in the library"


class Case:
    def __init__(self, path):
        self.answers = {}
        self.extras = ""
        disc = section = None
        for line in path.read_text().splitlines():
            if line.startswith("library: "):
                self.library = line.removeprefix("library: ")
            elif line.startswith("folder: "):
                folder = line.removeprefix("folder: ")
                self.title = re.sub(r" \[tmdbid-\d+\]$", "", folder)
            elif line.startswith("[disc "):
                section, disc = "disc", line[len("[disc ") : -1]
            elif re.fullmatch(r"\[[a-z ]+\]", line):
                section = line[1:-1]
            elif section == "extras list":
                self.extras += line + "\n"
            elif section == "disc" and line.count("|") >= 5:
                fields = [field.strip() for field in line.split("|", 5)]
                self.answers[disc, fields[0]] = fields[5]


def read_draft(text):
    """What the draft suggests for each title, and which of them the library has."""
    suggested, in_library = {}, set()
    disc, notes = None, []
    for line in text.splitlines():
        if line.startswith("#"):
            notes.append(line)
            continue
        if line.startswith("["):
            disc = line[1:-1]
        elif match := LINE.fullmatch(line):
            suggested[disc, match[1]] = match[2]
            if any(note.startswith(IN_LIBRARY) for note in notes):
                in_library.add((disc, match[1]))
        notes = []
    return suggested, in_library


def name_of(choice):
    """What it is, without the mark, or the season that the extras of a show go in anyway."""
    return SEASON.sub("", choice.lstrip("?! "))


def is_right(answer, suggested):
    mark = answer[0] if answer[0] in "?!" else ""
    answer = answer.lstrip("?! ")
    if mark == "!":  # Only a person can know this one.
        return True
    if mark == "?" and suggested.startswith("?"):
        return True
    if SEASON.match(suggested) and not SEASON.match(answer):
        # That's where the extras of a show go anyway.
        suggested = SEASON.sub("", suggested)
    return suggested == answer


def check(case, program, work):
    """Runs `disc` on a title and returns what's wrong, and how many videos it recognized."""
    home, state = work / "home", work / "state"
    (home / "Movies" / "backup").mkdir(parents=True, exist_ok=True)
    extras = work / "extras.txt"
    extras.write_text(case.extras)
    env = os.environ | {
        "HOME": str(home),
        "XDG_STATE_HOME": str(state),
        "XDG_CACHE_HOME": str(work / "cache"),
        "TMPDIR": str(work / "tmp"),
        "VISUAL": "true",
    }
    (work / "tmp").mkdir(exist_ok=True)
    # It can't ask anything here. By the time it wants to, the suggestions are there.
    result = subprocess.run(
        [program, "add", case.title, "--extras", extras, "--plan"],
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    draft = state / "disc" / case.title / "suggested.txt"
    if not draft.exists():
        return [f"disc didn't get to the suggestions:\n{result.stdout}"], 0
    suggested, in_library = read_draft(draft.read_text())
    wrong = []
    names = {name_of(choice) for choice in suggested.values()}
    for (disc, key), answer in case.answers.items():
        found = suggested.pop((disc, key), None)
        if found is None and (answer.endswith("skip") or name_of(answer) in names):
            # MakeMKV can list the same video under another number.
            print(f"  ({disc} doesn't have {key} now)")
        elif found is None:
            wrong.append(f"{disc}, {key}: missing, and should be {answer}")
        elif not is_right(answer, found):
            wrong.append(f"{disc}, {key}: {found}, and should be {answer}")
    known = {disc for disc, _ in case.answers}
    for disc in sorted({disc for disc, _ in suggested} - known):
        print(f"  (the case doesn't have {disc})")
    for disc, key in ((disc, key) for disc, key in suggested if disc in known):
        print(f"  (the case doesn't have {disc}, {key})")
    return wrong, len(in_library)


def detach_images(work):
    """Detaches ISOs that a stopped `disc` left behind. Returns whether they're all gone."""

    def mounted():
        info = subprocess.run(
            ["hdiutil", "info", "-plist"], capture_output=True, check=True
        )
        for image in plistlib.loads(info.stdout)["images"]:
            for entity in image["system-entities"]:
                point = entity.get("mount-point")
                if point and work in Path(os.path.realpath(point)).parents:
                    yield point

    for point in list(mounted()):
        subprocess.run(["hdiutil", "detach", point], stdout=subprocess.DEVNULL)
    return not list(mounted())


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("titles", nargs="*", metavar="TITLE")
    parser.add_argument("--all", action="store_true", help="check the films too")
    args = parser.parse_args()

    cases = [Case(path) for path in sorted(CASES.glob("*.txt"))]
    if args.titles:
        unknown = set(args.titles) - {case.title for case in cases}
        if unknown:
            sys.exit(f"tests/cases/ doesn't have {', '.join(sorted(unknown))}")
        cases = [case for case in cases if case.title in args.titles]
    elif not args.all:
        cases = [case for case in cases if case.library == "shows"]

    subprocess.run(["cargo", "build", "--release", "--locked"], cwd=REPO, check=True)
    work = Path(os.path.realpath(tempfile.mkdtemp(prefix="check-library-")))
    failed = []
    try:
        # A copy, so that building again meanwhile doesn't matter.
        program = shutil.copy(REPO / "target" / "release" / "disc", work / "disc")
        for case in cases:
            print(f"{case.title} ...", flush=True)
            start = time.monotonic()
            wrong, recognized = check(case, program, work)
            minutes = (time.monotonic() - start) / 60
            print(
                f"  {len(case.answers)} titles, {len(wrong)} wrong, "
                f"{recognized} already in the library ({minutes:.1f} min)",
                flush=True,
            )
            for line in wrong:
                print(f"  {line}", flush=True)
            if wrong:
                failed.append(case.title)
    finally:
        # Deleting a folder with an ISO mounted in it can take the Mac down.
        if detach_images(work):
            shutil.rmtree(work)
        else:
            print(f"An ISO is still mounted in {work}. Detach it, then delete that.")
    if failed:
        sys.exit(f"\nWrong: {', '.join(failed)}")
    print("\nEverything is right.")


if __name__ == "__main__":
    main()
