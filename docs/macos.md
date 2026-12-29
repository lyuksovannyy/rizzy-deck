# macOS

**Nobody has used this on a Mac yet.** `.github/workflows/build.yml` links, bundles and signs it ad hoc on
GitHub's Macs, for Apple silicon and Intel, and starts it with `--version`. The code was read against Apple's
headers. The window and every feature below are still to be tried.

The oldest supported version is **macOS 14.2**: the audio library (cpal) links to functions that are new
there, so macOS refuses to start the program on older ones. The sound of applications needs 14.6, which is
checked at run time.

## Building

`scripts/setup.sh` does everything on a Mac: Apple's command line tools, Rust, the build, the copy into
Applications, and offers ffmpeg, BlackHole, OBS Studio and the pages for the permissions.
[README.md](../README.md#setup) has its flags. The parts:

| What | How |
|---|---|
| Type check, on Linux or Windows | `scripts/check-macos.sh`, or `scripts/check-macos.sh clippy -p <crate>` |
| The application, on a Mac | `scripts/bundle-macos.sh`. The shaders are compiled at start (`runtime_shaders`), so the command line tools should do without Xcode: to be tried, as GitHub's Macs have Xcode. Their `python3` collects the notices of others into `Contents/Resources/licenses` |
| The application, on GitHub | The workflow `Build`, under Actions, Build, Run workflow; also for pushed version tags. See [README.md](../README.md#downloads-and-ci) |
| Tests | The workflow `Tests` on GitHub, on Apple silicon. `Build` runs it first; alone, start it under Actions, Tests, Run workflow |

The type check uses stand-ins for the C compiler that make empty files, in a target directory of its own.
Never link from a directory that was used that way: `cargo clean --target aarch64-apple-darwin` first.

### Signing

macOS ties permissions to the signature. `scripts/bundle-macos.sh` explains its variables at the top:

- Without any, the app is signed "ad hoc". It runs, but asks for every permission again after each build.
- `SIGN_IDENTITY` with any lasting certificate, also a free one from Xcode, keeps the permissions.
- A Developer ID and `NOTARY_PROFILE` are needed to give the app to others.
- `CAMERA_PROFILE` and `TEAM` add our own virtual camera. That needs a paid developer account, the
  entitlement `com.apple.developer.system-extension.install`, and the app in Applications.

The app does not run in the App Sandbox: keys in other applications, global shortcuts, starting programs and
the login item do not work inside of one. No entitlement for a JIT is set:
the QuickJS that runs `.tsx` extensions is a fork with a JIT, but the crate that makes machine code
(`quickjs-jit-runtime`) is not linked. Should it ever be, the hardened runtime ends the program unless
`com.apple.security.cs.allow-jit` is added to `packaging/macos/entitlements*.plist`.

## Permissions

macOS asks when a feature is used for the first time. Where it was refused, the application says so, with
a button that opens the right page of System Settings.

"At once" means that whatever waited for the permission goes on by itself, within about a second: also an
application whose move to a mixer channel was refused before.

| Permission | For | Applies |
|---|---|---|
| Microphone | The mixer, the recorder, virtual inputs such as BlackHole, recognizing a song from a microphone | at once |
| Camera | Camera sources in scenes; scanning a code with the camera | at once |
| Screen & System Audio Recording | Screens and windows in scenes | after a restart |
| System Audio Recording Only | Applications on mixer channels, system sound, recognizing songs from what you hear | at once |
| Accessibility | Macros and everything that presses keys; titles of windows; fixing what you just typed | at once |
| Input Monitoring | Shortcuts with mouse buttons, media keys or a lone modifier; recording macros; on some systems fixing what you just typed | after a restart |

macOS has no question for each screen or window. "Not shared" in the recorder means one of two things here: a
permission from the table is missing, with the button for its settings or "Try again" beside it, or you chose
"Stop Sharing" in the menu bar. The second stays so until you press "Ask again", which opens the source without
a question; a window counts as another one after a restart. To try on a Mac: stop sharing a display from the
menu bar, see that nothing opens it again, also after a restart, and that "Ask again" does.

## Features

| Feature | What it needs | To try on a Mac |
|---|---|---|
| Palette, calculator, web search, settings | Nothing | Icons of applications; Command-Q, Command-W, copy and paste through the menus |
| AI, HTTP and command line tools | Nothing | Tools installed with Homebrew or npm are found when started from the Finder |
| Shortcuts with ordinary keys | Nothing (`RegisterEventHotKey`) | Press and release while another application has the focus |
| Shortcuts with keys that the app uses itself | Nothing | With Command-Q on a macro, the app does not quit, with a window in front and without one: the menu bar has the same keys |
| Shortcuts that also work with Control, Shift, Option or Command held | Nothing; one `RegisterEventHotKey` for each combination | A macro on F13 with the option on runs with each mix of the four, and the application in front keeps getting them. As While held: press Control while F13 is down, let go of F13, and the macro ends; the same with Control let go of first. Whether Carbon reports the release after a modifier has changed is not known. Combinations with only Option may be refused before macOS 15.2: the shortcut then names them. Whether Carbon refuses what macOS uses itself, such as Command+F1 and Command+F3, or registers it and never reports it, is not known; Command+F5 and Option+Command+F5 (VoiceOver and the accessibility panel) are left out |
| Other shortcuts | Input Monitoring | A mouse button, a media key, a lone modifier |
| Emoji picker | Accessibility to paste, else it copies | Control+Command+. over another application; Command-V arrives there and what was on the clipboard is as before; no emoji is missing or in pieces |
| Macros | Accessibility | Typing text; a macro's own keys do not set off shortcuts |
| Macros that press the key of a shortcut | Accessibility | A macro on F13 that presses F13 runs once, and the application in front gets F13, the first time and afterwards; the same as Toggle and While held, and the hold goes on until F13 is let go. After that F13 pressed by hand runs the macro and does not reach the application. What happens in a password field. Without Accessibility nothing loops. Open questions: whether Carbon reports events that the app posts itself, and whether the event tap comes before Carbon |
| Clipboard history | Nothing for recording; Accessibility for pasting into another application | A copied text, picture and file from the Finder each appear once, within half a second; a password from a password manager is a row of dots that Show reveals, and is gone after a restart; an entry goes back with its formatting; Shift+Cmd+V opens the list and Enter pastes into the application that was in front. Newer versions of macOS may ask before a program reads the clipboard |
| Closing the windows above the others when the screen locks | Nothing | Not run. Control-Command-Q with the palette, the clipboard history, the song window and a radial menu open: they are gone after unlocking, the main window is not. The notification of macOS behind it (`com.apple.screenIsLocked`) is not documented; the log says "the lock screen is told by the notification of macOS" at the start |
| Fix Keyboard Layout | Accessibility, for the copy and paste shortcuts | The list of the input sources and what their keys give, with "Your layouts" under Settings, Keyboard layout fixing; `ghbdtn vbh` selected in TextEdit becomes `привет мир`, the input source is Russian and the clipboard as before; the other way round, with Russian active; a dead key; Caps Lock text; Chinese and Japanese input methods are left out; nothing is pressed in Terminal and iTerm2; with two windows of one application, going to the other one in the middle of a fix changes nothing there: macOS gives no id of a window, so the title has to do; nothing happens in an application in full screen, also on a display with a notch, and in a game with a window as large as the display, but it does in a zoomed window; whether the layout switches in the application in front and in the menu bar |
| Fixing what you just typed, off until it is switched on in the settings | Accessibility, maybe Input Monitoring | See [below](#fixing-what-you-just-typed) |
| Copying text and scanning codes from the screen | Screen Recording, which works only after the app was started again | Written, not run. The picture is of the display with the pointer, also with a second display left of or above the first and with different scales; the area picker lies over that display; our own windows and the pointer are not in it; the part that was chosen is the part that is read. Without the permission both commands say what is missing. Tesseract from Homebrew is found when the app is started from the Finder. A picture copied with Control+Shift+Command+4, one from the clipboard history, and a file dropped on the page. The download of a language |
| The text recognition of macOS (Vision) | Nothing | Written, not run: only its types were checked. Without Tesseract, a text is read with no language chosen, and then with English, with Ukrainian and with a language that Vision does not have, for which the page Scan shows the command for Tesseract. The page names macOS as what reads. With one language that only Tesseract has and one that both have, Tesseract reads both; with one that only each has, both read and no line is there twice. The underlined words are doubtful ones, and are where they should be. Escape ends the reading of a large picture at once. `cargo test -p deck-vision -- --ignored the_system_has` |
| Scanning a code with the camera | Camera | Written, not run. The first time macOS asks; the window closes when the question takes the focus, and the command works after the answer. The picture is a mirror; a code opens the result and the light of the camera goes off, as it does on Escape and on a click elsewhere. A refusal says where to allow it. With two cameras, one of them an iPhone, Command+L chooses, and the choice stays until the application quits. Our own virtual camera is not in the list |
| Mixer, effects, voice changer | Microphone | Devices that come and go |
| Sliders with Control or Command and the wheel | Nothing | One click of a mouse wheel is one step, and with Shift a tenth, whichever way the system turns the wheel then; two fingers on a trackpad go by the way, and a slider stops when they are lifted. With Control and the wheel as the zoom of the screen (System Settings > Accessibility > Zoom), Command still works |
| Applications on channels | macOS 14.6, System Audio Recording | One application moves and is silent on its old output; it comes back when the mixer stops; refuse the question, see the problem in the list, then allow it and the application moves |
| Rules for a launcher and its games ("Application and what it starts" in a rule on the page App Router) | As above | A game of Steam moves with a rule for "Steam", from the main library and from one on another drive. Whether a game has Steam above it, or `launchd` because Launch Services has started it: then only its folder tells. A Java game in a Java of the system is not found |
| Default rules: launchers, browsers, music and calls go to their channels | As above. A new installation has them on, so the question for System Audio Recording may come with the first sound of a browser | Each application of the list that is installed: its tile says "Default, plays". The list is `crates/deck-routing/data/default-rules.toml`; its bundle ids were looked up, not seen. Safari and Apple Music are not in it yet |
| System sound as a source | macOS 14.6, System Audio Recording | Levels in the mixer; nothing of our own is in it. A new recording has it as the track "Desktop Audio" beside the stream mix; an application on a mixer channel is then expected on both, see below |
| Recognizing songs | macOS 14.6 and System Audio Recording for "What I hear"; Microphone for a microphone. An internet connection | See [below](#recognizing-songs) |
| Routes to an output | macOS 14.6, System Audio Recording for an application as the source | An application is heard on two outputs; with "Keep it audible" off only on the second; its sound is back to normal when the route is off or the deck quits |
| Routes to a microphone | A virtual device such as BlackHole that nothing else uses (BlackHole 2ch and 16ch are two) | The other application hears the source after the device is chosen as its microphone. macOS has no way to choose the microphone of another application, so the route offers only a virtual microphone |
| The strip App Router in the Mixer: one level and mute for all routes | As for the routes | Its fader changes a route while it plays, without steps; its meter moves with the route; muted, and after a new start of the deck, no route is heard until the strip is unmuted |
| The effects of that strip | As for the routes | A delay is heard on every route and not where the application plays by itself; switched on and off without a gap; an echo ends when the strip is muted; the microphone that an application keeps besides has none |
| Voice changer on other channels: the page Voice Changer, the button and Shift+V on a strip | As for the applications on that channel | A game on its channel sounds changed, and as before once the switch is off, without a click; the soundboard changes for you and for calls; Command+Shift+V and Option+Shift+V do nothing on a strip |
| Voice changer and soundboard as a microphone | [BlackHole](https://existential.audio/blackhole/) or another virtual device | Discord hears it |
| Being the system microphone | The same virtual device | With the mixer on, it is the input in System Settings > Sound; an application on the default input hears the soundboard; an input chosen there is recorded by the mixer and the virtual device is the default again; the real one is back after quitting, and after a kill and a new start. Muted with the shortcut of Rizzy Deck, the voice is gone and a sound is still heard; with the virtual device muted both are gone, and the Soundboard page says so |
| Recording | ffmpeg (`brew install ffmpeg`), Screen Recording | VideoToolbox encoders; cameras; separate files |
| Playing recordings | ffmpeg | Pictures and sound together, also over Bluetooth; F fills the screen and Esc leaves it, also after the green button of the window; deleting a recording that is open |
| Videos, sounds and HEIC photos in the viewer | ffmpeg | A photo and a video of an iPhone are upright, also the ones filmed in HDR; a video pauses when its window goes to the Dock, and a sound goes on; without ffmpeg the viewer shows the command for Homebrew, and "Try Again" finds it afterwards |
| The viewer alone | Nothing | With the deck closed, `rizzy-deck open photo.jpg` in a terminal shows only the photo: no icon in the menu bar, no question for a permission, no virtual device. Closing it ends the program. "Open Rizzy Deck" in its menu, or a click on the Dock icon, starts the rest |
| Opening files from the Finder | The app in Applications, once started. The types are in `CFBundleDocumentTypes` of `packaging/macos/Info.plist` | "Open With" lists Rizzy Deck for a photo, an MKV and an MP3, and a double click still opens what it did before. With the deck closed it shows only the viewer, without the main window and the icon in the menu bar: macOS sends the files in an event, for which a start waits 150 ms (`FILES_PATIENCE` in `crates/deck-app/src/app.rs`). If the main window comes as well, that is too short. Several files are one window; with the deck running, too. After "Change All…" in Get Info a double click opens it |
| Deleting and renaming in the viewer | Nothing | Delete puts a photo into the trash of its drive, also on a USB stick, and Cmd+Z brings it back; macOS may ask first whether the app may look into the trash (`crates/deck-media/src/trash/macos.rs`), and if it refuses, the note says that the file is still there. On a network drive without a trash the viewer asks |
| Editing pictures in the viewer | Nothing; ffmpeg for HEIC | Cmd+S saves "photo v2.jpg" beside the photo, with the same permissions; "Replace" puts the old one into the trash, and Cmd+Z brings it back. Between the two there is a moment without a file with that name, as macOS moves it. The version of a HEIC photo is a JPEG |
| Editing videos and sounds in the viewer | ffmpeg | A trimmed video of an iPhone is upright, one file with its sound, and QuickTime Player plays the MP4; "Replace" on an MP3 keeps its title and cover in Music; the save goes on when the window is closed |
| Editing GIFs in the viewer | ffmpeg | A trimmed GIF with a transparent background still has it in Safari and Preview, and moves as fast as before |
| Recent files, and dropping files | Nothing | Files dropped from Finder on the main window open in the viewer, but not on the pages Soundboard and Scan; the page Media lists what was opened, and "Show in Folder" selects it in Finder |
| Trimming recordings | ffmpeg | Dragging both ends, Cmd+S, Cmd+Shift+S with the folder dialog; saving in place while the recording is open; Cmd+Q with unsaved changes asks |
| Texts on recordings | ffmpeg | T adds a text; dragging it, its corners and its bar on the timeline; Cmd+D copies it; a font of the Mac chosen in the list looks the same in the player and in the saved file |
| Effects on recordings | ffmpeg | Moving the sliders under Effects while it plays; "Reduce noise" on a microphone; a saved file against the player, in picture and sound |
| Virtual camera | Our signed camera extension, or OBS Studio 30 with its camera allowed once | The picture in Zoom, FaceTime and a browser; the placeholder while nothing is sent; after an update with a new version, the extension is replaced and the camera comes back by itself |
| Extensions | Nothing | `.tsx` extensions in a signed app, see above |
| Launch at login, tray, notifications | The app bundle | The login item shows as Rizzy Deck |

### Sound of the computer in a recording

"Desktop Audio" and the input "System sound" have everything that other applications play. The tap leaves out
only this program, so an application on a mixer channel is on the desktop track and in the stream mix. They
are separate tracks of the file, but the video has both. Whoever wants the application once does one of
these:

- Remove the track "Desktop Audio" on the Recorder page. The stream mix then has only what is on channels.
- Take the desktop through the mixer: add "System sound" as a channel, mute the channel of the application in
  the stream mix, **and** remove the track "Desktop Audio" on the Recorder page. A recording that was set up
  before keeps that track until you remove it. The page warns while everything is in the video twice.

### Recognizing songs

"What I hear" is a tap of everything that other applications play, and the monitor mix of the mixer, as the tap leaves
out Rizzy Deck itself. The louder of the two is used, so a song on the soundboard is found as well while the mixer is
on. A single application cannot be chosen on macOS: put it on a mixer channel and choose that channel.

On macOS 14.2 to 14.5 "What I hear" does not work, and the window says to choose a microphone or a mixer channel.

To try on a Mac, with your own yes to the question, as each try asks Shazam:

- macOS asks for System Audio Recording at the first try, and for nothing before "Allow". Its question has the sentence
  about songs from `Info.plist`.
- After a no to macOS, the window says what is missing. "Open System Settings" opens the right page, and after the
  permission is given there, "Listen Again" works without a restart.
- A song in Music and one in a browser are found, with the mixer on and off, and with headphones over Bluetooth. A song
  on the soundboard is found with the mixer on.
- With nothing playing, it says so and sends nothing.
- From a microphone, with a song from a phone beside it.
- If another application comes to the front while it listens, the window stays above it, on every space, without the
  keyboard, and grows from the bar into the result. The list of sources opens below the bar.
- The window is dragged by anything but its buttons, also to another screen, opens there again, also after a restart,
  and stays on the screen when the bar grows at an edge. Option and the arrow keys move it, and a double click on its
  top puts it back to the middle.
- Command-C, Shift-Command-C and Command-K in the window; Command-F, Command-. and Command-Z on the page Songs.
- Opening a song in each music provider, and in the browser that is chosen in the settings.

### Fixing what you just typed

An event tap that only listens reads the keyboard while the option is on. It cannot change, delay or keep an event.
The README has what is kept and for how long, and the limits.

- **Permissions.** macOS asks for Accessibility when the option is switched on, not before. If the tap is refused all
  the same, the settings ask for Input Monitoring. If Rizzy Deck is not in that list, add it with "+", and start it
  again.
- **Password fields** turn on the secure keyboard entry of macOS, with which their keys come to nobody. Another app
  can leave it on by mistake. Then nothing is read, and the settings say "Paused: a password field, or an app that
  protects the keyboard". Quit the app that asked for a password last. Terminal has the menu item Secure Keyboard
  Entry, which does the same on purpose.
- **A tap that macOS stops.** macOS stops a tap that it finds too slow. It is started again at most three times in a
  minute. After that the settings say "Paused: macOS keeps stopping it", with "Check Again".
- A letter that is held makes it forget what was typed, as macOS may show the accents instead of repeating it.

To try on a Mac: `ghbdtn vbh` and the shortcut in TextEdit, Safari and Terminal, and again to take it back; with
Shift, Caps Lock and Option; which of the two permissions is asked for; that the settings say that it is paused in a
password field of Safari and in a password prompt of the system; that the log (with `RIZZY_DECK_LOG=debug`) has "Locked"
before the first key of the unlock password; that the palette, which leaves the other application in front, is not
read, and that "Fix Keyboard Layout" run from it fixes the text below; an application on the list and one in full
screen.
