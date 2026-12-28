#!/usr/bin/env python3
"""Writes tessdata.json: the size and the SHA-256 of the language data that the app offers to download.

    python3 -I crates/deck-vision/data/generate.py

It reads each file of the pinned commit of tesseract-ocr/tessdata_fast once, some 320 MB in all, and keeps
none of them. What arrives is compared with the list of files that git has of the commit. Python 3.9 or
later, nothing else. To move to newer data, change the commit, run it, and run the tests of the crate.
"""

import hashlib
import json
import re
import urllib.request
from pathlib import Path

COMMIT = "87416418657359cb625c412a48b6e1d6d41c29bd"
REPOSITORY = "tesseract-ocr/tessdata_fast"
TREE = f"https://api.github.com/repos/{REPOSITORY}/git/trees/{COMMIT}"
FILES = f"https://raw.githubusercontent.com/{REPOSITORY}/{COMMIT}"
END = ".traineddata"
HERE = Path(__file__).resolve().parent


def main():
    source = (HERE / "../src/language.rs").read_text(encoding="utf-8")
    wanted = re.findall(r'^    l\("[^"]+", "([^"]+)"', source, re.MULTILINE)
    with urllib.request.urlopen(TREE, timeout=60) as answer:
        tree = json.load(answer)["tree"]
    known = {entry["path"]: (entry["size"], entry["sha"]) for entry in tree if entry["type"] == "blob"}
    lines = []
    for code in sorted(wanted):
        size, blob = known[code + END]
        content = hashlib.sha256()
        of_git = hashlib.sha1(f"blob {size}\0".encode())
        with urllib.request.urlopen(f"{FILES}/{code}{END}", timeout=60) as answer:
            while part := answer.read(1 << 16):
                content.update(part)
                of_git.update(part)
        if of_git.hexdigest() != blob:
            raise SystemExit(f"{code}: this is not the file of the commit")
        lines.append(f'    "{code}": {{ "size": {size}, "sha256": "{content.hexdigest()}" }}')
        print(code, size, flush=True)
    text = f'{{\n  "commit": "{COMMIT}",\n  "files": {{\n' + ",\n".join(lines) + "\n  }\n}\n"
    (HERE / "tessdata.json").write_text(text, encoding="utf-8")


main()
