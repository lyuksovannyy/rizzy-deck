#!/usr/bin/env python3
"""Writes {code}.txt, held-out/{code}.txt and xkb.txt from Tatoeba and xkeyboard-config.

    python3 -I crates/deck-layout/data/generate.py [CACHE_DIR]

Downloads the files below into CACHE_DIR (default: a temporary folder) and checks them. Python 3.9
or later, nothing else.

Tatoeba keeps only the newest export, of last Saturday, so a file that is downloaded later differs
from the one these tables were counted from, and the script stops. To count from the newer one, add
--new-export: the script then prints the checksums to write below, with the date of the export.

The formats are described in src/data.rs, which reads them.
"""

import bz2
import hashlib
import io
import math
import re
import sys
import tarfile
import tempfile
import urllib.request
import xml.etree.ElementTree as ElementTree
from collections import Counter, defaultdict
from pathlib import Path

EXPORT = "2026-12-26"
TATOEBA = "https://downloads.tatoeba.org/exports/per_language/{0}/{0}_sentences_detailed.tsv.bz2"
CYRILLIC = "абвгдежзийклмнопрстуфхцчшщьюя"
LATIN = "abcdefghijklmnopqrstuvwxyz"
# Code, code at Tatoeba, checksum of its sentences, and the letters that its words may have.
LANGUAGES = [
    (
        "de",
        "deu",
        "57e5e7353e4844aaf79472662fa58ac6854fa14a1d7d9f274ae54b7ecb4f5d1b",
        LATIN + "äöüßéèàâêçôñ",
    ),
    (
        "en",
        "eng",
        "5f86db739866d0b2950a3fe91bf8d1070843f5c1f9eaf8378eeb84c8877782f4",
        LATIN + "éèêçñöï",
    ),
    (
        "nl",
        "nld",
        "0bffcda9d33f857fd5443595489af372faed87da9a1951d4f8bcfeb7ea484856",
        LATIN + "áàäâéèëêíìïîóòöôúùüûçñ",
    ),
    (
        "ru",
        "rus",
        "cfdecc586e863919f49cbcb641e7a34a8b7943fe5403767130be37a58464deca",
        CYRILLIC + "ёъыэ",
    ),
    (
        "uk",
        "ukr",
        "3a1c3e24072ae5dca064c4ea04a7405cbc63a77a9e2d95ca8a3ae2ce9745b037",
        CYRILLIC + "ґєії",
    ),
]
XKB = "xkeyboard-config-2.48"
XKB_URL = f"https://www.x.org/releases/individual/data/xkeyboard-config/{XKB}.tar.xz"
XKB_SHA256 = "b77041324f0109f77161ee43743fe04baa485866af8460d31e476ad3f7648fd5"

WORDS = 10_000
# So many of the most frequent words are counted for the trigrams. Each counts with the square root of
# its frequency, or a few very frequent words would decide what a word looks like.
TRIGRAM_WORDS = 20_000
HELD_OUT = 500

HERE = Path(__file__).resolve().parent
WORD = re.compile(r"[^\W\d_]+(?:['-][^\W\d_]+)*")
# What people type on a keyboard; the sentences also have typographic quotes and dashes.
PLAIN = str.maketrans({"’": "'", "ʼ": "'", "‘": "'", "`": "'"})
TYPEABLE = re.compile(r"""[^\W_]([^\W_]|[ .,!?;:"()'-])*""")


def fetch(cache, name, url, sha256, new_export):
    path = cache / name
    if not path.exists():
        print("fetching", url)
        with urllib.request.urlopen(url, timeout=300) as answer:
            path.write_bytes(answer.read())
    data = path.read_bytes()
    found = hashlib.sha256(data).hexdigest()
    if found != sha256:
        print(f"{name}: sha256 {found}")
        if not new_export:
            sys.exit(f"{name} is not the export of {EXPORT}; see the start of this file")
    return data


def sentences(data):
    """The id, the author and the text of each one, without repeated texts."""
    seen = set()
    for line in bz2.decompress(data).decode("utf-8").splitlines():
        number, _, text, author = line.split("\t")[:4]
        text = " ".join(text.translate(PLAIN).split())
        if text not in seen:
            seen.add(text)
            yield int(number), author, text


def held_out(found, letters):
    """The same sentences every time, but none in particular: those with the smallest hash. The
    licence asks for the name of the author, so sentences without one are left out."""

    def fits(author, text):
        low = {c for c in text.lower() if c.isalpha()}
        return author not in ("", "\\N") and 3 <= len(text.split()) <= 8 and TYPEABLE.fullmatch(text) and low <= letters

    fitting = [it for it in found if fits(it[1], it[2])]
    fitting.sort(key=lambda it: hashlib.sha256(str(it[0]).encode()).digest())
    return fitting[:HELD_OUT]


def language(code, data, letters):
    letters = set(letters)
    found = list(sentences(data))
    kept = held_out(found, letters)
    skip = {number for number, *_ in kept}
    counts = Counter()
    for number, _, text in found:
        if number in skip:
            continue
        for word in WORD.findall(text.lower()):
            if set(word) - {"'", "-"} <= letters:
                counts[word] += 1
    # Both are correct, and hardly anybody types the dots, but the sentences here often have them.
    for word in [word for word in counts if code == "ru" and "ё" in word]:
        counts[word.replace("ё", "е")] += counts[word]

    ranked = sorted(counts.items(), key=lambda it: (-it[1], it[0]))
    total = sum(counts.values())
    levels = defaultdict(list)
    for word, count in ranked[:WORDS]:
        levels[round(-10 * math.log(count / total))].append(word)
    trigrams = defaultdict(Counter)
    for word, count in ranked[:TRIGRAM_WORDS]:
        padded = f"^^{word}$"
        for i in range(2, len(padded)):
            trigrams[padded[i - 2 : i]][padded[i]] += math.sqrt(count)

    source = f"# {len(found)} sentences of Tatoeba, {EXPORT}, CC BY 2.0 FR, see LICENSE-TATOEBA.txt"
    lines = ["# Written by generate.py", source, "words"]
    for level in sorted(levels):
        lines.append(" ".join([str(level), *levels[level]]))
    lines.append("trigrams")
    for start in sorted(trigrams):
        following = sorted(trigrams[start].items(), key=lambda it: (-it[1], it[0]))
        counted = [f"{c}{round(count)}" for c, count in following if round(count) > 0]
        if counted:
            lines.append(" ".join([start, *counted]))
    write(f"{code}.txt", lines)
    about = "# Written by generate.py: not counted in the table, for the tests. Id, author and text."
    lines = [about, source, *("\t".join(map(str, it)) for it in sorted(kept))]
    write(f"held-out/{code}.txt", lines)


def layouts(archive):
    """A line for each layout and each variant that the settings of a desktop offer."""

    def entry(item):
        languages = [it.text for it in item.findall("languageList/iso639Id")]
        return item.findtext("name"), item.findtext("description"), languages

    lines = [f"# Written by generate.py from {XKB}, see LICENSE-XKB.txt"]
    seen = set()
    for rules in ["base.xml", "base.extras.xml"]:
        root = ElementTree.parse(archive.extractfile(f"{XKB}/rules/{rules}"))
        for layout in root.findall("layoutList/layout"):
            code, name, languages = entry(layout.find("configItem"))
            found = [("", name, languages)]
            for variant in layout.findall("variantList/variant/configItem"):
                variant, name, own = entry(variant)
                found.append((variant, name, own or languages))
            for variant, name, of_it in found:
                # The extra rules repeat the layouts that they add variants to.
                if (code, variant) not in seen:
                    seen.add((code, variant))
                    lines.append("\t".join([code, variant, name, " ".join(of_it)]))
    write("xkb.txt", lines)


def write(name, lines):
    path = HERE / name
    path.parent.mkdir(exist_ok=True)
    path.write_text("\n".join(lines) + "\n", "utf-8")
    print(f"{name}: {len(lines)} lines, {path.stat().st_size // 1024} KB")


def main():
    arguments = sys.argv[1:]
    new_export = "--new-export" in arguments
    folders = [it for it in arguments if it != "--new-export"]
    with tempfile.TemporaryDirectory() as temporary:
        cache = Path(folders[0] if folders else temporary)
        cache.mkdir(parents=True, exist_ok=True)
        for code, name, sha256, letters in LANGUAGES:
            file = f"{name}_sentences_detailed.tsv.bz2"
            data = fetch(cache, file, TATOEBA.format(name), sha256, new_export)
            language(code, data, letters)
        data = fetch(cache, f"{XKB}.tar.xz", XKB_URL, XKB_SHA256, False)
        with tarfile.open(fileobj=io.BytesIO(data)) as archive:
            layouts(archive)
            licence = archive.extractfile(f"{XKB}/COPYING").read().decode("utf-8")
            write("LICENSE-XKB.txt", licence.splitlines())


if __name__ == "__main__":
    main()
