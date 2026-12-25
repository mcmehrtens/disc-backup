#!/usr/bin/env python3
"""Runs a command in a terminal and types the answers.

terminal.py ANSWERS COMMAND...   where ANSWERS has a line per question: "part of it => answer"
"""
import os
import pty
import select
import sys

answers = [line.split(" => ", 1) for line in sys.argv[1].splitlines()]
pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[2], sys.argv[2:])
said = b""
seen = 0
while True:
    # A question without an answer would otherwise wait forever.
    if not select.select([fd], [], [], 60)[0]:
        os.write(fd, b"\x04")
        said += b"\n(no answer was given)\n"
    try:
        data = os.read(fd, 65536)
    except OSError:
        break
    if not data:
        break
    said += data
    if answers and answers[0][0].encode() in said[seen:]:
        seen = len(said)
        os.write(fd, answers.pop(0)[1].encode() + b"\n")
sys.stdout.buffer.write(said)
sys.stdout.flush()
if answers:
    sys.exit(f"never asked: {answers}")
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]))
