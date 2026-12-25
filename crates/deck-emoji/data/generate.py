#!/usr/bin/env python3
"""Writes emoji.txt, symbols.txt and styles.txt from the published data of Unicode and others.

    python3 -I crates/deck-emoji/data/generate.py [CACHE_DIR]

Downloads the pinned versions below into CACHE_DIR (default: a temporary folder), and also writes
tests/data/emoji-test.txt, which the tests compare the result with. Python 3.9 or later, nothing
else. To move to a newer standard, change the versions, run it, and run the tests of the crate.

The formats are described in src/data.rs and src/style.rs, which read them. kaomoji.txt is written
by hand; there is no standard for those.
"""

import html.entities
import io
import json
import re
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path

UNICODE = "18.0.0"
CLDR = "49.1.0"
EMOJIBASE = "18.0.0"
EMOJILIB = "4.0.3"
GEMOJI = "4.1.0"
IAMCAL = "16.0.0"
# Styled text is read on other computers, whose fonts are older than the newest standard.
OLDEST_FONTS = 16.0

UCD = f"https://www.unicode.org/Public/{UNICODE}/ucd"
NPM = "https://registry.npmjs.org"
FILES = {
    "emoji-test.txt": f"https://www.unicode.org/Public/{UNICODE}/emoji/emoji-test.txt",
    "emoji-data.txt": f"{UCD}/emoji/emoji-data.txt",
    "UnicodeData.txt": f"{UCD}/UnicodeData.txt",
    "NamesList.txt": f"{UCD}/NamesList.txt",
    "NameAliases.txt": f"{UCD}/NameAliases.txt",
    "DerivedAge.txt": f"{UCD}/DerivedAge.txt",
    "annotations.tgz": f"{NPM}/cldr-annotations-full/-/cldr-annotations-full-{CLDR}.tgz",
    "derived.tgz": f"{NPM}/cldr-annotations-derived-full/-/cldr-annotations-derived-full-{CLDR}.tgz",
    "emojibase.tgz": f"{NPM}/emojibase-data/-/emojibase-data-{EMOJIBASE}.tgz",
    "emojilib.tgz": f"{NPM}/emojilib/-/emojilib-{EMOJILIB}.tgz",
    "gemoji.json": f"https://raw.githubusercontent.com/github/gemoji/v{GEMOJI}/db/emoji.json",
    "iamcal.json": f"https://raw.githubusercontent.com/iamcal/emoji-data/v{IAMCAL}/emoji.json",
}
HERE = Path(__file__).resolve().parent
VS16, ZWJ = "\ufe0f", "\u200d"
TONES = {chr(0x1F3FB + i): str(i + 1) for i in range(5)}


def fetch(cache):
    cache.mkdir(parents=True, exist_ok=True)
    for name, url in FILES.items():
        path = cache / name
        if not path.exists():
            print("fetching", url)
            with urllib.request.urlopen(url, timeout=300) as answer:
                path.write_bytes(answer.read())


class Sources:
    def __init__(self, cache):
        self.cache = cache
        self.archives = {}

    def text(self, name):
        return (self.cache / name).read_text("utf-8")

    def json(self, name):
        return json.loads(self.text(name))

    def member(self, archive, name):
        if archive not in self.archives:
            data = (self.cache / archive).read_bytes()
            self.archives[archive] = tarfile.open(fileobj=io.BytesIO(data))
        return json.load(self.archives[archive].extractfile("package/" + name))


def bare(text):
    """The key under which the sources are joined: they disagree about variation selectors."""
    return text.replace(VS16, "")


def from_hex(code):
    return "".join(chr(int(part, 16)) for part in re.split("[- ]", code))


def as_list(value):
    return value if isinstance(value, list) else [value] if value else []


class Words:
    """What each character sequence is called, from every source."""

    def __init__(self, src):
        self.codes, self.keywords, self.emoticons, self.names = {}, {}, {}, {}
        # Shortcodes: the first is the one shown. GitHub, then Slack, then Discord and others.
        for entry in src.json("gemoji.json"):
            self.code(entry["emoji"], entry["aliases"])
            self.keyword(entry["emoji"], entry["tags"] + [entry["description"]])
        base = "en/shortcodes/"
        self.shortcodes(src.member("emojibase.tgz", base + "github.json"))
        for entry in src.json("iamcal.json"):
            text = from_hex(entry["unified"])
            self.code(text, entry["short_names"])
            self.emoticon(text, entry["texts"] or [])
        self.shortcodes(src.member("emojibase.tgz", base + "iamcal.json"))
        # Discord took its names from JoyPixels, then called EmojiOne.
        self.shortcodes(src.member("emojibase.tgz", base + "joypixels.json"))
        self.shortcodes(src.member("emojibase.tgz", base + "emojibase.json"))
        self.shortcodes(src.member("emojibase.tgz", base + "emojibase-legacy.json"))
        for entry in src.member("emojibase.tgz", "en/data.json"):
            for item in [entry] + entry.get("skins", []):
                text = from_hex(item["hexcode"])
                self.keyword(text, item.get("tags", []))
                self.emoticon(text, as_list(item.get("emoticon")))
        # Above is what Slack turns into the emoji, and this only what it shows in place of it.
        for entry in src.json("iamcal.json"):
            self.emoticon(from_hex(entry["unified"]), as_list(entry["text"]))
        for text, (code, *words) in src.member("emojilib.tgz", "dist/emoji-en-US.json").items():
            self.code(text, [code])
            self.keyword(text, words)
        # American English first, since its names are the ones shown.
        for region in ["en", "en-001", "en-GB", "en-AU", "en-CA", "en-IN"]:
            parts = [("annotations.tgz", "annotations"), ("derived.tgz", "annotationsDerived")]
            for archive, kind in parts:
                try:
                    found = src.member(archive, f"{kind}/{region}/annotations.json")
                except KeyError:
                    continue
                for text, words in found[kind]["annotations"].items():
                    for name in words.get("tts", []):
                        known = self.names.setdefault(bare(text), name)
                        if known != name:
                            self.keyword(text, [name])
                    self.keyword(text, words.get("default", []))

    def add(self, table, text, words):
        table.setdefault(bare(text), {}).update(dict.fromkeys(words))

    def code(self, text, codes):
        self.add(self.codes, text, (c.strip(":").lower() for c in codes))

    def shortcodes(self, table):
        for code, names in table.items():
            self.code(from_hex(code), as_list(names))

    def keyword(self, text, words):
        clean = (re.sub(r"[_\s]+", " ", str(w)).strip().lower() for w in words)
        self.add(self.keywords, text, (w for w in clean if w))

    def emoticon(self, text, emoticons):
        self.add(self.emoticons, text, emoticons)

    def of(self, text, name):
        """The shortcodes and the keywords that say more than the name does."""
        codes = [c for c in self.codes.get(bare(text), {}) if c and " " not in c]
        known = set(re.findall(r"[\w+-]+", name.lower())) | {name.lower(), "sign", "of", "with"}
        known |= {c.replace("_", " ") for c in codes}
        words = [
            w.replace(";", "")
            for w in self.keywords.get(bare(text), {})
            if w not in known and "skin tone" not in w and "undefined" not in w and w != text
        ]
        return codes, words


def read_emoji_test(text):
    """(text, version, name, group, subgroup) of every fully-qualified emoji."""
    group = subgroup = None
    for line in text.splitlines():
        if line.startswith("# group: "):
            group = line[9:]
        elif line.startswith("# subgroup: "):
            subgroup = line[12:]
        elif "; fully-qualified" in line:
            codes, rest = line.split(";", 1)
            _, version, name = rest.split("#", 1)[1].strip().split(" ", 2)
            yield from_hex(codes.strip()), version[1:], name, group, subgroup


def without_tones(text):
    return "".join(c for c in text if c not in TONES)


def base_of(text, name, by_key, by_name):
    """The emoji under which a variant without a skin tone is listed, or None."""
    key = bare(text)
    candidates = []
    for sign in "\u2642\u2640":
        candidates.append(key.replace(ZWJ + sign, ""))
    # The variants that face right.
    candidates.append(key.replace(ZWJ + "\u27a1", ""))
    candidates.append(re.sub(ZWJ + "[\u2640\u2642]", "", key.replace(ZWJ + "\u27a1", "")))
    if ZWJ in key and key[0] in "\U0001f468\U0001f469":
        candidates.append("\U0001f9d1" + key[1:])
    for candidate in candidates:
        if candidate != key and candidate in by_key:
            return by_key[candidate]
    prefix = name.split(":")[0]
    if prefix in ("family", "kiss", "couple with heart") and name != prefix:
        return by_name[prefix]
    if name in ("woman and man holding hands", "women holding hands", "men holding hands"):
        return by_name["people holding hands"]
    if name in ("men with bunny ears", "women with bunny ears", "men wrestling", "women wrestling"):
        return by_name["people " + name.split(" ", 1)[1]]
    return None


def write_emojis(src, words):
    rows = list(read_emoji_test(src.text("emoji-test.txt")))
    plain = [r for r in rows if without_tones(r[0]) == r[0]]
    by_key = {bare(r[0]): r[0] for r in plain}
    by_name = {r[2]: r[0] for r in plain}
    tones = {}
    for text, _, name, *_ in rows:
        if without_tones(text) == text:
            continue
        code = "".join(TONES[c] for c in text if c in TONES)
        owner = by_key.get(bare(without_tones(text))) or by_name.get(name.split(":")[0])
        assert owner, f"no base for {name}"
        tones.setdefault(owner, []).append((code, text))
    children, bases = {}, []
    for row in plain:
        base = base_of(row[0], row[2], by_key, by_name)
        # A variant of a variant is listed under the first.
        while base and (up := base_of(base, words.names.get(bare(base), ""), by_key, by_name)):
            base = up
        if base:
            children.setdefault(base, []).append(row)
        else:
            bases.append(row)

    out = [f"! Unicode {UNICODE}, CLDR {CLDR}. Written by generate.py; do not edit."]

    def line(row, mark):
        text, version, name, *_ = row
        name = words.names.get(bare(text), name)
        codes, keywords = words.of(text, name)
        emoticons = words.emoticons.get(bare(text), {})
        variants = " ".join(f"{code}{seq}" for code, seq in tones.pop(text, []))
        fields = [mark + text, version, name, " ".join(codes), ";".join(keywords)]
        out.append("\t".join(fields + [" ".join(emoticons), variants]).rstrip("\t"))

    group = subgroup = None
    for row in bases:
        if row[3] != group:
            group = row[3]
            out.append("# " + group)
        if row[4] != subgroup:
            subgroup = row[4]
            out.append("## " + subgroup)
        line(row, "")
        for child in children.pop(row[0], []):
            line(child, "+")
    assert not children and not tones, (children, tones)
    (HERE / "emoji.txt").write_text("\n".join(out) + "\n", "utf-8")
    print(len(rows), "emojis,", len(bases), "of them in the grid")


def ranges(*spans):
    return {c for start, end in spans for c in range(start, end + 1)}


def categories(chars):
    """The symbols of each category. A character belongs to the first that wants it, in the order
    of `claims`; the file has them in the order of `shown`."""
    named = lambda word: {c for c, d in chars.items() if word in d[0].split()}
    script = lambda tag: {
        c for c, d in chars.items() if d[4].startswith(tag) and len(d[4].split()) == 2 and d[1][0] in "LNS"
    }
    letters = {c for c, d in chars.items() if d[1][0] == "L"}
    small = ranges((0x2B0, 0x2B8), (0x2E0, 0x2E4), (0x1D2C, 0x1D6A), (0x1D78, 0x1D78),
                   (0x1D9B, 0x1DBF), (0x2070, 0x209F), (0x2C7C, 0x2C7D), (0xA7F1, 0xA7F4),
                   (0x107A5, 0x107A5)) | {0xAA, 0xB2, 0xB3, 0xB9, 0xBA}
    arrows = ranges((0x2190, 0x21FF), (0x27F0, 0x27FF), (0x2900, 0x297F), (0x1F800, 0x1F8FF))
    claims = {
        "music": ranges((0x2669, 0x266F), (0x1D100, 0x1D172), (0x1D17B, 0x1D1FF)),
        "games": ranges((0x2654, 0x2667), (0x2680, 0x2685), (0x1F000, 0x1F0FF), (0x1FA00, 0x1FA6F)),
        "currency": {c for c, d in chars.items() if d[1] == "Sc"},
        "small": small & (script("<super>") | script("<sub>") | set(range(0x2070, 0x20A0))),
        "enclosed": ranges((0x2460, 0x24FF), (0x2776, 0x2793), (0x3248, 0x325F), (0x32B1, 0x32BF),
                           (0x1F100, 0x1F1FF)),
        "arrows": arrows | (named("ARROW") | named("ARROWHEAD")) & ranges((0x2300, 0x27BF), (0x2B00, 0x2BFF)),
        "math": ranges((0x2200, 0x22FF), (0x27C0, 0x27EF), (0x2980, 0x2AFF))
        | {0x2B, 0x3C, 0x3D, 0x3E, 0x7C, 0x7E, 0xAC, 0xB1, 0xD7, 0xF7, 0x3F6, 0x2044, 0x2052},
        "box": ranges((0x2500, 0x259F), (0x1FB00, 0x1FBEF)),
        "geometric": ranges((0x25A0, 0x25FF), (0x1F780, 0x1F7FF), (0x2B12, 0x2B2F), (0x2B53, 0x2B54)),
        "dingbats": ranges((0x2700, 0x27BF), (0x1F650, 0x1F67F)),
        "symbols": ranges((0x2300, 0x243F), (0x2440, 0x245F), (0x2600, 0x26FF), (0x2B00, 0x2BFF),
                          (0x4DC0, 0x4DFF), (0x1F300, 0x1F64F), (0x1F680, 0x1F77F), (0x1F900, 0x1FAFF)),
        "letterlike": ranges((0x2100, 0x218F)) | {0xBC, 0xBD, 0xBE, 0xB5},
        "punctuation": ranges((0x21, 0x2F), (0x3A, 0x40), (0x5B, 0x60), (0x7B, 0x7E), (0xA0, 0xBF),
                              (0x2000, 0x2027), (0x202A, 0x2064), (0x2066, 0x2069), (0x2E00, 0x2E5D), (0x3000, 0x3003),
                              (0x3008, 0x3020), (0x2C2, 0x2DF)),
        "greek": letters & ranges((0x370, 0x3FF)),
        "latin": letters & (ranges((0xC0, 0x17F), (0x18F, 0x18F), (0x1A0, 0x1A1), (0x1AF, 0x1B0),
                            (0x1CD, 0x1DC), (0x1E6, 0x1ED), (0x1FA, 0x21B), (0x259, 0x259),
                            (0x1E00, 0x1EFF))),
        "braille": ranges((0x2800, 0x28FF)),
    }
    shown = ["arrows", "math", "box", "geometric", "symbols", "dingbats", "currency", "punctuation",
             "letterlike", "small", "greek", "latin", "music", "games", "braille", "enclosed"]
    seen, found = set(), {}
    for name, wanted in claims.items():
        found[name] = sorted(c for c in wanted & chars.keys() if c not in seen)
        seen.update(found[name])
    return [(name, found[name]) for name in shown]


# What stands for a character that cannot be seen. The others have an abbreviation in the standard.
LABELS = {
    0x20: "SP", 0x2000: "EN QD", 0x2001: "EM QD", 0x2002: "EN", 0x2003: "EM", 0x2004: "1/3 EM",
    0x2005: "1/4 EM", 0x2006: "1/6 EM", 0x2007: "FIG", 0x2008: "PUNC", 0x2009: "THIN", 0x200A: "HAIR",
    0x3000: "IDEO", 0x2061: "F()", 0x2062: "INV \u00d7", 0x2063: "INV ,", 0x2064: "INV +",
    0x2800: "BLANK",
}


def write_symbols(src, words):
    # Colored in every font, so they are emojis and nothing else.
    colored = set()
    for line in src.text("emoji-data.txt").splitlines():
        if match := re.match(r"([0-9A-F]+)(?:\.\.([0-9A-F]+))?\s*; Emoji_Presentation", line):
            start = int(match[1], 16)
            colored |= set(range(start, int(match[2] or match[1], 16) + 1))
    colored -= ranges((0x1F1E6, 0x1F1FF))
    chars = {}
    for line in src.text("UnicodeData.txt").splitlines():
        fields = line.split(";")
        # Marks need a letter to sit on; controls and lone halves are not text.
        if fields[2][0] == "M" or fields[2] in ("Cc", "Cs", "Co", "Zl", "Zp"):
            continue
        code = int(fields[0], 16)
        if code not in colored and not fields[1].startswith("<"):
            chars[code] = fields[1:]
    aliases, labels, code = {}, dict(LABELS), None
    for line in src.text("NamesList.txt").splitlines():
        if match := re.match(r"([0-9A-F]{4,6})\t", line):
            code = int(match[1], 16)
        elif line.startswith("\t= ") and code:
            aliases.setdefault(code, []).extend(re.split(r", |; ", line[3:]))
    for line in src.text("NameAliases.txt").splitlines():
        if line and line[0] != "#":
            number, name, kind = line.split(";")
            aliases.setdefault(int(number, 16), []).append(name)
            if kind == "abbreviation":
                labels.setdefault(int(number, 16), name)
    entities = {}
    for name, text in html.entities.html5.items():
        if len(text) == 1 and name.endswith(";"):
            entities.setdefault(ord(text), {})[name[:-1]] = None

    out = [f"! Unicode {UNICODE}, CLDR {CLDR}. Written by generate.py; do not edit."]
    total = 0
    for category, codes in categories(chars):
        out.append("# " + category)
        total += len(codes)
        for code in codes:
            text, name = chr(code), chars[code][0].lower()
            _, keywords = words.of(text, name)
            more = [words.names.get(text, "")] + [a.lower() for a in aliases.get(code, [])] + keywords
            known = set(re.findall(r"[\w-]+", name)) | {name, "", "sign"}
            more = [w for w in dict.fromkeys(m.replace(";", ",").strip() for m in more) if w not in known]
            invisible = chars[code][1] in ("Zs", "Cf") or code in LABELS
            label = labels.get(code, "") if invisible else ""
            assert label or not invisible, hex(code)
            # "rarr" before "RightArrow".
            html_names = " ".join(sorted(entities.get(code, {}), key=len))
            fields = [f"{code:X}", name, html_names, ";".join(more), label]
            out.append("\t".join(fields).rstrip("\t"))
    (HERE / "symbols.txt").write_text("\n".join(out) + "\n", "utf-8")
    print(total, "symbols")


def write_styles(src):
    """The letters and digits of each style that Unicode has characters for."""
    too_new = set()
    for line in src.text("DerivedAge.txt").splitlines():
        if match := re.match(r"([0-9A-F]+)(?:\.\.([0-9A-F]+))?\s*; ([0-9.]+)", line):
            if float(match[3]) > OLDEST_FONTS:
                too_new |= ranges((int(match[1], 16), int(match[2] or match[1], 16)))
    names, compat = {}, {}
    for line in src.text("UnicodeData.txt").splitlines():
        code, name, _, _, _, decomposition, *_ = line.split(";")
        if int(code, 16) in too_new:
            continue
        names[name] = int(code, 16)
        if match := re.fullmatch(r"<(\w+)> ([0-9A-F ]+)", decomposition):
            compat[int(code, 16)] = (match[1], from_hex(match[2]))
    by_code = {code: name for name, code in names.items()}
    plain = [chr(c) for c in range(0x21, 0x7F)] + [chr(c) for c in range(0x391, 0x3CA)]
    digits = "ZERO ONE TWO THREE FOUR FIVE SIX SEVEN EIGHT NINE".split()
    styles = {}

    # The names of the block are regular; the letters it leaves out have others in Letterlike
    # Symbols, and there the decomposition says which letter they are.
    math = {
        "bold": "BOLD", "italic": "ITALIC", "bold-italic": "BOLD ITALIC", "script": "SCRIPT",
        "bold-script": "BOLD SCRIPT", "fraktur": "FRAKTUR", "bold-fraktur": "BOLD FRAKTUR",
        "double-struck": "DOUBLE-STRUCK", "sans": "SANS-SERIF", "sans-bold": "SANS-SERIF BOLD",
        "sans-italic": "SANS-SERIF ITALIC", "sans-bold-italic": "SANS-SERIF BOLD ITALIC",
        "monospace": "MONOSPACE",
    }
    letterlike = {
        "script": r"SCRIPT (SMALL|CAPITAL) [A-Z]", "fraktur": r"BLACK-LETTER CAPITAL [A-Z]",
        "double-struck": r"DOUBLE-STRUCK CAPITAL [A-Z]", "italic": r"PLANCK CONSTANT",
    }
    for style, words in math.items():
        table = styles[style] = {}
        kind = re.compile(rf"MATHEMATICAL {words} (SMALL|CAPITAL|DIGIT) [A-Z]+( SYMBOL)?")
        exception = re.compile(letterlike.get(style, "(?!)"))
        for code, (tag, text) in sorted(compat.items()):
            name = by_code[code]
            if tag == "font" and text in plain and (kind.fullmatch(name) or exception.fullmatch(name)):
                table.setdefault(text, chr(code))

    def tagged(tag, accept=lambda name: True, strip=""):
        table = {}
        for code, (found, text) in sorted(compat.items()):
            if found == tag and accept(by_code[code]):
                text = text.strip(strip) if strip else text
                if text in plain:
                    table.setdefault(text, chr(code))
        return table

    styles["circled"] = tagged("circle", lambda name: name.startswith("CIRCLED"))
    styles["parenthesized"] = tagged("compat", lambda name: name.startswith("PARENTHESIZED"), "()")
    styles["fullwidth"] = tagged("wide")
    modifier = lambda name: "ORDINAL" not in name
    styles["superscript"] = tagged("super", modifier)
    styles["subscript"] = tagged("sub")
    styles["squared"] = tagged("square", lambda name: name.startswith("SQUARED LATIN"))

    def called(pattern, letters, first=None):
        found = {}
        for letter in letters:
            name = pattern.format(letter)
            if name in names:
                found[letter] = chr(names[name])
        return {**(first or {}), **found}

    capitals = [chr(c) for c in range(0x41, 0x5B)]
    styles["negative-circled"] = called("NEGATIVE CIRCLED LATIN CAPITAL LETTER {}", capitals)
    styles["negative-circled"]["0"] = chr(names["NEGATIVE CIRCLED DIGIT ZERO"])
    for value, word in enumerate(digits[1:], 1):
        styles["negative-circled"][str(value)] = chr(names[f"DINGBAT NEGATIVE CIRCLED DIGIT {word}"])
    styles["negative-squared"] = called("NEGATIVE SQUARED LATIN CAPITAL LETTER {}", capitals)
    styles["regional"] = called("REGIONAL INDICATOR SYMBOL LETTER {}", capitals)
    small = called("LATIN LETTER SMALL CAPITAL {}", capitals)
    styles["small-capitals"] = {letter.lower(): text for letter, text in small.items()}

    out = [f"! Unicode {UNICODE}. Written by generate.py; do not edit."]
    for style, table in styles.items():
        pairs = sorted(table.items())
        out.append("\t".join([style, "".join(p[0] for p in pairs), "".join(p[1] for p in pairs)]))
    (HERE / "styles.txt").write_text("\n".join(out) + "\n", "utf-8")
    print(len(styles), "styles")


def main():
    if len(sys.argv) > 1:
        cache = Path(sys.argv[1])
    else:
        cache = Path(tempfile.mkdtemp(prefix="deck-emoji-"))
    fetch(cache)
    src = Sources(cache)
    words = Words(src)
    write_emojis(src, words)
    write_symbols(src, words)
    write_styles(src)
    test = HERE.parent / "tests" / "data" / "emoji-test.txt"
    test.parent.mkdir(parents=True, exist_ok=True)
    test.write_text(src.text("emoji-test.txt"), "utf-8")


if __name__ == "__main__":
    main()
