**Nothing here is signed**, because the project has no certificates. Compare the SHA-256 of what you
downloaded with the list. What you see because of it:

- **Linux**: nothing; no distribution checks this. The AppImage has to be made executable first
  (`chmod +x`). Where FUSE is missing, start it with `--appimage-extract-and-run`.
- **Windows**: SmartScreen says "Windows protected your PC": choose *More info*, then *Run anyway*. The
  installer asks for an administrator and shows an unknown publisher. Where Smart App Control is on,
  Windows refuses the program altogether.
- **macOS**: the app is signed only ad hoc and not notarized, so macOS refuses the first start. Move it
  into Applications, try to open it, then choose *Open Anyway* in System Settings > Privacy & Security, or
  run `xattr -dr com.apple.quarantine "/Applications/Rizzy Deck.app"`. Every new build is a stranger
  to macOS: permissions such as Screen Recording and Accessibility have to be given again.

ffmpeg is in none of the files. Recording needs version 5.1 or later on the computer.
