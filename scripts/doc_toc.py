#!/usr/bin/env python3
"""Writes or checks the table of contents of every Markdown document in the repository.

The list sits between `<!-- TOC:BEGIN -->` and `<!-- TOC:END -->` in a collapsed
`<details>` block, right after the `#` title (at the top when there is no title).
It links every `##` and `###` heading with GitHub's anchor rules. A document with fewer
than two such headings gets no list. Headings inside fenced code blocks are ignored.
Tracked and untracked, not ignored files are included. Old `<!-- toc -->` blocks are
replaced. Standard library only.

    python scripts/doc_toc.py          # rewrite the lists
    python scripts/doc_toc.py --check  # exit 1 when a list is missing or out of date
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
START = "<!-- TOC:BEGIN -->"
END = "<!-- TOC:END -->"
OLD_MARKERS = (("<!-- toc -->", "<!-- /toc -->"),)
OPEN = ["<details>", "<summary>Table of Contents</summary>", ""]
CLOSE = ["", "</details>"]
TITLE = re.compile(r"^#\s+\S")
HEADING = re.compile(r"^(#{2,3})\s+(.+?)\s*#*\s*$")
HEADING_IMAGE = re.compile(r"(?:&nbsp;)?(?:\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)|!\[[^\]]*\]\([^)]*\))")
FENCE = re.compile(r"^\s*(```|~~~)")


def slug(text, seen):
    """GitHub's anchor for heading `text`; repeats get `-1`, `-2` and so on."""
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"<[^>]+>", "", text)
    text = text.replace("`", "").replace("*", "").lower()
    base = re.sub(r"[^\w\- ]", "", text).replace(" ", "-")
    count = seen.get(base, 0)
    seen[base] = count + 1
    return base if count == 0 else f"{base}-{count}"


def label(text):
    """The heading text for a link label: inner links lose their targets."""
    return re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)


def without_toc(lines):
    for start_marker, end_marker in ((START, END),) + OLD_MARKERS:
        while start_marker in lines:
            start = lines.index(start_marker)
            end = lines.index(end_marker, start)
            rest = lines[end + 1:]
            if rest and rest[0] == "":
                rest = rest[1:]
            lines = lines[:start] + rest
    return lines


def title_index(lines):
    """Index of the `#` title line outside code fences, or None."""
    fenced = False
    for index, line in enumerate(lines):
        if FENCE.match(line):
            fenced = not fenced
        elif not fenced and TITLE.match(line):
            return index
    return None


def headings(lines):
    """(line index, level, text) of each `##` and `###` heading outside code fences."""
    fenced = False
    for index, line in enumerate(lines):
        if FENCE.match(line):
            fenced = not fenced
            continue
        match = None if fenced else HEADING.match(line)
        if match:
            yield index, len(match.group(1)), HEADING_IMAGE.sub("", match.group(2)).strip()


def with_toc(text):
    """`text` with its table of contents rebuilt; no list when it has fewer than two sections."""
    lines = without_toc(text.split("\n"))
    found = list(headings(lines))
    if len(found) < 2:
        return "\n".join(lines)
    seen = {}
    entries = []
    for _, level, heading in found:
        indent = "  " * (level - 2)
        entries.append(f"{indent}- [{label(heading)}](#{slug(heading, seen)})")
    block = [START] + OPEN + entries + CLOSE + [END, ""]
    title = title_index(lines)
    if title is None:
        return "\n".join(block + lines)
    at = title + 1
    while at < len(lines) and lines[at] == "":
        at += 1
    return "\n".join(lines[:title + 1] + [""] + block + lines[at:])


def documents():
    listed = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "--", "*.md"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=True,
    ).stdout.split("\n")
    return sorted({ROOT / name for name in listed if name and (ROOT / name).is_file()})


def main(arguments):
    check = "--check" in arguments
    stale = []
    for path in documents():
        raw = path.read_bytes().decode("utf-8")
        crlf = "\r\n" in raw
        text = raw.replace("\r\n", "\n")
        updated = with_toc(text)
        if updated != text:
            stale.append(path.relative_to(ROOT).as_posix())
            if not check:
                if crlf:
                    updated = updated.replace("\n", "\r\n")
                path.write_bytes(updated.encode("utf-8"))
    for name in stale:
        print(("out of date: " if check else "updated: ") + name)
    return 1 if check and stale else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
