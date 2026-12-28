#!/usr/bin/env python3
"""Tests scripts/make-notices.py with made-up crates. Asks neither the real cargo nor the network.

    scripts/test-notices.py
"""

import hashlib
import importlib.util
import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts/make-notices.py"
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("make_notices", SCRIPT)
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
MIT = (ROOT / "packaging/licenses/texts/MIT.txt").read_text(encoding="utf-8")
APACHE = (ROOT / "packaging/licenses/texts/Apache-2.0.txt").read_text(encoding="utf-8")
LGPL = (ROOT / "packaging/licenses/texts/LGPL-2.1.txt").read_text(encoding="utf-8")
MPL = "Mozilla Public License Version 2.0\n==================================\n\n1. Definitions\n"
GPL = "GNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991\n"
OFL = "SIL OPEN FONT LICENSE Version 1.1 - 26 February 2007\n"


def mit(owner):
    return MIT.replace("@COPYRIGHT@", f"Copyright (c) {owner}")


class Made(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.packages = []

    def crate(self, name, license, files=None, version="1.0.0", source=CRATES_IO, **more):
        place = self.folder / f"{name}-{version}"
        for path, text in {"Cargo.toml": "", **(files or {})}.items():
            (place / path).parent.mkdir(parents=True, exist_ok=True)
            (place / path).write_bytes(text if isinstance(text, bytes) else text.encode())
        self.packages.append(
            {"name": name, "version": version, "license": license, "source": source,
             "manifest_path": str(place / "Cargo.toml"), "authors": [], **more}
        )

    def collect(self, *used):
        rows = [f"{name} v1.0.0" for name in used or [package["name"] for package in self.packages]]
        return notices.Notices(*notices.crates_of({"packages": self.packages}, ["\n".join(rows)]))

    def licenses(self, made, name):
        return next(found for crate, found in made.licenses.items() if crate.name == name)


class Expressions(unittest.TestCase):
    def test_choices(self):
        for text, choices in {
            "MIT": [["MIT"]],
            "MIT/Apache-2.0": [["MIT"], ["Apache-2.0"]],
            "MIT OR Apache-2.0 AND ISC": [["MIT"], ["Apache-2.0", "ISC"]],
            "(MIT OR Apache-2.0) AND Unicode-3.0": [["MIT", "Unicode-3.0"], ["Apache-2.0", "Unicode-3.0"]],
            "Apache-2.0 WITH LLVM-exception OR MIT": [["Apache-2.0 WITH LLVM-exception"], ["MIT"]],
        }.items():
            self.assertEqual(notices.parse(text), choices, text)

    def test_what_is_no_expression(self):
        for text in ("", "MIT OR", "(MIT", "MIT Apache-2.0", "AND MIT", "MIT)"):
            with self.assertRaises(notices.Problem, msg=text):
                notices.parse(text)


class Recognized(unittest.TestCase):
    def test_texts(self):
        for text, found in ((mit("A"), "MIT"), (APACHE, "Apache-2.0"), (LGPL, "LGPL-2.1"), (MPL, "MPL-2.0"),
                            (GPL, "GPL-2.0"), (OFL, "OFL-1.1")):
            self.assertEqual(notices.recognize(text), [found])

    def test_a_file_with_two(self):
        self.assertEqual(notices.recognize(APACHE + "\n---\n" + mit("A")), ["Apache-2.0", "MIT"])

    def test_a_license_that_is_only_named(self):
        self.assertEqual(notices.recognize("Under the MIT license or the Apache License, Version 2.0."), [])


class Crates(Made):
    def test_only_what_the_program_uses(self):
        self.crate("used", "MIT", {"LICENSE": mit("Used")})
        self.crate("for-tests", "GPL-3.0-only")
        self.crate("ours", "MIT", source=None)
        made = self.collect("used", "ours")
        self.assertEqual(made.problems, [])
        self.assertEqual([crate.name for crate in made.crates], ["used"])

    def test_a_crate_that_the_metadata_lacks(self):
        with self.assertRaisesRegex(notices.Problem, "no gone v1.0.0"):
            self.collect("gone")

    def test_marks_of_cargo_tree(self):
        self.crate("macros", "MIT", {"LICENSE": mit("M")})
        metadata = {"packages": self.packages}
        used, _ = notices.crates_of(metadata, ["macros v1.0.0 (proc-macro)\n\n", "macros v1.0.0 (*)\n"])
        self.assertEqual(len(used), 1)

    def test_the_first_choice_with_a_text_is_taken_and_the_other_left_out(self):
        self.crate("both", "Apache-2.0 OR MIT", {"LICENSE-APACHE": APACHE, "LICENSE-MIT": mit("Both")})
        self.crate("one", "MIT OR Apache-2.0", {"LICENSE": APACHE})
        self.crate("escape", "GPL-2.0-only OR Apache-2.0", {"LICENSE-GPL": GPL, "LICENSE-APACHE": APACHE})
        made = self.collect()
        self.assertEqual(made.problems, [])
        self.assertEqual(self.licenses(made, "both"), ["MIT"])
        self.assertEqual(self.licenses(made, "one"), ["Apache-2.0"])
        self.assertEqual(self.licenses(made, "escape"), ["Apache-2.0"])
        self.assertEqual({text.where for text in made.texts}, {"LICENSE-MIT", "LICENSE", "LICENSE-APACHE"})

    def test_notices_are_always_kept(self):
        self.crate("noted", "MIT OR Apache-2.0", {"LICENSE": mit("N"), "NOTICE": "Made by N.", "COPYRIGHT": APACHE})
        self.assertEqual({text.where for text in self.collect().texts}, {"LICENSE", "NOTICE", "COPYRIGHT"})
        self.assertIn("Made by N.", self.collect().write("a-system", "a-sum"))

    def test_a_license_that_is_not_on_the_list(self):
        for license in ("GPL-3.0-or-later", "AGPL-3.0-only", "LGPL-2.1-only", "MPL-2.0", "SSPL-1.0", "Made-up-1.0"):
            self.packages = []
            self.crate("strict", license, {"LICENSE": "x"})
            problems = " ".join(self.collect().problems)
            self.assertIn(f"strict 1.0.0: {license}", problems)
        self.packages = []
        self.crate("both", "MIT AND GPL-3.0-only", {"LICENSE": mit("B")})
        self.assertIn("copyleft", " ".join(self.collect().problems))

    def test_copyleft_is_allowed_for_named_crates_and_shown(self):
        self.crate("symphonia-opus", "MPL-2.0", {"LICENSE": MPL})
        made = self.collect()
        self.assertEqual(made.problems, [])
        text = made.write("a-system", "a-sum")
        self.assertLess(text.index("MPL-2.0: symphonia-opus 1.0.0"), text.index("Packages by license"))
        self.assertIn("https://static.crates.io/crates/symphonia-opus/symphonia-opus-1.0.0.crate", text)

    def test_copyleft_is_not_allowed_for_a_crate_with_a_name_like_those(self):
        self.crate("symphonia-made-up", "MPL-2.0", {"LICENSE": MPL})
        self.assertIn("symphonia-made-up 1.0.0: MPL-2.0 (MPL-2.0) is copyleft", " ".join(self.collect().problems))

    def test_licenses_that_cargo_toml_does_not_name(self):
        self.crate("hidden", "MIT", {"LICENSE": mit("H"), "vendor/lib/COPYING": GPL})
        self.crate("tagged", "MIT", {"LICENSE": mit("T"), "api.xml": "<!-- SPDX-License-Identifier: LGPL-2.1-or-later -->"})
        self.crate("fonts", "MIT", {"LICENSE": mit("F"), "fonts/some.LICENSE.txt": OFL})
        made = self.collect()
        self.assertEqual(len(made.problems), 2, made.problems)
        self.assertIn("hidden 1.0.0: GPL-2.0 (vendor/lib/COPYING) is copyleft", made.problems[0])
        self.assertIn("tagged 1.0.0: LGPL-2.1-or-later (api.xml) is copyleft", made.problems[1])
        self.assertEqual(self.licenses(made, "fonts"), ["MIT", "OFL-1.1"])

    def test_a_tag_with_a_license_that_is_not_on_the_list(self):
        for tag in ("BUSL-1.1", "LicenseRef-Shop"):
            self.packages = []
            self.crate("tagged", "MIT", {"LICENSE": mit("T"), "a.c": f"/* SPDX-License-Identifier: {tag} */"})
            self.assertEqual(len(self.collect().problems), 1, tag)
            self.assertIn(f"tagged 1.0.0: {tag} (a.c) is not on the list", self.collect().problems[0])

    def test_what_is_only_for_tests_does_not_count(self):
        self.crate("tested", "MIT", {"LICENSE": mit("T"), "tests/data/LICENSE": GPL, "benches/COPYING": GPL})
        self.assertEqual(self.collect().problems, [])

    def test_a_license_beside_a_free_tag(self):
        self.crate("choice", "MIT", {"LICENSE": mit("C"), "a.c": "/* SPDX-License-Identifier: GPL-2.0-only OR MIT */"})
        made = self.collect()
        self.assertEqual((made.problems, self.licenses(made, "choice")), ([], ["MIT"]))

    def test_a_crate_without_a_text(self):
        place = "https://example.org/shop"
        self.crate("shop", "MIT", {"LICENSE": mit("The Shop")}, repository=place + ".git")
        self.crate("shop-part", "MIT", repository=place)
        self.crate("alone", "MIT", authors=["Ann <ann@example.org>", "Bo"])
        self.crate("odd", "Zlib")
        made = self.collect("shop-part", "alone", "odd")
        texts = {text.crate.name: text for text in made.texts}
        self.assertIn("The Shop", texts["shop-part"].text)
        self.assertIn("LICENSE of shop 1.0.0", texts["shop-part"].where)
        self.assertIn("Copyright (c) Ann, Bo\n", texts["alone"].text)
        self.assertEqual(len(made.problems), 1)
        self.assertIn("odd 1.0.0: it has no text of Zlib", made.problems[0])

    def test_a_crate_that_names_no_license(self):
        self.crate("file", None, {"terms.txt": mit("F")}, license_file="terms.txt")
        self.crate("nothing", None)
        made = self.collect()
        self.assertEqual(self.licenses(made, "file"), ["MIT"])
        self.assertEqual(len(made.problems), 1)
        self.assertIn("nothing 1.0.0", made.problems[0])

    def test_the_same_text_is_there_once(self):
        self.crate("a", "MIT", {"LICENSE": mit("Same")})
        self.crate("b", "MIT", {"LICENSE": mit("Same").replace("\n", "\r\n")})
        text = self.collect().write("a-system", "a-sum")
        self.assertEqual(text.count("Copyright (c) Same"), 1)
        self.assertIn("a 1.0.0 (LICENSE)\nb 1.0.0 (LICENSE)\n", text)
        self.assertIn("https://crates.io/crates/a/1.0.0", text)

    def test_the_syntaxes_of_two_face(self):
        def string(text):
            return struct.pack("<Q", len(text)) + text.encode()

        entry = struct.pack("<I", 1) + string(mit("Syntax")) + string("syntaxes/Some/LICENSE")
        packed = zlib.compress(struct.pack("<Q", 1) + entry + struct.pack("<Q", 0))
        self.crate("two-face", "MIT", {"LICENSE": mit("Two"), "generated/acknowledgements_full.bin": packed})
        self.assertIn("two-face 1.0.0 (syntaxes/Some/LICENSE)", self.collect().write("a-system", "a-sum"))
        self.packages[0]["manifest_path"] = str(self.folder / "x/Cargo.toml")
        (self.folder / "x/generated").mkdir(parents=True)
        (self.folder / "x/generated/acknowledgements_full.bin").write_bytes(packed[:-20])
        self.assertIn("cannot be read", " ".join(self.collect().problems))


@unittest.skipIf(os.name == "nt", "the stand-ins are shell scripts")
class Program(Made):
    """The whole script, with stand-ins for cargo and rustc."""

    def setUp(self):
        super().setUp()
        self.out = self.folder / "licenses"
        self.bin = self.folder / "bin"
        self.bin.mkdir()
        self.sysroot = self.folder / "rust"
        (self.sysroot / "share/doc/rust").mkdir(parents=True)
        (self.sysroot / "share/doc/rust/COPYRIGHT-library.html").write_text("of Rust")
        self.stand_in("rustc", f"[ \"$1\" = -vV ] && echo 'host: a-system' || echo '{self.sysroot}'")
        self.crate("used", "MIT", {"LICENSE": mit("Used")})

    def stand_in(self, name, script):
        (self.bin / name).write_text(f"#!/bin/sh\n{script}\n")
        (self.bin / name).chmod(0o755)

    def run_script(self, *arguments):
        (self.folder / "metadata.json").write_text(json.dumps({"packages": self.packages}))
        rows = "\n".join(f"{package['name']} v1.0.0" for package in self.packages)
        self.stand_in("cargo", f"echo \"$*\" >>'{self.folder}/log'\n"
                      f"[ \"$1\" = tree ] && echo '{rows}' || cat '{self.folder}/metadata.json'")
        path = f"{self.bin}{os.pathsep}{os.environ['PATH']}"
        return subprocess.run([sys.executable, str(SCRIPT), *map(str, arguments)], env={**os.environ, "PATH": path},
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, universal_newlines=True, check=False)

    def test_it_writes_every_file(self):
        done = self.run_script(self.out)
        self.assertEqual(done.returncode, 0, done.stdout)
        names = {name for name, _ in notices.own_files()} | {"third-party.txt", "rust-standard-library.html"}
        self.assertEqual({path.name for path in self.out.iterdir()}, names)
        self.assertIn("songs-notice.txt", names)
        text = (self.out / "third-party.txt").read_text()
        self.assertIn("This build for a-system", text)
        # build-tarball.sh and build-appimage.sh look for this.
        self.assertIn(f"Cargo.lock: {hashlib.sha256(notices.LOCK.read_bytes()).hexdigest()}\n", text)
        log = (self.folder / "log").read_text()
        self.assertIn("--locked --filter-platform a-system", log)
        self.assertIn("--edges normal", log)

    def test_a_failure_leaves_no_old_file(self):
        self.run_script(self.out)
        self.crate("strict", "GPL-3.0-only", {"LICENSE": GPL})
        done = self.run_script(self.out)
        self.assertEqual(done.returncode, 1)
        self.assertIn("strict 1.0.0: GPL-3.0-only", done.stdout)
        self.assertFalse((self.out / "third-party.txt").exists())

    def test_the_notices_of_rust_are_missing(self):
        (self.sysroot / "share/doc/rust/COPYRIGHT-library.html").unlink()
        done = self.run_script(self.out)
        self.assertEqual(done.returncode, 1)
        self.assertIn("Rust's own notices are missing", done.stdout)
        self.assertFalse(self.out.exists())

    def test_check_looks_at_every_system(self):
        done = self.run_script("--check")
        self.assertEqual(done.returncode, 0, done.stdout)
        for target in notices.TARGETS:
            self.assertIn(f"{target}: 1 crates", done.stdout)
        self.crate("strict", "GPL-3.0-only", {"LICENSE": GPL})
        self.assertEqual(self.run_script("--check").returncode, 1)

    def test_options(self):
        self.assertEqual(self.run_script().returncode, 2)
        self.assertEqual(self.run_script("--check", self.out).returncode, 2)


class Repository(unittest.TestCase):
    def test_the_listed_files_exist(self):
        for name, path in notices.own_files():
            self.assertTrue(path.is_file(), path)
            self.assertRegex(name, r"^[a-z-]+\.txt$")

    def test_every_license_file_of_our_data_is_listed(self):
        listed = {path for _, path in notices.own_files()}
        for path in (ROOT / "crates").glob("*/data/*"):
            if path.name.startswith(("LICENSE", "NOTICE", "COPYING")):
                self.assertIn(path, listed)


if __name__ == "__main__":
    unittest.main()
