#!/usr/bin/env python3
"""Runs a cargo command and puts what went wrong into annotations, which can be read from
the public API without a login, as the logs cannot.

    annotate.py check  cargo check ...       compiler errors (adds --message-format=json)
    annotate.py test   cargo test ...        names and messages of the failed tests
    annotate.py format cargo fmt             the formatter's changes, as a packed patch
"""
import base64
import json
import re
import subprocess
import sys
import zlib

# GitHub shows ten annotations of a kind for each step, and cuts long ones.
PER_STEP = 10
SIZE = 3800


def annotate(title, lines):
    """Lines packed into as few annotations as they need, the last saying what was left out."""
    blocks, block = [], ""
    for line in lines:
        line = line[: SIZE - 1]
        if block and len(block) + len(line) + 1 > SIZE:
            blocks.append(block)
            block = ""
        block += line + "\n"
    if block:
        blocks.append(block)
    if len(blocks) > PER_STEP:
        left = len(blocks) - PER_STEP
        blocks = blocks[:PER_STEP]
        title = f"{title} (+{left} left out)"
    for n, text in enumerate(blocks, 1):
        text = text.replace("%", "%25").replace("\r", "").replace("\n", "%0A")
        print(f"::error title={title} {n}/{len(blocks)}::{text}", flush=True)


def check(command):
    run = subprocess.Popen(
        [*command[:2], "--message-format=json", *command[2:]],
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    found, seen, count = [], set(), 0
    for line in run.stdout:
        try:
            message = json.loads(line)
        except ValueError:
            print(line, end="")
            continue
        said = message.get("message")
        if message.get("reason") != "compiler-message" or not said:
            continue
        print(said.get("rendered") or "", end="")
        if said["level"] not in ("error", "warning"):
            continue
        at = next((s for s in said["spans"] if s["is_primary"]), None)
        where = f"{at['file_name']}:{at['line_start']}:{at['column_start']}" if at else "-"
        label = f" | {at['label']}" if at and at.get("label") else ""
        code = (said.get("code") or {}).get("code") or ""
        notes = "".join(f" | {c['message']}" for c in said["children"][:3])
        text = f"{said['level'][0].upper()} {where} {code} {said['message']}{label}{notes}"
        text = " ".join(text.split())[:420]
        if text not in seen:
            seen.add(text)
            count += said["level"] == "error"
            found.append((said["level"] != "error", text))
    code = run.wait()
    if code:
        found.sort(key=lambda f: f[0])
        annotate(f"{count} compiler errors", [text for _, text in found])
    return code


def test(command):
    run = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8",
        errors="replace",
    )
    log = []
    for line in run.stdout:
        print(line, end="", flush=True)
        log.append(line.rstrip("\n"))
    code = run.wait()
    totals = [line for line in log if line.startswith("test result:")]
    for line in totals:
        print(f"::notice title=tests::{line}")
    if code:
        lines, inside = [], False
        for line in log:
            if re.match(r"---- .* stdout ----", line):
                inside, room = True, 900
            elif inside and (line.startswith("failures:") or room <= 0):
                inside = False
            if inside and line.strip():
                lines.append(line[:600])
                room -= len(line)
        lines += [line for line in log if re.match(r"error(\[|:)", line)][:20]
        failed = [line for line in log if re.match(r"test .* \.\.\. FAILED", line)]
        annotate(f"{len(failed)} failed tests", lines or log[-40:])
    return code


def form(command):
    subprocess.run(command, check=True)
    patch = subprocess.run(["git", "diff", "-U0", "--", "*.rs"], stdout=subprocess.PIPE).stdout
    # The compiler is to see the lines as they are committed.
    subprocess.run(["git", "checkout", "--", "*.rs"], check=True)
    if not patch:
        return 0
    text = base64.b64encode(zlib.compress(patch, 9)).decode()
    annotate("rustfmt", [text[i : i + SIZE - 2] for i in range(0, len(text), SIZE - 2)])
    return 1


if __name__ == "__main__":
    sys.exit({"check": check, "test": test, "format": form}[sys.argv[1]](sys.argv[2:]))
