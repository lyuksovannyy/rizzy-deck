- `Tuffy.ttf`: a font in the public domain, by Thatcher Ulrich, Karoly Barta and Michael Everson, for drawing
  text in tests.
- `*.png`: codes made with [Zint](https://zint.org.uk) 2.16, one pixel to a module, with
  `zint -b <kind> --quietzones --notext --scale=1 -d <text>`. The texts are in `src/codes/tests.rs`.
- `tesseract.sh`: stands in for Tesseract. What it does depends on the language it is asked for.
