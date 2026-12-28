#!/usr/bin/env python3
"""Collects the notices of others that a package of rizzy-deck has to bring.

    scripts/make-notices.py [--target TRIPLE] FOLDER   write them, for this computer's system by default
    scripts/make-notices.py --check [--target TRIPLE]  only check the licenses, for all systems by default

FOLDER is "licenses" beside the built program; the scripts that make packages take it from there. In it are:

    third-party.txt             the Rust crates in the program, with source and license texts
    rust-standard-library.html  the same for Rust's standard library, as Rust ships it
    the files of packaging/licenses/files.txt

It is made anew for every build and not kept in the repository, because it depends on Cargo.lock, on the
system and on the version of Rust.

It ends with an error if a license is not in ALLOWED or, for a crate, in COPYLEFT below, and if a text is
missing. It also looks for licenses that a crate does not name in its Cargo.toml.

Needs Python 3.8 or later, cargo and rustc, and nothing from PyPI.
"""

import argparse
import fnmatch
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import zlib
from collections import defaultdict, namedtuple
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEXTS = ROOT / "packaging/licenses/texts"
FILES = ROOT / "packaging/licenses/files.txt"
LOCK = ROOT / "Cargo.lock"
GENERATED = "third-party.txt"
RUST = "rust-standard-library.html"

# What the packages contain: the program, the camera components of Windows and macOS, and the library of the
# Discord plugin, which is only in a build with RIZZY_DECK_BUNDLE_PLUGIN=1.
ROOTS = ("rizzy-deck", "deck-vcam", "deck-sunbird-native")
TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
)

# Licenses that fit a program under the MIT license and ask for no more than their notice. Where a crate
# leaves the choice, the first one of this list is taken.
ALLOWED = (
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "BSL-1.0",
    "MIT-0",
    "MIT-CMU",
    "0BSD",
    "Unlicense",
    "CC0-1.0",
    "WTFPL",
    "BlueOak-1.0.0",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    "CDLA-Permissive-2.0",  # data: the certificates of webpki-roots
    "OFL-1.1",  # fonts: they may be built in, but not sold alone
    "FTL",  # FreeType: wants to be named in the documentation, which third-party.txt does
)

# Licenses that ask for the source of the part they cover. Each is only allowed for the crates named here:
# another crate has to be looked at first.
Copyleft = namedtuple("Copyleft", "crates means")
COPYLEFT = {
    "MPL-2.0": Copyleft(
        (
            "symphonia",
            "symphonia-bundle-flac",
            "symphonia-bundle-mp3",
            "symphonia-codec-aac",
            "symphonia-codec-adpcm",
            "symphonia-codec-alac",
            "symphonia-codec-pcm",
            "symphonia-codec-vorbis",
            "symphonia-common",
            "symphonia-core",
            "symphonia-format-isomp4",
            "symphonia-format-mkv",
            "symphonia-format-ogg",
            "symphonia-format-riff",
            "symphonia-metadata",
            "symphonia-opus",  # by someone else than the others, in a repository of its own
            "option-ext",
        ),
        "The Mozilla Public License covers the files of these crates and nothing else, so Rizzy Deck stays under\n"
        "the MIT license. Whoever passes the program on has to say where the source of the crates is, which is\n"
        "below. They are used unchanged. Changed files of theirs would have to be published under the same license.",
    ),
    "LGPL-2.1-or-later": Copyleft(
        ("wayland-protocols-plasma", "wayland-protocols-misc"),
        "The code of these crates is under the MIT license, but some of the descriptions of KDE's Wayland protocols\n"
        "in them are under the GNU Lesser General Public License, version 2.1 or later. The names, numbers and\n"
        "types of messages are generated from those and are in the program; the same goes for\n"
        "crates/deck-input/protocols/fake-input.xml in the source of Rizzy Deck. We understand section 5 of the\n"
        "license to leave the use of such interface data free. In any case, the source of the crates is below, and\n"
        "Rizzy Deck can be built with changed ones from https://github.com/lyuksovannyy/rizzy-deck.",
    ),
}
COPYLEFT_NAMES = re.compile(r"^(A?GPL|LGPL|MPL|EPL|EUPL|CDDL|CPL|OSL|SSPL|CC-BY-(SA|NC|ND))")

# Files with a license that nothing in the program is used under, and why.
NOT_USED = {
    ("freetype-sys", "freetype2/docs/GPLv2.TXT"): "FreeType is used under its other license, the FTL",
    ("zstd-sys", "zstd/COPYING"): "Zstandard is used under its other license, BSD",
    ("cosmic-text", "fonts/*"): "the fonts are for its examples",
    ("quickjs-jit-sys", "vendor/wasi-libc/*"): "it is for WebAssembly only",
}

# Files with a license whose name does not say so.
MORE_FILES = {("freetype-sys", "freetype2/src/bdf/README"), ("freetype-sys", "freetype2/src/pcf/README")}

# A name of a file with a license or notice. The second kind is always kept, whatever license it has.
LICENSE_FILE = re.compile(r"(^|[._ -])(un)?licen[sc]es?([._ -]|\d|$)|^copying|^(ftl|gplv\d|ofl)\.txt$", re.I)
NOTICE_FILE = re.compile(r"^(copyright|notice|patents|third[_-]?party|acknowledge?ments?)([._ -]|$)|third-party", re.I)
LICENSE_FOLDER = re.compile(r"^\.?licen[sc]es$", re.I)
NOT_TEXT = (".rs", ".c", ".cc", ".cpp", ".h", ".py", ".js", ".sh", ".html", ".svg", ".json", ".toml", ".bin", ".zst")
# Folders whose content does not end up in a program.
NOT_BUILT = {"test", "tests", "testdata", "test_data", "autotests", "benches", "examples", "fixtures", "target", ".git"}


class Problem(Exception):
    pass


# ---------------------------------------------------------------- licenses


def parse(expression):
    """The choices of an SPDX expression, each a list of licenses that all apply."""
    # "MIT/Apache-2.0" is an old way to write OR.
    tokens = re.findall(r"[()]|[^\s()]+", expression.replace("/", " OR "))
    position = 0

    def peek():
        return tokens[position].upper() if position < len(tokens) else ""

    def take():
        nonlocal position
        if position == len(tokens):
            raise Problem(f'"{expression}" is not a license')
        position += 1
        return tokens[position - 1]

    def atom():
        name = take()
        if name == "(":
            inner = either()
            if take() != ")":
                raise Problem(f'"{expression}" is not a license')
            return inner
        if name.upper() in ("AND", "OR", "WITH", ")"):
            raise Problem(f'"{expression}" is not a license')
        if peek() == "WITH":
            take()
            name = f"{name} WITH {take()}"
        return [[name]]

    def both():
        choices = atom()
        while peek() == "AND":
            take()
            choices = [a + [b for b in right if b not in a] for right in atom() for a in choices]
        return choices

    def either():
        choices = both()
        while peek() == "OR":
            take()
            choices = choices + both()
        return choices

    result = either()
    if position != len(tokens):
        raise Problem(f'"{expression}" is not a license')
    return result


def family(name):
    """The text that a license has: exceptions and "or later" do not change it."""
    return re.sub(r"(-only|-or-later|\+)$", "", name.split(" WITH ")[0])


# The titles of licenses, and sentences that only one of them has, in small letters and with single spaces.
SENTENCES = (
    ("mozilla public license,? version 2.0 1. definitions|mozilla public license,? version 2.0 =+", "MPL-2.0"),
    (r"mozilla public license,? version 1\.1? ", "MPL-1.1"),
    ("gnu (lesser|library) general public license version 2(.1)?, (february 1999|june 1991)", "LGPL-2.1"),
    ("gnu lesser general public license version 3, 29 june 2007", "LGPL-3.0"),
    ("gnu affero general public license version 3, 19 november 2007", "AGPL-3.0"),
    ("gnu general public license version 2, june 1991", "GPL-2.0"),
    ("gnu general public license version 3, 29 june 2007", "GPL-3.0"),
    ("apache license,? version 2.0, january 2004", "Apache-2.0"),
    ("sil open font license version 1.1", "OFL-1.1"),
    ("the freetype project license", "FTL"),
    ("boost software license - version 1.0", "BSL-1.0"),
    ("unicode license v3", "Unicode-3.0"),
    ("unicode, inc. license agreement - data files and software", "Unicode-DFS-2016"),
    ("community data license agreement . permissive . version 2.0", "CDLA-Permissive-2.0"),
    ("cc0 1.0 universal", "CC0-1.0"),
    ("this is free and unencumbered software released into the public domain", "Unlicense"),
    ("do what the fuck you want to public license", "WTFPL"),
    ("this software is provided 'as-is', without any express or implied", "Zlib"),
)


def recognize(text):
    """The licenses that a file has the text of. Naming one is not enough."""
    words = " ".join(re.sub(r"(?m)^[\s#/*>-]+", "", text.lower()).replace("\u2019", "'").split())
    found = [name for pattern, name in SENTENCES if re.search(pattern, words)]
    if re.search("permission is hereby granted, free of charge, to any person obtaining a copy of this software", words):
        found.append("MIT" if "permission notice" in words else "MIT-0")
    if "redistribution and use in source and binary forms" in words:
        found.append("BSD-3-Clause" if re.search("used to (endorse|promote)", words) else "BSD-2-Clause")
    if re.search(r"permission to use, copy, modify,? (and/or |and )?(distribute|sell)", words):
        if "advertising or publicity" in words:
            found.append("MIT-CMU")
        else:
            found.append("ISC" if re.search("notices? (and this permission notice )?appears? in all", words) else "0BSD")
    return found


def is_allowed(name, crate):
    return name in ALLOWED or (name in COPYLEFT and crate in COPYLEFT[name].crates)


def rank(name):
    return ALLOWED.index(name) if name in ALLOWED else len(ALLOWED)


# ---------------------------------------------------------------- crates


class Crate:
    def __init__(self, package):
        self.name = package["name"]
        self.version = package["version"]
        self.folder = Path(package["manifest_path"]).parent
        self.expression = package.get("license")
        self.license_file = package.get("license_file")
        self.repository = re.sub(r"(\.git)?/*$", "", package.get("repository") or "")
        self.authors = package.get("authors") or []
        self.registry = package.get("source") or ""

    def __str__(self):
        return f"{self.name} {self.version}"

    @property
    def is_from_crates_io(self):
        return "github.com/rust-lang/crates.io-index" in self.registry or "index.crates.io" in self.registry

    @property
    def page(self):
        if self.is_from_crates_io:
            return f"https://crates.io/crates/{self.name}/{self.version}"
        return self.registry.replace("git+", "", 1)

    @property
    def archive(self):
        """Where exactly this source is."""
        if self.is_from_crates_io:
            return f"https://static.crates.io/crates/{self.name}/{self.name}-{self.version}.crate"
        return self.page

    def files(self):
        """Every file that a program can be built from, in a fixed order."""
        for place, folders, names in os.walk(self.folder):
            folders[:] = sorted(name for name in folders if name.lower() not in NOT_BUILT)
            for name in sorted(names):
                yield Path(place, name)

    def texts(self):
        """Its files with licenses and notices: path in the crate, whether it is a notice, text."""
        for path in self.files():
            inner = path.relative_to(self.folder)
            is_notice = bool(NOTICE_FILE.search(path.name))
            is_license = LICENSE_FILE.search(path.name) or any(LICENSE_FOLDER.match(p) for p in inner.parts[:-1])
            is_named = inner.as_posix() == self.license_file or (self.name, inner.as_posix()) in MORE_FILES
            if is_named or ((is_notice or is_license) and path.suffix.lower() not in NOT_TEXT):
                yield inner.as_posix(), is_notice, path.read_text(encoding="utf-8", errors="replace")
        syntaxes = self.folder / "generated/acknowledgements_full.bin"
        if self.name == "two-face" and syntaxes.is_file():
            yield from two_face(syntaxes.read_bytes())

    def tagged(self):
        """The licenses that its files say they have: license, file."""
        for path in self.files():
            if path.stat().st_size > 4_000_000:
                continue
            for tag in re.findall(rb"SPDX-License-Identifier:[ \t]*([^\r\n]+)", path.read_bytes()):
                # What follows the license is the end of a comment.
                text = re.sub(r"\s*(\*/|-->|\]\]>|\*\)|[\"'`#;\\]).*$", "", tag.decode("utf-8", "replace")).strip()
                yield text, path.relative_to(self.folder).as_posix()


def two_face(packed):
    """The licenses of the syntaxes and themes in the crate two-face, which has them in one packed file: two
    lists, each entry of which is a number for the license, its text and the file it was."""
    try:
        data = zlib.decompress(packed)
        position = 0

        def number(form):
            nonlocal position
            value = struct.unpack_from(form, data, position)[0]
            position += struct.calcsize(form)
            return value

        def string():
            nonlocal position
            size = number("<Q")
            if position + size > len(data):
                raise ValueError("it ends too early")
            position += size
            return data[position - size : position].decode("utf-8")

        found = []
        for _ in range(2):
            for _ in range(number("<Q")):
                number("<I")
                text = string()
                found.append((string(), False, text))
        if position != len(data) or not found:
            raise ValueError("there is more in it")
        return found
    except (ValueError, struct.error, zlib.error) as error:
        raise Problem(f"the licenses of the syntaxes in two-face cannot be read: {error}") from error


Text = namedtuple("Text", "license crate where text")


class Notices:
    """The licenses and texts of some crates. What is wrong is in `problems`."""

    def __init__(self, crates, known=()):
        self.crates = sorted(crates, key=lambda crate: (crate.name, crate.version))
        self.licenses = {}
        self.texts = []
        self.problems = []
        self.siblings = defaultdict(list)
        for crate in sorted([*self.crates, *known], key=lambda crate: (crate.name, crate.version)):
            if crate.repository and crate.registry:
                self.siblings[crate.repository].append(crate)
        for crate in self.crates:
            try:
                self.add(crate)
            except Problem as error:
                self.problems.append(f"{crate}: {error}")

    def add(self, crate):
        files = []
        for path, is_notice, text in crate.texts():
            if not any(crate.name == name and fnmatch.fnmatchcase(path, pattern) for name, pattern in NOT_USED):
                files.append((path, is_notice, text, recognize(text)))
        there = {name for *_, found in files for name in found}
        if crate.expression:
            choices = parse(crate.expression)
        elif there:
            choices = [sorted(there)]
        else:
            raise Problem("it names no license, and none was recognized in its files")

        def cost(choice):
            bad = sum(not is_allowed(name, crate.name) for name in choice)
            return bad, sum(family(name) not in there for name in choice), sum(map(rank, choice)), choice

        chosen = list(min(choices, key=cost))
        self.licenses[crate] = chosen
        for name in chosen:
            self.judge(crate, name, crate.expression or "in its files")
        families = {family(name): name for name in chosen}
        offered = {family(name) for choice in choices for name in choice}

        for path, is_notice, text, found in files:
            if found and not is_notice and all(name in offered and name not in families for name in found):
                continue  # The license that was not chosen.
            used = [name for name in found if name in families or name not in offered]
            for one in used:
                if one not in families:
                    # A part of the crate has another license.
                    families[one] = next((name for name in (*ALLOWED, *COPYLEFT) if family(name) == one), one)
                    self.judge(crate, families[one], path)
                    chosen.append(families[one])
                self.texts.append(Text(families[one], crate, path, text))
            if not used:
                self.texts.append(Text(None, crate, path, text))
        for tag, path in crate.tagged():
            self.look_at_tag(crate, tag, path)
        for name in chosen:
            has_text = any(text.crate is crate and text.license == name for text in self.texts)
            if not has_text and is_allowed(name, crate.name):
                self.texts.append(self.text_from_elsewhere(crate, name))

    def judge(self, crate, name, where):
        if is_allowed(name, crate.name):
            return
        kind = "is copyleft" if COPYLEFT_NAMES.match(name) else "is not on the list"
        self.problems.append(f"{crate}: {name} ({where}) {kind}; see ALLOWED and COPYLEFT in {Path(__file__).name}")

    def look_at_tag(self, crate, tag, path):
        try:
            choices = parse(tag)
        except Problem:
            return  # Not a license, but a text about the tags.
        for name in min(choices, key=lambda choice: sum(not is_allowed(name, crate.name) for name in choice)):
            # Those in ALLOWED only ask for their notice, which is in the files of the crate, or the crate would
            # break its own license. Any other has to be looked at.
            if name not in ALLOWED and name not in self.licenses[crate]:
                self.judge(crate, name, path)
                self.licenses[crate].append(name)

    def text_from_elsewhere(self, crate, name):
        """For a crate without the text: that of another one from the same place, or the general one."""
        near = self.siblings.get(crate.repository, [])
        for other in sorted(near, key=lambda other: other.name != crate.name):
            if other is crate or COPYLEFT_NAMES.match(name):
                continue
            for path, is_notice, text in other.texts():
                if "/" not in path and not is_notice and family(name) in recognize(text):
                    return Text(name, crate, f"it has no such file; this one is {path} of {other}, from the same place", text)
        general = TEXTS / f"{family(name)}.txt"
        if not general.is_file():
            raise Problem(f"it has no text of {name}, and there is no {general.name} in packaging/licenses/texts")
        text = general.read_text(encoding="utf-8")
        people = ", ".join(re.sub(r"\s*<[^>]*>", "", author) for author in crate.authors)
        text = text.replace("@COPYRIGHT@", f"Copyright (c) {people or f'the authors of {crate.name}'}")
        return Text(name, crate, "it has no such file; this is the general text", text)

    # ------------------------------------------------------------ the file

    def write(self, target, lock):
        """The content of third-party.txt. `lock` is the sum of Cargo.lock."""
        out = []
        line = out.append

        def title(text, bar="="):
            line("")
            line(bar * 78)
            line(text)
            line(bar * 78)
            line("")

        line("Software and data of others in Rizzy Deck")
        line("=========================================")
        line("")
        line(f"Rizzy Deck itself is under the MIT license, in rizzy-deck.txt. This build for {target} also has")
        line(f"parts of the {len(self.crates)} packages below. Their licenses ask for these notices. The other files beside this")
        line(f"one are about Rust's standard library ({RUST}), and about data in the program.")
        line("scripts/make-notices.py made this file; do not change it by hand.")
        # The scripts that make packages look for it, so that no notices of older crates get into one.
        line(f"SHA-256 of its Cargo.lock: {lock}")

        by_license = defaultdict(list)
        for crate in self.crates:
            for name in self.licenses.get(crate, []):
                by_license[name].append(crate)
        names = sorted(by_license, key=lambda name: (name not in COPYLEFT, name))

        strict = [name for name in names if name in COPYLEFT]
        if strict:
            title("Parts whose source you can ask for")
            for name in strict:
                line(f"{name}: {', '.join(map(str, by_license[name]))}")
                line("")
                line(COPYLEFT[name].means)
                line("")
                for crate in by_license[name]:
                    line(f"  {crate.archive}")
                line("")

        if any(crate.name == "freetype-sys" for crate in self.crates):
            line("")
            line("Portions of this software are copyright (c) The FreeType Project (www.freetype.org). All rights reserved.")

        title("Packages by license")
        for name in names:
            line(f"{name}")
            line("")
            for crate in by_license[name]:
                line(f"  {crate}")
                line(f"      {crate.page}")
                if crate.repository:
                    line(f"      {crate.repository}")
            line("")

        same = {}
        for text in self.texts:
            key = (text.license, " ".join(text.text.split()))
            same.setdefault(key, []).append(text)
        for name in [*names, None]:
            groups = [group for (license, _), group in same.items() if license == name]
            if not groups:
                continue
            title(name or "Other notices in the packages")
            for group in groups:
                line("-" * 78)
                for text in group:
                    line(f"{text.crate} ({text.where})")
                line("-" * 78)
                line("")
                out.extend(row.rstrip() for row in group[0].text.strip("\r\n\ufeff").splitlines())
                line("")
        return "\n".join(out) + "\n"


# ---------------------------------------------------------------- cargo


def ask(*command):
    try:
        done = subprocess.run(command, cwd=str(ROOT), stdout=subprocess.PIPE, check=False)
    except OSError as error:
        raise Problem(f"{command[0]} could not be started: {error}") from error
    if done.returncode != 0:
        raise Problem(f"this failed: {' '.join(command)}")
    return done.stdout.decode("utf-8")


def crates_of(metadata, trees):
    """The crates that the trees name, as cargo's metadata has them, and all others that it knows.

    The metadata alone would do for neither: it also has what only tests and unused features need."""
    known = {}
    for package in metadata["packages"]:
        known.setdefault((package["name"], package["version"]), Crate(package))
    used = {}
    for row in "\n".join(trees).splitlines():
        if not row.strip():
            continue
        name, version = row.split()[:2]
        crate = known.get((name, version[1:]))
        if not crate:
            raise Problem(f"cargo's metadata has no {name} {version}")
        # Those without a source are this project's own.
        if crate.registry:
            used[(name, version)] = crate
    return list(used.values()), list(known.values())


def read_cargo(target):
    metadata = ask("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target)
    # What generates code while building is in it, too: a part of what it wrote is in the program.
    options = ("--locked", "--target", target, "--edges", "normal", "--prefix", "none", "--format", "{p}")
    trees = [ask("cargo", "tree", "--package", root, *options) for root in ROOTS]
    return crates_of(json.loads(metadata), trees)


def host():
    found = re.search(r"^host: (\S+)", ask("rustc", "-vV"), re.M)
    if not found:
        raise Problem("rustc does not say what system this is")
    return found.group(1)


def own_files():
    """Those of packaging/licenses/files.txt: name in a package, file."""
    rows = (row.split("#")[0].split() for row in FILES.read_text(encoding="utf-8").splitlines())
    return [(name, ROOT / path) for name, path in filter(None, rows)]


def collect(target):
    notices = Notices(*read_cargo(target))
    if notices.problems:
        raise Problem(f"for {target}:\n  " + "\n  ".join(notices.problems))
    return notices


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--target")
    parser.add_argument("folder", nargs="?", metavar="FOLDER", type=Path)
    options = parser.parse_args(arguments)
    if options.check == bool(options.folder):
        parser.error("give either --check or a folder")
    if options.check:
        failed = []
        for target in [options.target] if options.target else TARGETS:
            try:
                notices = collect(target)
            except Problem as error:
                failed.append(str(error))
                continue
            strict = sorted({f"{crate} ({name})" for crate, names in notices.licenses.items() for name in names if name in COPYLEFT})
            print(f"{target}: {len(notices.crates)} crates. Copyleft, and allowed: {', '.join(strict) or 'none'}")
        if failed:
            raise Problem("\n".join(failed))
        return

    # If this fails, the old ones must not end up in a package.
    if (options.folder / GENERATED).exists():
        (options.folder / GENERATED).unlink()
    target = options.target or host()
    # cargo is asked with --locked, so it does not change the file.
    text = collect(target).write(target, hashlib.sha256(LOCK.read_bytes()).hexdigest())
    rust = Path(ask("rustc", "--print", "sysroot").strip(), "share/doc/rust/COPYRIGHT-library.html")
    if not rust.is_file():
        raise Problem(f"Rust's own notices are missing: {rust}. The Rust of rustup (https://rustup.rs) has them.")
    options.folder.mkdir(parents=True, exist_ok=True)
    for name, path in [*own_files(), (RUST, rust)]:
        (options.folder / name).write_bytes(path.read_bytes())
    (options.folder / GENERATED).write_bytes(text.encode("utf-8"))
    print(f"The notices are in {options.folder}")


if __name__ == "__main__":
    try:
        main()
    except Problem as problem:
        sys.exit(f"error: {problem}")
