# Rizzy Deck

A desktop deck for Linux, Windows and macOS. One program with a command palette, global shortcuts, macros,
radial menus, a clipboard history, an emoji picker, a viewer for pictures, videos and sounds, reading text and QR
codes on the screen, a soundboard, song recognition, an audio mixer with effects and routes, and a scene recorder with a virtual camera.

It is developed and run on Linux. **For Windows and macOS, GitHub's machines build the program and start
it with `--version`, but nobody has used it on those systems yet.** [Status](#status) has the details.

![The recorder page with a scene, its sources and the preview](docs/screenshots/recorder-studio.png)

## Setup

One script installs what the build needs, builds the program and installs it. From a clone of this repository:

| | Run |
|---|---|
| Linux, macOS | `scripts/setup.sh` |
| Windows | `powershell -ExecutionPolicy Bypass -File scripts\setup.ps1` |

It knows Arch, Debian 12, Ubuntu 24.04, Fedora, openSUSE (Leap 16 or Tumbleweed) and what is based on them; on
others it lists what to install and stops. The PipeWire of Debian 12 is too old for a build: the script stops
there and names the command that builds newer headers. A ready program needs none of that.

On Linux, `scripts/make-desktop-entry.sh` only writes the launcher entry for a program that is already built,
without installing or copying anything. It takes the program from `--binary FILE`, the script's own folder, the
folder you are in, or the build output (release before debug), and `--remove` takes the entry away again.

Without a build: the files under [Downloads and CI](#downloads-and-ci) are ready programs, and that section says
how these scripts install them.

**What was tried**: in containers of Debian 13, installing packages, a ready program and the optional programs, and
removing the program again; on Debian 12, Ubuntu 24.04, Arch, Fedora 45 and Tumbleweed, the packages to run it. The
packages for a build were only looked up there, and Rust, the build, device rules, kernel modules and everything on
macOS were only run as a dry run. The Windows script was not run at all.

It prints a plan, shows every command before it runs, and asks before it uses root or an administrator:

1. **Packages and Rust**: compilers and libraries from your package manager, and Rust through rustup.
2. **Build**: several minutes and several GB of disk.
3. **Install**: for your user, with an entry in the application menu. On macOS into Applications, or into the
   Applications folder of your home if you are not an administrator.
4. **Optional steps**, one question each: ffmpeg, PipeWire and the portal, tesseract for reading text on the
   screen, access to `/dev/uinput`, the group `input`, the virtual camera, a virtual audio device, and the permissions of
   macOS. Just Enter means no for everything that touches groups, device rules, kernel modules or drivers. The
   end tells how to undo each.

| Linux, macOS | Windows | |
|---|---|---|
| `--dry-run` | `-DryRun` | Print the commands and run none |
| `--yes` | `-Yes` | Ask nothing; the steps that Enter declines are left out |
| `--deps`, `--build`, `--install`, `--optional` | `-Deps`, `-Build`, `-Install`, `-Optional` | Only these steps |
| `--debug` | `-Debug` | A debug build |
| `--binary <file>` | `-Binary <file>` | Install this ready program: no build and no Rust, only the packages to run it. On macOS the app |
| | `-Installer` | Build and run the installer, for all users and with the virtual camera of Windows 11 |
| `--uninstall` | `-Uninstall` | Remove the program; settings and content stay |

Run it again after an update of the code, or after it was interrupted: it does only what is missing.

A ready program for Linux only starts where glibc is at least as new as where it was built: one from an up-to-date
Arch does not start on Debian 13 or Ubuntu 24.04. The script says so, and installs it only if you insist. The
[downloads](#downloads-and-ci) are built for glibc 2.35.

## Features

- **Palette**: a window over any app that runs commands, starts applications, calculates (functions, number
  bases, units, dates), finds settings, searches the web and asks a language model.
- **Currency conversion** in the palette: an amount and a currency, such as `10,3 USD`, `10 btc` or `10 canadian
  dollar`, show what that is in the currencies of your list, which is US dollar, euro and bitcoin at first. The
  start of a code or a name is enough, and Tab completes it. Each result has its rate and how old that is; copying
  it as a plain number, as shown, with the code or only the rate, and changing the list, are its actions. The
  results have the order of the list in the settings: drag a currency there, or use its menu, Alt+Up, Alt+Down,
  Alt+Home and Alt+End. Where `1.000` could be one or a thousand, the number format in the settings of the
  calculator decides. It works once you allow it to download [rates](#data-of-others).
- **Emoji picker**: Super+. opens every emoji and several thousand Unicode symbols over any app, sorted by
  category; Tab goes to the next one. The search knows the names, keywords and shortcodes of Unicode, GitHub,
  Slack and Discord, and writes what it does not find in other letters: 🇭​🇪​🇱​🇱​🇴, 𝓱𝓮𝓵𝓵𝓸, 1️⃣2️⃣3️⃣.
- **Actions on a right click**: a macro, an action in it, a sound, a board, a channel, a route, a scene, a
  source, a chat, an extension or anything else with actions of its own opens them at the pointer. For what is
  selected, Shift+F10 and the Menu key do the same.
- **Ctrl and the wheel** (or Cmd on macOS) over a slider change it by 1 of what it shows: a decibel on a fader, a
  percent on a volume, a hertz or a millisecond in an effect, a second in a recording,
  a tenth of a second in its fades. With Shift as well they go in tenths. The timeline of a recording that is edited
  is the one exception: there Ctrl and the wheel zoom, except over its start and end, which move by one picture. The
  sliders of colors and of extensions do not do this.
- **Global shortcuts** for every command, sound, voice and macro. On Linux they come from the
  desktop's shortcut portal on Wayland, which takes keys only, and from the X11 server, which also takes mouse
  buttons. One on F13 can also work while a game holds Ctrl, Shift, Alt or Super; see
  [A shortcut while Ctrl, Shift, Alt or Super is held](#a-shortcut-while-ctrl-shift-alt-or-super-is-held).
- **Macros**: keys, text, mouse, delays, loops, conditions on the focused window, programs, microphone rules
  and any command of the deck. They can be recorded, except on Wayland. The keys a macro presses do not run
  your shortcuts and are not recorded. The app in front gets them, also when they are one of your shortcuts,
  except on GNOME and Hyprland, where the desktop keeps them. See
  [Keys that are also a shortcut](#keys-that-are-also-a-shortcut).
- **Radial menus**: a shortcut opens a ring of up to nine actions around the pointer, over any app. The wheel
  turns to more pages. While a menu is open, the app underneath does not get the mouse. In the editor, drag the
  edge of the panel for an action to make it wider.
- **Clipboard history**: Super+V (Shift+Cmd+V on macOS) opens what you copied, over any app: text with its
  formatting, links, images, lists of files and colors. Search it, pin entries, edit, merge, and paste them as
  plain text or changed on the way; a right click opens the actions of an entry. What a password manager marks
  as secret is shown as dots and forgotten when the app quits, unless you want it saved or not kept at all.
  E-mail addresses, tokens, private keys and card numbers are hidden until you choose Show. Recording can be
  paused, limited, or kept in memory only.
- **Viewer**: a window for a picture, an animation, a video or a sound, and for the others in its folder with the
  arrow keys, or Page Up and Page Down. It reads PNG, JPEG, WebP, GIF, BMP, TIFF and SVG, and with ffmpeg also HEIC,
  AVIF and JPEG XL, the usual videos (MP4, MOV, MKV, WebM, AVI, MPEG, WMV, FLV) and sounds (MP3, WAV, FLAC, Ogg,
  Opus, M4A, AAC, AIFF, WMA). Zoom with the wheel or `+` and `-`, drag to move, `0` fits the picture and `1` shows it
  in full size, `[` and `]` turn it for the eye only, `F` fills the screen, and in an animation Space stops and `,`
  and `.` go through its frames, as they do in a video. A video or a sound plays at once and has the keys of the
  player for recordings, `L` begins it anew at its end, and a film with several sounds lets you choose one. Page Up,
  Page Down and the menu go to the other files there. None of this changes the file. Delete moves it to the trash and shows the next one, F2 renames it, and Ctrl+Z takes back what you deleted, for as
  long as the window is open. A drive without a trash asks before a file is gone. The files of a recording are left
  alone. Open one with "Open File…" in the palette or on the page Media (Ctrl+O), "Open in Viewer" in the clipboard history
  (Ctrl+O), by dropping it on the viewer or the main window, or with `rizzy-deck open`; a right click has the rest.
  If the deck is not running, `rizzy-deck open` starts the viewer alone: no tray icon, no shortcuts, no virtual audio
  devices. It ends with its last window, and "Open Rizzy Deck" in its menu starts the rest.
- **Editing pictures**: "Edit" in the viewer, or `E`, crops, straightens, turns and flips a picture, changes its
  brightness, contrast, saturation and size, and takes back every step. Ctrl+S saves a version beside the original,
  such as "photo v2.jpg", and "Save as…" (Ctrl+Shift+S) a copy as PNG, JPEG, WebP, BMP or TIFF where you want it.
  "Replace" in the menu puts the changed picture in the place of the file, whose old one goes to the trash and comes
  back with Ctrl+Z. What you do not save is there again the next time. The list "Versions" shows them all, and a
  version can be edited further from the pixels of the original. A photo that says where it was taken keeps that in
  its versions and loses it with "Save as…"; a line beside the picture says so. Pictures over 100 megapixels cannot
  be edited, and of those that move only GIFs.
- **Marks and covers on pictures**: while a picture is edited, `A` draws an arrow, `L` a line, `R` a rectangle, `O` an
  ellipse, `P` with a pen, and `T` puts a text on it. Shift keeps lines straight and boxes square. What you drew can
  still be moved, resized, colored, copied (Ctrl+D) and deleted, on the picture or in the list beside it, and stays on
  what it is about when the picture is cropped or turned. `B` covers a part with one color. What is below is not in
  the saved file, neither in its pixels nor in the small preview that photos have inside; the original still has it.
  "Edit Picture" in the clipboard history (Ctrl+E) does all this with a picture you copied, and Copy puts the new one
  on the clipboard. If you covered something, it offers to remove the original from the history.
- **Editing videos and sounds**: "Edit" in the viewer, or `E`, on a video or a sound. `I` and `O` set where it starts
  and ends, `T` puts a text on a video, and `C` shows the numbers for cropping, turning, colors, volume, fades and less
  noise. Saving is the same as for pictures: a version beside the original, "Save as…" for MP4, MKV or another sound
  format, or "Replace". A video stays one file with all its sounds, and an MP3, M4A or FLAC keeps its tags and its
  cover. Saving goes on when you close the window. "Save This Picture…" in the menu saves what a video shows now, and
  "Add to Soundboard" adds a sound to the open board. Needs `ffmpeg`.
- **Editing GIFs**: the same for a GIF, which can be trimmed, cropped, turned, made smaller and get a text. Every picture
  is seen as long as before, what is transparent stays that way, and colors only change where a text or a new size needs
  more than the 256 that a GIF can have. "Save as…" makes an MP4 of it, which is much smaller for a long one. Animated
  WebP and PNG pictures cannot be edited. Needs `ffmpeg`.
- **Open with**: once it is installed, file managers list Rizzy Deck for the pictures, videos and sounds that the
  viewer shows. Nothing makes it the default by itself. "Default for pictures, videos and sounds" in the settings
  does that when you ask for it, for all of them or for one kind; on Windows the button opens the page of the system
  where you choose, and on macOS it says how. Where you never chose a program for a type of files, a Linux desktop
  takes one that offers itself, often the one that was installed for you alone, and that can be this one.
  `install.sh` tells you when that happened, with the command that chooses the program from before.
  On Linux a copy stays with the program that made it, so after a copy the viewer alone goes on without a window
  until something else is copied. Copying a picture there needs a desktop that lets programs in the background use
  the clipboard, as the clipboard history does: GNOME on Wayland does not. An SVG file gets nothing but itself: the
  pictures that it names by a path or an address stay empty.
- **Recent files**: the last 50 files that you opened in the viewer are listed on the page Media, and the palette
  finds them by their name or folder. The list stays on this computer. "Remember opened files" in the settings turns
  it off and deletes it.
- **Fix Keyboard Layout**: select a text that was typed in the wrong keyboard layout, such as `ghbdtn vbh` for
  `привет мир`, and press the shortcut you gave the command. The text is replaced and the layout switched. If it
  is not clear what was meant, the palette asks. "Fix Keyboard Layout of a Text…" does the same for a text you
  type or paste there. It knows English, Dutch, German, Russian and Ukrainian. If you switch on "Fix what I just
  typed", the last words need not be selected. For that the program reads your keyboard, so it is off until you
  want it; see [Fixing what you just typed](#fixing-what-you-just-typed).
- **Scan text and codes**: select a part of the screen and copy the text in it, or open what a QR code or barcode
  says. You see the text before it is copied, with a line under the words that may be wrong. There you can correct
  it, join its lines, save it, or read the picture again in other languages. A setting copies or pastes it at once
  instead. The address of a link is shown before you open it, with a warning if it is misleading. The password of a
  Wi-Fi network and the key of a one-time password stay hidden until you ask. Copying one marks it as a password,
  and it is not in the clipboard history. Contacts, events, mails, messages, phone numbers, places and products are
  shown as what they are, and an address that belongs to another application is only shown, never opened. Everything
  is read on your computer, and Rizzy Deck keeps no picture
  [11]. "Copy Text from the Screen" and "Scan a QR Code on the Screen" are commands: use them from the
  palette, or give them a shortcut on the page Scan. The same works on a picture that you copied, on one in the
  clipboard history (Ctrl+Shift+T and Ctrl+Shift+S, or its menu), and on a file that you choose or drop on the page.
  "Scan a QR Code with the Camera" shows what the camera sees until there is a code in it; the camera is on only
  while that window is open. Codes need nothing else; for text, see [below](#text-on-the-screen).
- **Soundboard**: boards of sounds, played to your headphones, your microphone or both. Reads MP3, WAV, AIFF,
  FLAC, Ogg Vorbis, Opus, ALAC and AAC-LC. The page says who hears sounds, and repairs what keeps somebody
  from hearing them. Its volumes for you and for others come before its channel in the Mixer, where the
  soundboard has two faders like everything else.
- **Songs**: "Recognize Song" listens to what you hear for up to 12 seconds and asks Shazam which song it is. You see
  title, artist, album, year and cover, and open the song in Spotify, SoundCloud, YouTube Music, YouTube, Apple
  Music or Deezer. More sites can be switched on, and your own added, in the settings. The page Songs keeps what was
  recognized. The window is a small bar while it listens and grows into the result; it stays above the other
  windows until you close it. Drag it anywhere, or move it with Alt and the arrow keys: it opens there again on that
  screen (not on GNOME, which does not tell where windows are), and a double click on its top puts it back to the
  middle. Shazam does not offer this to other programs, so the app asks you before the first time; see
  [Recognizing songs](#recognizing-songs).
- **Mixer**: channels from devices, applications and the soundboard, with separate volumes for what you hear
  and what others hear. What you hear, what the stream gets and what calls get stand at the left of the
  channels and stay there while those scroll; in a narrow window they are above them. Effects include
  equalizers, dynamics, noise removal (RNNoise), reverb and delay.
  The strip App Router has one level, one mute and a meter for everything that the routes carry past the mixer.
  Each route's own volume comes first. The strip can be hidden, and what it is set to goes on. Its effects are
  one setting for all routes, which each has for itself. The button Apps at the top of the page and the menu of the
  strip lead to where you choose which application plays into which channel. On Linux they make the routes about 80 ms late, and only
  while there are any; if they do not work, a route goes on without them, and it and the strip say so.
  While it runs, its microphone can be the one of the system, so that calls hear your voice with its
  effects and the soundboard without choosing anything. Muting your microphone in the system mutes your voice,
  while sounds and routes stay on; a setting silences them with it [8]. The mute button of the call itself
  always silences everything: the deck cannot get around that.
- **Voice Changer**: a robot, a ghost, a radio and more voices, on a page of their own under the Mixer. One voice
  is for all channels, and each channel of the Mixer has a switch for it: your microphone, a game, a call or the
  soundboard. It is on the page, and as a button, a menu entry and Shift+V on the strips of the Mixer. The page
  says where a voice is not heard as you may think, and how much later the sound comes. Each voice can have a
  shortcut, and you can hear yourself while you try them.
- **App Router**: which sound goes where, on a page of its own under the Soundboard, with two views.
  - **Routes**: the sound of an application, a microphone or a device sent live to another output, into the
    microphone of another application, or to a virtual microphone with a name of your choice.
  - **Apps**: what plays and records now, in which channel and why, and the devices that applications see. Each
    device opens to its rules, which send applications there: they are added, changed, switched and removed in
    place, with the mouse or the keyboard. One that never does anything says why, and one that only waits, because a
    rule before it has all that plays now, says that. A rule goes by the name of
    the application or of its program, with `*` and `?`, and with or without ".exe": a rule for "PEAK" also finds
    the "PEAK.exe" of Wine. It can also be for a launcher and everything that it starts, such as Steam and its
    games, also after the launcher was closed.
    Rules for well-known launchers, browsers, music players and programs for calls come with Rizzy Deck and send
    each to its channel. A new installation has them on. If you had Rizzy Deck before, they are off, and the view
    offers to turn them on. Your own rules come first, except one for every application, and each default can be
    switched off, sent to another device or changed into a rule of your own.
- **Recorder**: scenes of displays, windows, cameras and images. It records the scene, each
  source in a file of its own, or both. Split mode needs no scene: every display, window, camera and sound
  you tick gets a file of its own, all on one timeline. The last seconds can be kept as an instant replay.
  Videos are MKV or MP4, in H.264, HEVC or AV1, with sound in AAC, Opus or FLAC. Files with only sound are FLAC,
  WAV, MP3, M4A or Opus (`.ogg` or `.opus`). The bitrate, the bit depth and the sample rate can be chosen.
  On Wayland the desktop asks which screen or window it may show, once for each, and only after you press a
  button for it. A source you close that question for, or stop sharing, is marked "Not shared" and stays empty,
  also after a restart, until you press "Ask again". Quitting while the question is open counts as closing it.
  On X11 without a portal for screens nobody asks, and a screen is there at once. A recording, a replay or the
  virtual camera started with a shortcut never asks: it goes on without what is not shared, and says so.
- **Media**: what was recorded, on a page of its own under the Recorder: a list with moving previews, and a player
  that shows every video of a recording at once, in a spiral, in rows, in a grid, side by side, or where you put
  them. Every sound has a volume of its own. A right click opens the actions of a recording, a video or a sound.
  While something is recorded, it can be marked, paused and stopped here, too, and the instant replay can be saved.
- **Trimming and versions**: press E in the player to set where a recording begins and ends, on a timeline with
  pictures, sounds and your marks, or with I and O. It applies to every file of the recording. Saving makes the
  next version (v2, v3 and so on) and leaves the original alone; the versions are listed with the recording and
  play like it. "Save in place" overwrites the original after a question, which cannot be undone, and "Save as"
  puts the files into another folder.
- **Texts on recordings**: press T while editing to put a text on a video, from the picture that is shown. Move
  it on the video, pull its corners and sides, and drag its bar on the timeline. It is saved into the file of the
  video it is on, looking as it does in the player; that video is encoded again, the others are not.
  A right click on a text, in the video, the list or the timeline, or Shift+F10 opens what can be done with it.
- **Effects on recordings**: under Effects, each video has brightness, contrast, saturation, blur and a crop, and
  each sound a volume, "Reduce noise" and "Even out volume", also a sound inside a video. The whole recording can
  fade in and out, and a video or a sound can be left out of what is saved. You see and hear every change at once,
  and the saved files look and sound the same. A changed sound keeps its sample rate, and mono stays mono. A file
  that ends before its time is not saved as if it were whole. Blurred text can sometimes still be read: crop away
  what is secret.
- **Virtual camera**: other programs see the scene, or another one of your scenes, as a webcam.
- **AI**: the Anthropic API, any OpenAI-compatible server (OpenAI, OpenRouter, Ollama, LM Studio and others),
  and command line tools such as `claude` and `codex`.
- **Extensions** in TypeScript, which run in a sandbox. See [Extensions](#extensions).

![The recordings with their previews, and one with three videos in the player](docs/screenshots/media.png)

![A recording being trimmed on the timeline](docs/screenshots/player-trim.png)

![The effects on one of three videos, another of which is left out](docs/screenshots/player-effects-large.png)

![The bar while it listens to a song, with how loud it is](docs/screenshots/song-listening.png)

![A recognized song with its cover and the sites it can be opened on](docs/screenshots/song-found.png)

![The page Songs with what was recognized on the last days](docs/screenshots/songs-page.png)

![Ten dollars and thirty cents in the currencies of a list, with the rates and their age](docs/screenshots/currency-results.png)

![A text that was read on the screen, with a word that may be wrong](docs/screenshots/scan-text.png)

![The window that looks for a code in front of the camera](docs/screenshots/scan-camera.png)

![A photo in the viewer, with the buttons that go when the mouse rests](docs/screenshots/viewer.png)

![A photo that is cropped, with the numbers and shapes beside it](docs/screenshots/viewer-crop.png)

![A photo with an arrow, a rectangle, a text and a covered part, and the list of them beside it](docs/screenshots/viewer-marks.png)

![A video that is trimmed, with everything that can be changed below it](docs/screenshots/viewer-edit-film.png)

![A GIF that is edited, with a hint that an MP4 is smaller](docs/screenshots/viewer-edit-gif.png)

![The versions of a photo](docs/screenshots/viewer-versions.png)

![A video in the viewer, with its controls and a choice of its sounds](docs/screenshots/viewer-film.png)

![The files that were opened last, on the page Media](docs/screenshots/media-files.png)

[docs/ROADMAP.md](docs/ROADMAP.md) lists what is planned, among it Discord sources, rules for browser tabs and more
for songs.

## Status

- **Works**: run on Linux with the real system service or device, mostly through the tests and examples of
  each part. Long everyday use is still missing.
- **Partly**: runs on Linux, but not everything was tried; the notes say what.
- **Not run**: the code is there and compiles for this system. This feature has never been run there, so expect
  faults.
- **No**: this system does not offer it, or it is not written.

| Feature | Linux | Windows | macOS |
|---|---|---|---|
| Palette, calculator, application search | Works | Not run | Not run |
| Currency conversion in the palette | Not run; tested without a display and with made-up rates | Not run | Not run |
| Emoji picker: the window, finding, copying | Partly: the window works in a nested KDE session (Wayland) [6]; keys and copying are tested without a display | Not run | Not run |
| Emoji picker: pasting into the app you were in | Partly: the paste itself works on KDE (Wayland), run once into Kate with an emoji and a styled text; picking in the window with Enter is tested with a pretended keyboard only; needs access to `/dev/uinput`, else it copies | Not run | Not run, needs Accessibility |
| Keyboard shortcuts | Works on KDE (Wayland) [1] | Not run | Not run |
| Shortcuts that also work with Ctrl, Shift, Alt or Super held | Not run; tested with a pretended desktop and a stand-in for KDE's shortcut service | Not run | Not run |
| Mouse buttons as shortcuts | No on Wayland; partly in an X11 session, only tried under Xwayland [7] | Not run | Not run, needs Input Monitoring |
| Macros: recording them | No on Wayland; partly in an X11 session, only tried under Xwayland [7] | Not run | Not run, needs Input Monitoring |
| Macros: simulated input | Works, needs access to `/dev/uinput` | Not run | Not run, needs Accessibility |
| Macros: pressing a key that is also a shortcut | Not run; tested with a pretended desktop | Not run | Not run, needs Accessibility |
| Macros: conditions on the focused window | Works on KDE and Hyprland [2] | Not run | Not run, needs Accessibility |
| Radial menus | Partly: tested over a pretended mouse; keeping a real mouse from a game was not verified [3] | Not run | Not run, needs Accessibility |
| Closing the windows above the others when the screen locks | Partly: the signals of KDE, GNOME and logind are heard on a private bus, no real lock screen was tried. `swaylock` and `hyprlock` tell nobody, unless they are started by `loginctl lock-session` | Not run | Not run |
| Clipboard history: recording and copying | Works on KDE (Wayland); X11 only under Xwayland [4] | Not run | Not run |
| Clipboard history: actions on right click, hidden passwords and sensitive text | Partly: tested with a pretended clipboard and looked at in pictures without a window; not tried with a real password manager | Not run | Not run |
| Clipboard history: pasting into the app in front | Works on KDE (Wayland), run once into Kate through the command, with Copy, Paste and Copy and paste; needs access to `/dev/uinput` | Not run | Not run, needs Accessibility |
| Viewer: pictures, animations and their folder | Partly: opening files with the command, a second window and closing work in a nested KDE session (Wayland); keys, mouse, zoom and the menu are tested without a display, and nobody has used it with a real mouse or touchpad | Not run | Not run |
| Viewer alone, while the deck is not running | Works in a nested KDE session (Wayland) with a sound server of its own: no virtual devices and no tray icon until the deck is wanted, and it ends with its last window; not tried in a real session | Not run | Not run |
| Viewer: videos, sounds, HEIC, AVIF and JPEG XL | Partly: made-up files of each kind open, play and are gone through in it, read by the real ffmpeg 9.1, without a display and without sound; nobody has seen or heard it in a real window yet; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Open with, and the button that makes it the default | Works in a Debian 13 container with its own X server: a double click in PCManFM opens the viewer alone, two files open in one window, the button makes it the default and removing it gives the files back; not tried on a full desktop such as GNOME or KDE Plasma | Not run; the installer wrote and removed its registry entries under Wine | Not run |
| Viewer: deleting to the trash, bringing back and renaming | Partly: tested without a display in made-up folders, also with a second drive and its own trash that a test makes up; nobody has done it in a real window or looked for the files in a file manager yet | Not run | Not run |
| Viewer: editing pictures, versions and replacing a file | Partly: tested without a display in made-up folders, with a trash of the test; nobody has edited a photo in a real window yet | Not run | Not run |
| Viewer: marks and covers, and editing pictures of the clipboard history | Partly: tested without a display, with a clipboard of the test | Not run | Not run |
| Viewer: editing videos and sounds | Partly: made-up films and songs are trimmed and changed by the real ffmpeg 9.1 and read again, and the window is tested without a display; nobody has edited one in a real window yet; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Viewer: editing GIFs | Partly: made-up GIFs are changed and read again, also by the real ffmpeg 9.1, and the window is tested without a display; nobody has edited one in a real window yet; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Viewer: recent files, and dropping a file on the main window | Partly: tested without a display, with made-up files and drops; not tried with a real file manager | Not run | Not run |
| Fix Keyboard Layout: the selected text, and a text in the palette [9] | Partly: works on KDE (Wayland) in a nested session, with Kate, Firefox and GTK windows (Wayland and Xwayland), where the command was started from code and not with a shortcut; needs access to `/dev/uinput`, without which the palette copies the text. Not run on GNOME, Sway, Hyprland and X.Org | Not run | Not run, needs Accessibility |
| Fix Keyboard Layout: what you just typed, off by default [10] | Partly: deleting and typing again works on KDE (Wayland) in a nested session, with Kate, Firefox and GTK windows (Wayland and Xwayland), where a pretended keyboard stood in for the real one. Reading a real keyboard, and stopping before the unlock password, were never run. KDE only; needs the group `input` and access to `/dev/uinput` | Not run | Not run, needs Accessibility, maybe Input Monitoring |
| Copying text from the screen, and scanning QR codes and barcodes [11] | Partly: run once from the command to the result in a headless KDE session (Wayland), with Tesseract, on a made-up screen. Everything else is tested without a display, also copied pictures, files and the download of languages, which was tried only against a stand-in server. **Nobody has seen it in a real window yet**, and on other desktops nothing of it was run | Written, not run; the text recognition of Windows, too | Written, not run; the text recognition of macOS, too |
| Scanning a code with the camera | Not run with a real camera or in a real window; tested without a display, with made-up pictures in place of a camera | Written, not run | Written, not run, needs Camera |
| Mixer and soundboard | Works on PipeWire | Not run | Not run |
| Recognizing songs through Shazam [12] | Partly: one request of a test program with a sound file was answered by Shazam. In the app everything is tested with a pretended Shazam and without a display, the window also on KDE (Wayland) in a nested session, and listening in a sound session of its own. **Nobody has recognized a song in the app yet**, seen a real cover there or opened a song in a browser | Not run | Not run, macOS 14.6 or later for what you hear |
| Songs: the page, the history and the music providers | Not run in a real window; tested without a display | Not run | Not run |
| App Router as a page of its own | Not run in a real window; tested without a display | Not run | Not run |
| Rules below their device, changed in place | Not run in a real window; tested without a display | Not run | Not run |
| One level and mute for all routes, in the Mixer | Works on PipeWire, tested in a session of its own; the strip for it was not run in a real window | Not run | Not run |
| Effects on all routes, from the strip App Router | Works on PipeWire, tested in a session of its own; not run in a real window | Not run | Not run |
| Voice Changer as a page of its own | Not run in a real window; tested without a display | Not run | Not run |
| Voice Changer in several channels of the mixer | Works on PipeWire, tested in a session of its own | Not run | Not run |
| Sliders with Ctrl and the wheel | Not run with a real mouse or touchpad; tested without a display | Not run | Not run |
| Being the system microphone: calls hear effects and sounds with nothing to choose [5] | Works on PipeWire, tested in a session of its own | Not run, needs a driver such as VB-CABLE | Not run, needs a driver such as BlackHole |
| Muting the microphone mutes the voice, and calls still hear sounds [8] | Works on PipeWire, tested in a session of its own; not yet tried with the microphone key of a desktop or in a call | Not run; only with the mute of Rizzy Deck | Not run; only with the mute of Rizzy Deck |
| Virtual microphone, output for streaming software | Works on PipeWire | Not run, needs a driver such as VB-CABLE | Not run, needs a driver such as BlackHole |
| Moving an application to a mixer channel | Works on PipeWire | Not run, needs a cable of VB-CABLE for each channel | Not run, macOS 14.6 or later |
| Rules for a launcher and what it starts | Works on PipeWire, tested in a session of its own with a script as the launcher; not tried with a game of Steam, Proton or a Flatpak | Not run; by the parents and the folder of a program | Not run; mostly by the folder of a program |
| Rules that come with Rizzy Deck, for launchers, browsers, music and calls | Works on PipeWire, tested in a session of its own with made-up applications; the names of most programs were only looked up | Not run; the names were only looked up | Not run; the names were only looked up |
| Routes: the sound of an application or device into an application's microphone, a virtual microphone or another output | Works on PipeWire, tested in a session of its own | Not run; an application is copied to an output or a virtual cable | Not run, macOS 14.6 or later for applications; needs a virtual device to be a microphone |
| Recording what the computer plays; needs the mixer to be on | Works on PipeWire | Not run | Not run, macOS 14.6 or later |
| Capturing displays and windows | Works on KDE (Wayland); X11 only under Xwayland | Not run | Not run, needs Screen Recording |
| Capturing cameras | Partly: only a loopback device was tried | Not run | Not run |
| Recording, separate files, instant replay | Works, needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Split recording: each screen, window, camera and sound in a file of its own, without a scene | Partly: tested with made-up sources and ffmpeg, no real screen yet | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Playing recordings, their layouts and moving previews | Partly: the player ran in a nested KDE session (Wayland) with a private sound output and a copy of a real recording; the page is tested without a display, with ffmpeg reading that copy, too; reading every sound format the recorder writes is tested with short files, without the page. Not yet used in a real window or heard through a real device; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Trimming recordings, versions, saving in place and elsewhere | Partly: saving is tested with ffmpeg and short made-up files, the page without a display and with stand-ins for the files. Nobody has seen it in a real window or saved a long recording with it yet; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Texts on recordings | Partly: a saved file is compared with the picture in the player, with ffmpeg and short made-up files; adding, moving and typing is tested without a display. Nobody has seen it in a real window or saved a long recording with it yet; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Effects on recordings | Partly: saved files are compared with the pictures and the sound of the player, with ffmpeg and short made-up files; the controls are tested without a display. Nobody has seen or heard it in a real window or on a real recording yet; needs ffmpeg | Not run, needs ffmpeg | Not run, needs ffmpeg |
| Hardware encoders | NVENC works; others were not used for a recording | Not run | Not run |
| Virtual camera | Partly: read back with ffmpeg and GStreamer, not tried in a browser or a call | Not run; the installer or a button registers it on Windows 11, Windows 10 needs OBS Studio | Not run; an own camera in a signed app, else OBS Studio 30 or later |
| AI: command line tools and Ollama | `claude`, `codex`, `omp`, `opencode` and Ollama work; `pi` and `gemini` were not run | Not run | Not run |
| AI: Anthropic, OpenAI and OpenRouter servers | Partly: tested against a local stand-in, no real answer yet | Not run | Not run |
| Extensions | Works | Not run | Not run |

1. Through the desktop's shortcut portal, which asks once per shortcut. X11 was tried under Xwayland. GNOME
   and Hyprland were not tried.
2. GNOME needs an extension. GNOME, Sway and i3 were not tried.
3. Taking the mouse needs the `input` group; without it the menu's window takes the clicks, but a game that has
   locked the pointer still sees its motion. The menu opens at the pointer on KDE, Hyprland and X11, and in the
   middle of the screen on other Wayland desktops. Escape does not close a menu on Wayland, because only the
   desktop sees the keyboard, unless a window of
   Rizzy Deck has it; a right click does.
4. On Wayland it needs a compositor with `ext-data-control-v1` or `wlr-data-control-unstable-v1`, such as KDE
   Plasma, Sway or Hyprland; only the first one, on KDE, was tried. GNOME has neither, and the page says so. On
   KDE another clipboard manager usually has Super+V, which KDE calls Meta+V: the Clipboard page says how to free it.
5. While the mixer runs, Rizzy Deck Microphone is the default input of the system and the mixer records the
   microphone that was the default before. The line above the channels in the Mixer shows it and switches it
   off. An application that was set to another microphone by name keeps that one, unless you ask for it to be
   moved. If the program is killed, the next start puts the default right. Muting it mutes the real microphone,
   too. A noise filter as the mixer's microphone has to record your real microphone by name: one that records
   the default input would record Rizzy Deck, so the default is given back then and the Mixer says why. A mixer
   without a microphone in its microphone mix asks before it takes over.
6. KDE gives Super+. to its own emoji selector. Free it in System Settings under Keyboard, Shortcuts, "Emoji
   Selector", or choose other keys for the picker on the page Emojis. Super+. also opens the panel of Windows;
   macOS gets Control+Command+. because Command+. cancels there.
7. On Wayland only the desktop sees the keyboard and mouse. Its portal reports when the keys of a registered
   shortcut go down and up, so holding a shortcut works, but it has no mouse buttons and no single modifier keys,
   it always keeps the keys from the app in front, and it tells of no other key. A new shortcut is recorded only
   while the window of Rizzy Deck has the keyboard, and not if the desktop has given its keys to something: then
   that runs instead. Most Linux key maps call F13 to F18 and F20 to F23 something else, so look for these names
   in the desktop's settings: Tools, Launch 5 to 9, Microphone Mute, Touchpad Toggle, On and Off. KDE opens System
   Settings with F13 from the start, and mutes the microphone and switches the touchpad with F20 to F23. Take the
   key away there first, under Keyboard, Shortcuts; the field says so when another window takes the keyboard. The
   desktop does not tell F20 from a microphone key, so that key is recorded as F20.
8. The microphone key of the desktop, its applet and the command of Rizzy Deck all switch the same mute, and
   so may a button on the microphone. Rizzy Deck Microphone shows as muted, and lets everything but the voices
   through. Windows and macOS have no such device: there the mute of Rizzy Deck mutes your real microphone, and
   a mute of the virtual one silences sounds as well, which the Soundboard page says. Turn off "Sounds and
   routes stay on when the microphone is muted" in the settings to silence everything with it. The mute button
   of a call, in Discord for example, works on what the call has received already, so it silences sounds, too.
   You stay muted when a microphone is plugged in again or another one takes its place.
9. It presses the copy and the paste shortcut and brings your clipboard back afterwards. Other clipboard managers
   may keep the wrong text all the same. It leaves password managers and the other apps on its list alone. Known
   limits:
   - A single line that was copied with its end counts as nothing selected, because many editors copy the whole
     line then. On Linux it is fixed if it is really selected.
   - In a terminal the copy shortcut can stop a program, so it is not pressed there. On Linux the palette opens
     with the selected text and copies the result; on Windows and macOS a message says so. A terminal inside of an
     editor cannot be told from the editor.
   - GNOME lets no app switch the layout and no app read the selection in the background: use the palette there,
     and switch by hand.
   - It is off in full-screen apps, also in games that only have a window without a frame as large as the screen.
     GNOME does not say which these are, so the size of the window decides, unless a recent version of the
     extension "Window Calls" is installed. On KDE a borderless X11 window that can be resized counts as
     maximized and not as full screen: put such games on the list "Apps to leave alone".
10. On Linux only KDE, because other desktops do not say when the screen is locked, or this was not confirmed yet.
    On Sway, i3, Hyprland and others the shortcut fixes selected text there. On GNOME with Wayland use the palette
    [9]. The limits are in
    [Fixing what you just typed](#fixing-what-you-just-typed).

11. KDE gives the picture without a question from Plasma 6.8 on. On X11 it is of the screen that the pointer is
    on. An older KDE and other desktops may ask, and hand the picture over as a file, which Rizzy Deck deletes as
    soon as it has read it. On GNOME its own screenshot tool opens, which also puts the picture on the clipboard and shows a
    notification; Rizzy Deck cannot prevent that. Pasting at once works only if the window that you started from
    still has the keyboard when the text is read; otherwise it is copied, and a notice says so.
12. It uses an interface that Shazam has not published, so it can stop working on every system at once. The app then
    says what Shazam answered, and does not ask another service. The addresses of the music providers were looked
    up, but the app has not opened one in a real browser yet.

The Windows code is written for Windows 10 2004 or later, the macOS code for macOS 14.2 or later.
[docs/windows.md](docs/windows.md) and [docs/macos.md](docs/macos.md) say what each feature needs there and what
has to be tried first.

The **Diagnostics** page of the app shows what works on the computer it runs on, what is missing, and the
command that adds it.

### A shortcut while Ctrl, Shift, Alt or Super is held

A desktop runs a shortcut on F13 only if nothing else is held, so it does nothing while a game has you hold Ctrl.
"Also with Ctrl, Shift, Alt or Super held" lets it work with every mix of the four; the last one is Win on
Windows and Command on macOS. It is below the shortcut of a macro, a sound and a radial menu; on the Shortcuts
page, the arrow beside the shortcut of a command opens it. The game goes on to get Ctrl, Shift and Alt as before,
and Super as far as the desktop passes it on. Only F13 is kept from it. Nothing of this was tried on a real desktop
yet.

- It is offered for F1 to F24, media and launch keys, alone or with modifiers of their own. Mouse buttons work
  with more held anyway.
- Some mixes are left out, and the option names them: Alt+F4; on Linux, Ctrl+Alt with F1 to F12; on Linux and
  Windows, Shift+Super with F23 and Ctrl+Super with F24, which the Copilot key and the touchpad key of many laptops
  send, and on Linux Ctrl+Super with F21, which the usual key map makes of the latter; on macOS, Command+F5 and
  Option+Command+F5.
- It is on from the start for a newly recorded lone F13 to F24, except on GNOME and Hyprland. It is off for every
  shortcut that you already have.
- A shortcut with exactly these keys goes first: with F13 for one macro and Ctrl+F13 for another, each runs its
  own.

| System | How it works |
|---|---|
| KDE (Wayland) | All combinations are keys of the one entry in KDE's shortcut settings, which lists them. Nothing is asked. One that you remove there stays away until you switch the option off and on |
| GNOME (Wayland) | Each combination is a shortcut of its own, which GNOME lists and asks about: 16 for F13. If the option was on before Super was a part of it, GNOME asks about the 8 new ones. If you press or let go of a modifier while you hold the key, GNOME may not report that you let go of the key; press it again to end the hold. If the shortcut does something once, that next press may do nothing |
| Hyprland | Only its own configuration can do it. The switch is replaced by a line to copy |
| Sway and other wlroots desktops | Not offered: they have no shortcuts of ours |
| X11, Windows, macOS | Each combination is registered. On X11 the app in front gets no other key while you hold a shortcut, as without the option |

If another program has one of the combinations, the others work, and the shortcut says which one does not.

What a macro presses combines with what you hold: if it presses M while you hold Ctrl, the app gets Ctrl+M. With
Super held, the desktop may take it instead: Super+L locks the screen on many.

### Keys that are also a shortcut

A macro may press the keys that start it, or those of another shortcut. No keyboard is read for this. Where the
system allows it, the shortcut is switched off for the moment of the press. Where it does not, the press that
comes back is recognized and dropped. Nothing of this table was tried on a real desktop yet.

| System | Does not run your shortcuts | Is not recorded | The app in front gets the key |
|---|---|---|---|
| KDE (Wayland) | Yes, see the limits below | Yes | Yes, with the limits below |
| GNOME (Wayland) | Yes | Yes | No: GNOME keeps the key |
| Hyprland | Yes, see the limits below | Yes | No: Hyprland keeps the key |
| Sway and other wlroots desktops | Yes: they have no shortcuts of ours | Yes | Yes, unless the desktop uses the key itself |
| X11 | Yes | Yes | Yes. If you hold the same key, the macro waits up to 250 ms for you to let go, and after that the key is lost |
| Windows | Yes | Yes | Yes |
| macOS | Yes | Yes | Yes |

- If you press a shortcut yourself in the very moment it is switched off, the app in front gets the key and
  nothing runs. This should be a few milliseconds per press on KDE and Windows, which was not measured, and on
  X11 it is as long as the macro holds the key. A macro that repeats the key very fast may need a second press
  to stop.
- On KDE and Hyprland, a shortcut that you hold, such as push-to-talk or a "While held" macro, counts as let go
  when a macro presses the same key. For Hyprland this is assumed.
- On KDE, if a macro holds a key that you hold as well, the app sees the key go up as soon as you let go of yours.
- On KDE, if the shortcut service does not answer or KWin takes no simulated keys, KDE keeps the key, as Hyprland
  does.
- Where the desktop keeps the key and does not say when it was pressed (Hyprland, and KDE in that case), a press
  that comes back more than a second late runs the shortcut once more, but not again and again. If a macro
  presses a key of your shortcut and nothing comes back, your own next press within a second is lost.
- Where the desktop does not even tell which keys a shortcut has, any key of a macro may be one of them. This is
  so on Hyprland if no `bind` for the shortcut is found. Your press is then lost if it comes less than 250 ms after
  a key of a macro, or, for a minute after a slow answer, as long after it as that answer took.
- On macOS, a shortcut whose key a macro has pressed is watched in another way until the app quits, and is
  expected to pause while you are in a password field.
- Shortcuts of the desktop and of other programs still react: a macro that presses Super+E opens the file manager.
- To start a macro from another one, use the action "Run command".

The editor of a macro says next to an action if its keys are one of your shortcuts, and whether the app in front
gets them. It goes by the keys that the desktop reports, and says nothing where they are not known. That KWin takes
no simulated keys shows only after a macro has tried.

### Fixing what you just typed

Type `ghbdtn vbh`, press the shortcut, and it is `привет мир`. The program switches the layout, deletes the words
with Backspace and presses the same keys again. That works in terminals, too, and leaves the clipboard alone.
Press the shortcut again within 10 seconds to take it back or, with more than two layouts, to try the next one.
Nothing is ever fixed without the shortcut. `rizzy-deck invoke layout.fix` does the same.

Switch it on in the settings under "Keyboard layout fixing". The page says what is missing on your system and
shows the command or opens the page of the system's settings; the program never runs such a command itself.

**What it reads.** While the option is on, the program sees what you type in other apps. It only observes: it
cannot keep a key from an app. No shortcut depends on it.

| Can what you typed reach… | |
|---|---|
| the log, a notice, the settings or another file | No |
| the disk through swap, a crash report or hibernation | It is kept in memory that is locked and left out of crash reports, and overwritten before the computer sleeps. If the system gives no such memory, nothing is read. After a crash, a single key could still be in what the processor was working on |
| the clipboard, the clipboard history, the AI, extensions, the web search | No |
| another program | Only as keys that are pressed again, as the first time |
| memory for long | It is forgotten after 10 seconds without typing, and each key after a minute at most. If a fix stops half way, the rest is kept for a minute |

It is also forgotten when you click, move the cursor, press Enter, Tab or Escape, or go to another window. Nothing
is read in the windows of Rizzy Deck, on the lock screen, in the apps on the list "Apps to leave alone", in those
that the clipboard history ignores, and in full-screen apps unless you turn that off. The list has password
managers, password prompts, games of Steam and virtual machines, and can take the app in front.

**Limits:**

- **Linux does not recognize password fields.** A password that you type into a web page or after `sudo` is in
  memory until you press Enter or Tab, click, change the window or wait 10 seconds. Add your terminal to the list
  if you type passwords there. Windows and macOS tell password fields, but not those that an app draws
  itself.
- When you change to another window, a few keys can be read before the desktop reports it. They are erased then.
- On Linux it needs the group `input`. **Every program that you run can then read your keyboard**, whether the
  option is on or not. If you switch it off, leave the group as well; see [Linux](#linux).
- On GNOME, Sway, i3, Hyprland and other desktops than KDE nothing is read: there your unlock password would be
  read, too, or nobody has checked yet that it is not. Selected text can be fixed there, except on GNOME with
  Wayland: type or paste the text into "Fix Keyboard Layout of a Text…" in the palette.
- With an input method, such as for Chinese or Japanese, the keys are not what ends up in the text, so nothing is
  read. On Linux only Fcitx5 and IBus are asked whether one is active; others are not noticed.
- While the palette or a radial menu opens or closes, a key or click may be for the app below. Which one is not
  kept, but nothing is fixed then.
- Autocorrect, completions that react to `.` or `;`, and editors that insert closing brackets change the text
  without a key. Then too much or too little is deleted. The way back is the undo of the app; a terminal has none.
- The same goes for text that another program inserts, such as dictation or a password manager, and on Linux for a
  web page that moves the cursor to another field by itself. Linux may not notice either.
- An ending that a browser suggests is a selection. The first Backspace deletes only that, so one wrong letter stays.
- The undo of the app may take several presses. Pressing the shortcut again is the clean way back.
- A word with a dead key, as on the layout US International, and digits of the numeric keypad are not fixed this
  way. Select the text.
- In the normal mode of `vim`, Backspace and letters are commands.
- What you type yourself while the text is replaced can end up in the middle of it. If another key is held, or
  another window takes the keyboard, it stops, also when you click, switch the layout or press an editing shortcut.
  The next press in that window types only what is missing.
- On Windows, the keys of programs that run as administrator are not seen, and tools that press keys of their own,
  such as AutoHotkey or the remapping of PowerToys, make it forget what was typed.

### Windows above the others

The palette, the clipboard history, the emoji picker, a scan result, the camera scanner, the window in which a song is
recognized and a radial menu open above the other windows. They know of each other:

- The palette is above everything. When anything else opens, it closes.
- Otherwise the newest is on top, and a click on an older one brings it to the front.
- The clipboard history, the emoji picker, a scan result and the camera scanner replace each other. The song window
  stays beside them.
- Escape closes the topmost one only, one with each press.
- All of them close when the screen locks. The main window and the viewer stay.

On Wayland with layers, which GNOME does not have, an empty overlay is always there over every screen. Where the desktop
also says on which screen the pointer is (KDE Plasma and Hyprland; only the first was tried), radial menus appear in it:
in a nested KDE session after about 0.01 s in place of 0.1 s. It lets every click through, never has the keyboard and is
not drawn while it is empty. A menu has a window of its own, as everywhere else, while another of these windows is open,
and where it needs the clicks because the mouse cannot be taken.

The overlay may cost a game in full screen some performance, as the desktop has to look after one more surface in
each of the game's pictures. Nobody has measured that yet. If a game suffers, switch the overlay off in `settings.toml`,
as the settings screen does not have it, and start Rizzy Deck again:

```toml
[experimental]
overlay_surface = false
```

### Recognizing songs

Run "Recognize Song" from the palette or press the button on the page Songs. No shortcut is set; you can give it one,
or put it into a macro or a radial menu. "Recognize Song Without a Window" tells the result in a notification, for
games. Nothing listens unless you start it.

The window stays open and above the others when you click elsewhere. It closes with Escape while it has the keyboard,
with its X, and when you open the song or go to a page from it. It has the keyboard when it opens and does not take
it back after a click elsewhere, also not with the result. A desktop decides what is above what:

| System | Above the other windows |
|---|---|
| KDE Plasma, Hyprland, Sway and COSMIC on Wayland | Yes. Tried on KDE in a nested session, not on the others |
| GNOME on Wayland | No. It stays open, but other windows can cover it: there is no way to ask for more |
| X11 | If the window manager follows `_NET_WM_STATE_ABOVE`, as most do. Not run |
| Windows, macOS | Yes. Not run |

The app makes a fingerprint of the sound on your computer: the time, pitch and loudness of the points that
stand out. It sends this after 5 seconds, and once more after 12 if Shazam did not know the song.

**Shazam has not allowed this.** It is a service of Apple and has no public interface for a program like this one.
Rizzy Deck gives its own name with each request, but the address it has to use is one made for phone apps. It can
stop at any time, and Apple's terms may not allow the use. So the app asks once, and records and sends nothing before
you choose Allow. Settings > Songs > Recognition service has Withdraw, and you can
[build without Shazam](#build-without-shazam).

| Who | Gets what, and when |
|---|---|
| Shazam (Apple) | With each request: the fingerprint, how long the sound is, your IP address and the time, the name and version of Rizzy Deck, and two random numbers that are new for each recognition. Never the recording, your location, or the name of the app that plays |
| The server of the cover | Your IP address, the name and version of Rizzy Deck, and which cover it is, if the song has one. The address comes from Shazam's answer. Covers are kept, so a song in the history seldom needs a second request |
| A music provider | Nothing until you open a song there. Then your browser goes to a search for artist and title, or to the page of the song at Apple Music |
| Your desktop | Title, artist, album and year in a notification, if the window is closed and the page Songs is not in front. Many desktops keep a list of notifications |
| The files of Rizzy Deck | The history and its covers in the folder `songs` of the [data folder](#use): 500 songs at first, without any sound or fingerprint. "Keep a history" switches both off. A song that you remove, clear with "Clear History…" or that no longer fits in takes its cover along, unless another song has the same one. The times of the last requests are kept there as well |
| The log | Neither songs nor fingerprints |

**What I hear is everything that plays**, also a call: its sound is part of the fingerprint. To leave it out, choose
another source under "Listen to". A microphone always works; a channel, a mix or, except on macOS, a single
application needs the mixer to be on.

- At most 30 requests an hour, and 10 seconds between two recognitions, also when a macro starts them. If Shazam wants
  fewer, the app waits as long as it is told to.
- If nothing plays, nothing is sent.
- Talking or the sounds of a game over the music probably make it harder to find; this was not tried.
- An own music provider is a name and an address with `{query}` for artist and title, or `{artist}` and `{title}`, such
  as `https://example.com/find?q={query}`.

## What it needs at run time

Everything here is optional except where it says so. A feature whose requirement is missing says so and the
rest keeps working.

### Linux

| For | Needed |
|---|---|
| Starting at all | the libraries of PipeWire, ALSA, xkbcommon (with its X11 part) and xcb, and a graphics driver with Vulkan or OpenGL |
| Virtual devices, moving applications | a running PipeWire with WirePlumber |
| Recognizing songs | an internet connection, and PipeWire or PulseAudio. Nothing to install |
| Capturing displays and windows on Wayland | an XDG desktop portal with screen casting |
| Recording, playing recordings, videos and sounds in the viewer, HEIC, AVIF and JPEG XL | `ffmpeg` 5.1 or later in the `PATH`. Opus needs a build with `libopus`, and MP3 one with `libmp3lame`, as the usual ones are |
| Making it the default for pictures, videos and sounds | `xdg-mime`, in the package `xdg-utils` |
| Virtual camera | the kernel module `v4l2loopback`, loaded with `exclusive_caps=1`. Without it, a PipeWire camera is used, which fewer programs see |
| Emojis in color | a font with them, such as Noto Color Emoji (`noto-fonts-emoji`). What no font has is left out |
| Simulated keys and mouse, pasting an emoji or an entry of the clipboard history | write access to `/dev/uinput` |
| Global shortcuts on Wayland | an XDG desktop portal with global shortcuts, such as that of KDE Plasma |
| Keeping the mouse from games in radial menus | the group `input` |
| Fixing what you just typed | KDE Plasma, the group `input`, and write access to `/dev/uinput` |
| Copying text from the screen | `tesseract`, with the data of every language to read; see [below](#text-on-the-screen). QR codes and barcodes need nothing |
| Selecting a part of the screen on Wayland, except on KDE Plasma 6.8 or later | an XDG desktop portal with screenshots |

Access to `/dev/uinput` for whoever sits at the computer:

```sh
echo 'KERNEL=="uinput", SUBSYSTEM=="misc", OPTIONS+="static_node=uinput", TAG+="uaccess"' |
  sudo tee /etc/udev/rules.d/60-rizzy-deck-uinput.rules
sudo udevadm control --reload
sudo udevadm trigger --action=add /dev/uinput
```

The group `input`, for radial menus and for fixing what you just typed. Log out and in again afterwards. Every
program you run can then read your keyboard:

```sh
sudo usermod -aG input $USER
```

To leave it again, which also needs you to log out and in:

```sh
sudo gpasswd -d $USER input
```

#### Text on the screen

Text is read by [Tesseract](https://github.com/tesseract-ocr/tesseract), a free program that runs on your computer.
Windows and macOS can also read text themselves; see [Windows](#windows) and [macOS](#macos).
Each language needs its data. For English and Ukrainian:

| | |
|---|---|
| Arch | `sudo pacman -S --needed tesseract tesseract-data-eng tesseract-data-ukr` |
| Debian, Ubuntu | `sudo apt install tesseract-ocr tesseract-ocr-eng tesseract-ocr-ukr` |
| Fedora | `sudo dnf install tesseract tesseract-langpack-eng tesseract-langpack-ukr` |
| openSUSE | `sudo zypper install tesseract-ocr tesseract-ocr-traineddata-eng tesseract-ocr-traineddata-ukr` |

The page Scan has the list of languages to read, says which are missing, and shows the command for your system. It
never runs the command itself. `scripts/setup.sh --optional` offers to install Tesseract with your languages.

Where Tesseract is installed, the page can also download the data of a language, after you say yes to a question
with its size. It comes from GitHub, from the [`tessdata_fast`](https://github.com/tesseract-ocr/tessdata_fast) files
of the makers of Tesseract (Apache License 2.0). GitHub sees which language you get. Each file is checked against a
size and a SHA-256 sum that are part of Rizzy Deck, and is kept in the folder `tessdata` in the data folder of Rizzy
Deck; to remove a language, delete its file there. Nothing in the system is changed.

### Windows

| For | Needed |
|---|---|
| Recording, playing recordings, videos and sounds in the viewer, HEIC, AVIF and JPEG XL | `ffmpeg` 5.1 or later in the `PATH` or beside the program: `winget install Gyan.FFmpeg` |
| Virtual microphone and channels | a virtual audio driver such as VB-CABLE or VoiceMeeter |
| Virtual camera | Windows 11 and the camera component, which the installer or "Register camera" in the recorder registers, or an installed OBS Studio |

Windows reads text in the languages whose packs with "Optical character recognition" are installed; the page Scan
shows the command for one that is missing. For all other languages, such as Ukrainian, it takes Tesseract, which has
an installer: `winget install --id tesseract-ocr.tesseract --exact --interactive`. Both work together.

Windows of programs that run as administrator ignore simulated input, unless Rizzy Deck runs as administrator
too.

### macOS

| For | Needed |
|---|---|
| Recording, playing recordings, videos and sounds in the viewer, HEIC, AVIF and JPEG XL | `ffmpeg` 5.1 or later: `brew install ffmpeg` |
| Virtual microphone | a virtual audio driver such as BlackHole |
| Applications on mixer channels, recording what the computer plays, recognizing songs from it | macOS 14.6 or later |
| Virtual camera | OBS Studio 30 or later, or an app that you signed with a paid Developer ID and a profile for the camera extension |

macOS reads text in many languages with nothing to install. For the others: `brew install tesseract tesseract-lang`.

macOS asks for these permissions: Screen Recording to capture displays and windows, System Audio Recording for
the sound of applications and for recognizing songs, Camera, Microphone, Accessibility for macros, radial menus
and pasting, and Input Monitoring for shortcuts with mouse buttons, media keys or a lone modifier and for
recording macros.

## Build

[Setup](#setup) does all of this with one script. By hand, you need Rust through [rustup](https://rustup.rs). `rust-toolchain.toml` picks the version (1.101).

A release build compiles several hundred crates and takes several minutes. The program is about 140 MB.

### Build on Linux

You need a C and C++ compiler, `pkg-config`, clang with libclang, and the development files of PipeWire, ALSA,
xkbcommon with its X11 part, xcb and fontconfig. Python 3.8 or later collects the
[notices about the software in the program](#license) for a package; the program itself builds without it.

```sh
# Arch
sudo pacman -S --needed base-devel clang pipewire alsa-lib libxkbcommon libxkbcommon-x11 libxcb \
  fontconfig python
```

```sh
# Debian 13, Ubuntu 24.04 and later
sudo apt install build-essential pkg-config clang libclang-dev libpipewire-0.3-dev libasound2-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxcb1-dev libfontconfig-dev python3
```

The headers of PipeWire have to be 0.3.68 or later. Ubuntu 22.04 and Debian 12 have older ones:
`scripts/linux-build-deps.sh PREFIX` installs the packages and builds newer headers.

```sh
cargo run --release -p rizzy-deck
```

libclang generates the bindings of PipeWire and of QuickJS, which runs extensions in TypeScript. If it is not
in a standard place, set `LIBCLANG_PATH` to the folder that has `libclang.so`.

To install the program for your user, with an entry in the application menu and an icon:

```sh
cargo build --release -p rizzy-deck
scripts/make-notices.py "${CARGO_TARGET_DIR:-target}/release/licenses"
packaging/linux/install.sh
```

It installs into `~/.local`; `PREFIX` changes that, and `--uninstall` removes it again. For a package, set
`DESTDIR` too.

### Build on Windows

The workflow **Build** does this on GitHub's machines (see [Downloads and CI](#downloads-and-ci)). There the
program was built and started with `--version`; nobody has used it on Windows yet.

1. Install the Visual Studio Build Tools with the C++ workload, and LLVM for libclang
   (`winget install LLVM.LLVM`). Set `LIBCLANG_PATH` to `C:\Program Files\LLVM\bin`. Install Python 3.8 or later
   (`winget install Python.Python.3.13`), which collects the [notices](#license).
2. For the installer, install Inno Setup 6.3 or later (`winget install JRSoftware.InnoSetup`).
3. Run `packaging\windows\build.ps1` in PowerShell. It builds the program, the camera component for
   Windows 11 and an installer. `-SkipInstaller` leaves the last one out.

The installer is not signed, so Windows warns before it starts. The program alone comes from
`cargo build --release -p rizzy-deck`.

### Build on macOS

The workflow **Build** does this on GitHub's machines, for Apple silicon and Intel (see
[Downloads and CI](#downloads-and-ci)). There the program was built and started with `--version`; nobody has
used it on a Mac yet. You need the command line tools of Apple (`xcode-select --install`), or Xcode should the
build ask for the Metal compiler. GitHub's machines have Xcode, so the tools alone were not tried:

```sh
scripts/bundle-macos.sh
```

The script builds `Rizzy Deck.app`, by default in `~/.cache/rizzy-deck/target/bundle`, and signs it for this Mac
only. [docs/macos.md](docs/macos.md#signing) describes signing with a certificate, which keeps the permissions
from one build to the next, and what a camera of its own needs. The bare program from `cargo run` works for
trying things, but has no notifications and no login item under its name.

### Build without libclang

`cargo build --release -p rizzy-deck --no-default-features` leaves out extensions in TypeScript, recognizing
songs through Shazam and, on Linux, capturing the screen on Wayland, which needs PipeWire's files. With
`--features tsx,shazam` added, extensions and songs stay.

### Build without Shazam

The feature `shazam` is on by default. This leaves it out and keeps the rest:

```sh
cargo build --release -p rizzy-deck --no-default-features --features tsx,pipewire
```

Such a program has no code that can ask Shazam, and neither the commands nor the page Songs. Of its settings, only
the list of music providers stays. The files under Downloads and CI have Shazam in them, and it stays unused there
until you allow it.

## Downloads and CI

The workflow **Build** makes the files below. Start it on GitHub under Actions, Build, Run workflow, where you
choose the systems, or with `gh workflow run build.yml`. It first runs the [tests](#tests-on-github) on the chosen
systems and builds only if they pass; the form can leave them out. The run lists its files with their sizes and
SHA-256, and keeps them for download at the bottom of its page, each in a zip of GitHub's. A pushed tag starts it
too: see [Making a release](#making-a-release).

The names start with `rizzy-deck-<version>-<commit>`:

| File | What it is |
|---|---|
| `-linux-x86_64.tar.gz` | The program with `install.sh` and a README of what it needs. For glibc 2.35 or later: Ubuntu 22.04, Debian 12, Fedora 36 |
| `-linux-x86_64.AppImage` | The same program in one file. Make it executable and start it; without FUSE, add `--appimage-extract-and-run`. PipeWire, ALSA, xcb and the graphics driver come from your system |
| `-macos-arm64.zip`, `-macos-x86_64.zip` | `Rizzy Deck.app` for Apple silicon and for Intel, macOS 14.2 or later |
| `-windows-x64-setup.exe` | The installer, which also registers the virtual camera on Windows 11 |
| `-windows-x64.zip` | The program and the camera component without an installer |

To install a download on Linux:

- The unpacked `tar.gz` has its own `install.sh`, which needs nothing else.
- From a clone of this repository, `scripts/setup.sh --binary FILE` installs the program of the unpacked `tar.gz`
  or the AppImage, with the packages it needs, and offers the optional steps of [Setup](#setup). It first starts
  the file with `--version`, for which an AppImage needs FUSE. It refuses Ubuntu 22.04 as too old: use
  `install.sh` there.
- `scripts/make-desktop-entry.sh --binary FILE` leaves the program or the AppImage where it is and only adds it
  to the application menu. Where you never chose a program for pictures, videos or sounds, your desktop may take
  Rizzy Deck for them; the script then names the commands that bring the old one back. Until then file managers do not know an AppImage, so it is not under "Open with" either;
  `./rizzy-deck.AppImage photo.jpg` works at once.

ffmpeg is in none of them: it is large, has a license of its own, and the program finds the one you install.

**Nothing is signed.** Linux does not mind. Windows says "Windows protected your PC": choose More info, Run
anyway; with Smart App Control on, it refuses. macOS refuses the first start: move the app into
Applications, try to open it, then choose Open Anyway in System Settings under Privacy & Security. It also asks
for every permission again after each new build. `scripts/build-appimage.sh` and `scripts/build-tarball.sh` make
the Linux files on your own computer.

### Making a release

1. Set `version` in the root `Cargo.toml`, let cargo update `Cargo.lock` (`cargo check`), and bring both to `main`.
2. Push a tag with that version: `git tag v0.1.0 && git push origin v0.1.0`. For a trial, `v0.1.0-rc1` is accepted
   with the version 0.1.0, too. A tag with another version stops at once.
3. Wait for the run of **Build** on the Actions page. It tests on all three systems, builds all files, and puts them
   with `SHA256SUMS` into a **draft** release that only people with write access see. If a test or a build fails,
   there is no draft. After a failure that was not the fault of the code, choose Re-run failed jobs.
4. Open the draft under Releases, write what changed above the notes on unsigned files, try the files, and press
   Publish release. For a trial, tick "Set as a pre-release" first.

Nothing is published by itself. The run for a tag was not tried yet.

## Use

The first start shows a short welcome. After that the program stays in the tray. The palette opens with
Ctrl+Alt+Space on Linux, Alt+Space on Windows and Option+Space on macOS; the shortcut can be changed under
Shortcuts.

Some keys do something in the windows of the program itself, such as F2 to rename. Your shortcuts go first:
while one of them has the same keys, those do nothing else in any window, and menus and lists of keys leave
them out. Below the shortcut it says what it replaces ("Replaces Rename in this app."). Remove the shortcut or
choose other keys to get it back.

A second start talks to the running one:

```sh
rizzy-deck toggle-palette
rizzy-deck settings appearance.accent
rizzy-deck open photo.jpg
rizzy-deck --help
```

| | Linux | Windows | macOS |
|---|---|---|---|
| Settings | `~/.config/rizzy-deck` | `%APPDATA%\rizzy-deck` | `~/Library/Application Support/rizzy-deck` |
| Macros, radial menus, sounds, scenes, clipboard history, recent emojis, recognized songs | `~/.local/share/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\data` | `~/Library/Application Support/rizzy-deck/data` |
| Log | `~/.local/state/rizzy-deck` | `%LOCALAPPDATA%\rizzy-deck\state` | `~/Library/Application Support/rizzy-deck/state` |

`RIZZY_DECK_HOME` puts all of them below another folder, as a separate instance. On Wayland such an instance
has no global shortcuts, because the desktop keeps one list of them for the usual one. With
`RIZZY_DECK_NO_INPUT_DEVICES=1` the program creates no virtual keyboard or mouse, reads no input device and
installs no input hook. Without it, Linux sees a virtual keyboard once the program first presses a key, and a
virtual mouse or pointer only once a macro clicks, scrolls or moves the pointer.

## Extensions

An extension is a folder with a `manifest.json` and a component in TSX or JavaScript. It can add commands, rows
in the palette, pages and panels. It runs in a sandbox and reaches only what its manifest declares and you
approve. Install one from its folder on the Extensions page.

[extensions/examples/color-tools-tsx](extensions/examples/color-tools-tsx) is a complete example, and
[extensions/types/deck-ui.d.ts](extensions/types/deck-ui.d.ts) has the types of the components.

## Data of others

The emoji picker has names, keywords and shortcodes from [Unicode](https://www.unicode.org) and its CLDR, and
from [gemoji](https://github.com/github/gemoji), [emojibase](https://emojibase.dev),
[emoji-data](https://github.com/iamcal/emoji-data) and [emojilib](https://github.com/muan/emojilib). Their
licenses are in [crates/deck-emoji/data](crates/deck-emoji/data), and the packages install them with the program.

Money is converted with rates that are downloaded when a conversion needs them, once you have switched that on in
the settings under "Currency conversion". Whole tables are asked for, without a key or an account, so what you
convert stays on your computer; a source only learns, as any website does, that somebody at your address asked, and
that Rizzy Deck did, which is the name that a request carries.
Exchange rates are fetched about twice a day, and prices of crypto currencies at most every 15 minutes.

- Exchange rates: [Frankfurter (frankfurter.dev)](https://frankfurter.dev).
- When that fails, [Rates By Exchange Rate API](https://www.exchangerate-api.com), or else the reference rates of
  the [European Central Bank](https://www.ecb.europa.eu/stats/policy_and_exchange_rates/euro_reference_exchange_rates/html/index.en.html).
- Prices of crypto currencies: Data provided by [CoinLore](https://www.coinlore.com/).

These are reference and market rates, not what a bank or an exchange gives you. Every result says how old its
rate is.

Songs are recognized by Shazam, and covers come from the address in its answer, once you have allowed it.
[Recognizing songs](#recognizing-songs) has who gets what.

Which language a text is in comes from the frequencies of words and letters in the sentences of
[Tatoeba](https://tatoeba.org) (CC BY 2.0 FR), and the names and languages of keyboard layouts from
[xkeyboard-config](https://www.freedesktop.org/wiki/Software/XKeyboardConfig/). Their licenses are in
[crates/deck-layout/data](crates/deck-layout/data), and the packages install them, too.

## Credits and notices

Song recognition is in [crates/deck-songs](crates/deck-songs). Settings > Songs shows this notice in
short, and opens the folder with the full one.

- It uses the service of Shazam. Rizzy Deck is not affiliated with or endorsed by Shazam or Apple. Shazam is a
  trademark of Apple Inc.
- The code is this project's own. The description of the method that it was written from was made from:
  - "An Industrial-Strength Audio Search Algorithm" by Avery Li-Chun Wang (2003)
  - [shazam-for-real](https://github.com/AlekseyMartynov/shazam-for-real) by AlekseyMartynov (ISC license)
  - [shazamio-core](https://github.com/shazamio/shazamio-core) and
    [ShazamIO](https://github.com/shazamio/ShazamIO) (MIT license)

The full notice, with what was taken from each, is
[crates/deck-songs/data/NOTICE.txt](crates/deck-songs/data/NOTICE.txt), and `songs-notice.txt` in the packages.

The marks of Shazam and the music providers are drawings of [Simple Icons](https://simpleicons.org) (CC0 1.0). The
names and marks belong to their owners, and Rizzy Deck is not affiliated with any of them. See
[crates/deck-app/assets/marks/NOTICE.txt](crates/deck-app/assets/marks/NOTICE.txt), which is `song-marks.txt` in the
packages.

## License

Rizzy Deck is under the [MIT license](LICENSE). The program also contains about 700 Rust crates, Rust's standard
library and some data, whose licenses ask for their notices to come along. Every package has them in a folder
`licenses`:

| Package | Folder |
|---|---|
| Linux, `tar.gz` | `licenses`; `install.sh` puts it into `~/.local/share/licenses/rizzy-deck` |
| AppImage | `usr/share/licenses/rizzy-deck` inside; `--appimage-extract` unpacks it |
| macOS | `Rizzy Deck.app/Contents/Resources/licenses` |
| Windows | `licenses` beside `rizzy-deck.exe` |

`third-party.txt` in it names every crate with its version, source and license text. `scripts/make-notices.py`
makes it from `Cargo.lock` for each build, with Python 3.8 or later, cargo and nothing else. It is not in the
repository, because it is another one for each system and version of Rust, and would be out of date after each
change of `Cargo.lock`. The build scripts, `scripts/setup.sh`, `scripts/setup.ps1` and the workflow run it.
`scripts/build-tarball.sh` and `scripts/build-appimage.sh` do not: they stop at notices of another `Cargo.lock`.

It fails when a crate has a license that is not on the list at its top, which has those that ask for a notice at
most: MIT, Apache-2.0, BSD, ISC, Zlib and the like. `scripts/make-notices.py --check` only checks, for all
systems. Licenses that ask for more are allowed for single crates, and these are in the program:

- **MPL-2.0:** the crates of [Symphonia](https://github.com/pdeljanov/Symphonia), and
  [symphonia-opus](https://github.com/jiztastamablastamarang/symphonia-opus) by Yevhen Bilyk, which decode sounds
  for the soundboard, and `option-ext`. The license covers their own files only. Whoever passes the program on
  has to say where their source is, as `third-party.txt` does, and has to publish changes to them.
- **LGPL-2.1-or-later, on Linux:** some descriptions of KDE's Wayland protocols in `wayland-protocols-plasma` and
  `wayland-protocols-misc`, and `crates/deck-input/protocols/fake-input.xml`. The names and numbers of messages
  are generated from them. `third-party.txt` has the license and the source.
- **LGPL-2.1, only in the AppImage:** libfuse, in the small program from the AppImage project that starts it. It is
  a program apart from Rizzy Deck. `appimage-runtime.txt` says where the source is.

## Development

The workspace is described in [CLAUDE.md](CLAUDE.md): what each crate does, and the rules for code. Each
crate's own documentation (`cargo doc -p <crate> --open`) has its design and what was tested on which system.

```sh
cargo test -p <crate>
cargo clippy -p <crate> --all-targets -- -D warnings
```

`scripts/test-notices.py` tests the collecting of the notices with made-up crates, and `scripts/test-setup.sh` the
setup and install scripts with stand-ins. After a change of the dependencies, run
`scripts/make-notices.py --check`: it stops at a [license](#license) that is not allowed yet.

On Linux, `scripts/check-macos.sh` type-checks the code for macOS, and `cargo check --target
x86_64-pc-windows-gnu` that for Windows.

### Tests on GitHub

Pushing a branch starts no workflow. **Tests** runs when you start it on the Actions page or with
`gh workflow run tests.yml`, and as the first part of [Build](#downloads-and-ci):

| Where | What |
|---|---|
| Ubuntu 24.04 | The format, the licenses of all dependencies, `scripts/test-notices.py`, `scripts/check-paths.sh`, `scripts/test-setup.sh` |
| Ubuntu 24.04, macOS 15 on Apple silicon, Windows Server 2022 | Clippy with warnings as errors, and `cargo test --workspace` |

macOS on Intel is built but not tested. Nor is anything tested there that needs a device, a display, input or the
network, as said below.

Tests that need a device, a display or the network are marked `#[ignore]`. **Some of them create a virtual
keyboard and mouse and use them**, which types and clicks in whatever has the focus. Read the reason in the
`#[ignore]` before you run one.
