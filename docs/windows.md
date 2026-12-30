# rizzy-deck on Windows

Windows 10 2004 or later, or Windows 11, on x64. Nobody has used it on Windows yet:
`.github/workflows/build.yml` builds the program and the installer there and starts the program with
`--version`, and `.github/workflows/windows.yml` runs the unit tests there. The second starts only by hand.

## What to install

`scripts\setup.ps1` installs the tools of the build, builds and installs the program, and offers most of the table
below. In PowerShell, from the folder of the repository:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1
```

`-DryRun` only prints the commands, and `-Installer` uses the installer. Without it the program goes to
`%LOCALAPPDATA%\Programs\rizzy-deck`, for which no administrator is needed, but where Windows 11 cannot load the
camera component from. [README.md](../README.md#setup) has the other flags.

The program looks for each of these when it is needed, and says what is missing. Nothing is needed to
start it.

| For | Install | Without it |
|---|---|---|
| Recording, instant replay | FFmpeg 5.1 or later: `winget install Gyan.FFmpeg` | The recorder shows its picture but does not record |
| Being the microphone of other programs, moving programs between channels | A virtual cable for each virtual device, such as [VB-CABLE](https://vb-audio.com/Cable/); see [Virtual cables](#virtual-cables) | The mixer hears microphones, the whole desktop and single programs, but other programs do not hear it |
| The virtual camera on Windows 11 | The camera component. The installer registers it; otherwise press "Register camera" in the recorder, under Output | No camera called Rizzy Deck Camera |
| The virtual camera on Windows 10 | [OBS Studio](https://obsproject.com/download), which need not run | No virtual camera |
| Cameras as sources, on the N editions only | The Media Feature Pack: Settings > System > Optional features | Displays and windows can be captured, cameras cannot |
| AI through a command-line tool | That tool, such as `claude` or `codex` | The HTTP providers work |

## Virtual cables

Windows lets no program create an audio device, so each virtual device of the deck needs a cable: a driver with an
output and an input, where what is played to the output comes out of the input. One is needed for the virtual
microphone, one for the stream output, one for each mixer channel that programs are moved into, and one for some
routes. App Router, Apps, lists the cables with what uses them, and says how many are missing. The microphone, the
stream output and routes take a free cable by themselves; for a channel, choose the output of one in the row of the
channel there. The deck downloads and installs none.

**Which.** These are found by themselves:

- [VB-CABLE](https://vb-audio.com/Cable/), which is one cable, its packs A+B and C+D with two each, and Hi-Fi Cable.
  Take the pack with the highest number, 46 or later (driver 3.5.2.0). The page also still offers pack 43 from 2015;
  with a driver before 3.5 the App Router suggests the current one. Remove the old driver with its own setup and
  restart before you install the new one.
- Virtual Audio Cable by Eugene Muzychenko, and the devices of Steam Remote Play.

**Another product.** Choose its output and its input under App Router, Apps, Virtual cables, and press "Mark as a
cable". The pair is then used like a known cable, for routes as well. What is played to the output has to come out
of the input by itself.

**VoiceMeeter** is recognized and not used by itself, as its devices carry sound only while it runs, and its own
settings decide what is heard where. When you have set it up so that its input arrives at its output, press "Use as a
cable" in the same list.

**Without conversion.** VB-CABLE passes sound unchanged when three rates are the same, and the mixer runs at 48000 Hz:

1. Settings > System > Sound > CABLE Input > Format: 2 channels, 48000 Hz.
2. The same for CABLE Output, in the list of inputs.
3. In the control panel of the cable (`VBCABLE_ControlPanel.exe`, in the unpacked archive and in the folder of its
   installation): Internal SR 48000 Hz. Run it as administrator, or the choice is lost with the next start.

The deck sees the first two and says when one of them is different, in the App Router and at the device in the
Mixer. It cannot see the third.

**Less delay.** The cable starts with a buffer of 7168 samples, which is about 149 ms at 48000 Hz. Its control panel
changes that at once, in the menu for the latency or by typing the value:

1. Let everything run that uses the cable, and look at the statistics there. Each counter is for blocks from its
   number of samples up to the next one: b256 counts those of 256 to 511. The cable needs three times the largest
   block, so take the last counter that goes up, and three times the number of the next one: 3 x 512 = 1536 samples
   if that is b256, and 3 x 1024 = 3072 if it is b512. If the last counter of all goes up, the blocks may be of any
   size: leave the buffer as it is.
2. Go down one step, for example to 4096 samples (85 ms), and talk and play something for some minutes, with a game
   or whatever else keeps the computer busy.
3. If all is well, go on with the next step, but not below what the first point says: 2048 samples are 43 ms, 1536
   are 32 ms.

A counter that turns red in the control panel means that the value is too low. That sounds like clicks, crackling or
short gaps, first while the computer is busy, or like nothing at all. Then go back up one step.
The Mixer counts such dropouts when it is the deck's end of the cable that runs dry: the device gets a mark, and "Device
details" in its menu has the numbers. Those in the program at the other end are only to be heard there.

## Sound of the computer

A new mixer has a "Desktop" channel. It records what programs play on any device, except for the deck
itself and programs that a macro of the deck started: Windows leaves out a process with all that it
started. The palette starts programs through Explorer, so those are heard.

The channel is in the stream mix, which a new recording takes. It is neither in the monitor mix, as you
hear it already, nor in the microphone mix, as the people in a call would hear themselves. **Do not send it
to the virtual microphone**, nor the whole call or the sound of a device.

A program, "The whole call" or the sound of a device that is added next to it starts muted in the stream
mix, which has it already. To give it a level or a file of its own, let the recorder take that channel, or
mute the Desktop channel and unmute the ones you want. The same goes for a program that was moved to a
channel with a virtual cable: it would be in the stream mix twice.

The recorder also offers the same sound as "Desktop Audio". Add it only without the Desktop channel, or while
that is muted in the stream mix. Otherwise everything is in the video twice, and the Recorder page warns of it.

## Routes

A route on the page App Router sends the sound of a program, a microphone or a device somewhere else. Windows has
no way to connect programs directly, so the deck records the source (process loopback for a program) and plays it
to the destination, which adds some tens of milliseconds, and only while the deck runs.

- To an output: works without a driver.
- Into the microphone of a program, or as a microphone of its own: needs a virtual cable that nothing else uses,
  as the deck plays into the cable and the other program records from it. The deck's own microphone takes one
  cable, so this needs a second one. The route says so when there is none.
- The microphone that a program keeps besides goes into the same cable, once, and the volume and the mute of a
  route are not for it. To try: mute a route into a call, and talk.
- The strip App Router in the Mixer has one level and mute for all routes. The deck applies them where it plays
  each route, so they work without a cable. To try: move that fader with a program on a second output, then mute
  it, start the deck again, and hear nothing until the strip is unmuted.
- The effects of that strip are for every route. The deck applies them between the volume of the route and the
  level of the strip, so they need nothing and add no delay but their own. The microphone that a program keeps
  besides has none of them. To try: add a delay with that program playing, hear the echo on the second output and
  not on the first, switch the effects off and on without a gap, and mute the strip while an echo sounds.

## Rules for applications

On the page App Router, view Apps, each device shows its rules. A rule moves the whole program, and needs an
installed cable for its channel. Windows does not tell the media role of a sound, and cannot send a program to
several devices by a rule: a rule that asks for that says so on its tile. To try: a rule for Steam and what it
starts, with a game; "Started by Steam" beside the game; the tile of the rule says that it plays.

A new installation has the default rules on: launchers and their games, browsers, music and calls go to their
channels, as far as those have a cable. They know a program by its file, such as `GalaxyClient.exe`. The list is
`crates/deck-routing/data/default-rules.toml`, and its names for Windows were looked up, not seen. To try: each
program of the list that is installed, and whether its tile says "Default, plays".

## The system microphone

Windows lets no program create an audio device, so the microphone of the deck is the output side of a cable.
With one set as the virtual microphone, the deck makes it the default input, for ordinary programs and for
calls (Windows has a default for each), and gives both back when the mixer stops. The interface for that,
`IPolicyConfig`, is not documented by Microsoft; where it does not answer, the Mixer says so, and you
choose the cable under Settings > System > Sound > Input.

A cable that is muted lets nothing through. So Rizzy Deck's own mute mutes the real microphone and leaves the
cable alone, and calls still hear sounds and routes. When Windows or a program mutes the cable, everything is
silent; the Soundboard page says so and has a button that unmutes it, and your voice with it while the cable
is the system microphone. The deck does not unmute the cable by itself: a key that switches the mute would
then never find it muted, and could not unmute the voice again.

## The installer

`packaging\windows\build.ps1` builds the program, its camera component and an installer, and says at its
top what it needs. The installer goes to `C:\Program Files`, because the camera service of Windows cannot
read the folders of a user.

It also lists the program under "Open with" for the files that the viewer shows (`associations.iss`; `setup.ps1`
writes the same for one user). That does not change what a double click opens: only the user can, in Settings >
Apps > Default apps.

## From a terminal

`rizzy-deck --help` and the commands print to the terminal they were typed in. The terminal does not wait
for them, as for every windowed program; `start /wait rizzy-deck --help` does.

## To try on a real Windows

`scripts\setup.ps1` first, on a Windows without any tools: nobody has run it. PowerShell 7 parsed it on
Linux, and its part for "Open with" ran there with a made-up registry; Windows PowerShell 5.1 has not seen it. Then a second time, which should change nothing, and `-Uninstall`.

One pass on Windows 10 and one on Windows 11, as unit tests cannot tell:

1. The installer, with and without the camera, and removing it again. Start the program on an N edition.
2. Shortcuts of each kind: registered ones, those with a mouse button or a single key, and hold-to-talk. The
   palette has the keyboard each time, also in front of a program that runs as administrator, where it may
   close at once but must not stay without the keyboard.
   One on F13 with "Also with Ctrl, Shift, Alt or Win held" runs with each mix of the four, also when one is
   pressed or let go of while F13 is held, and the program in front keeps getting them. Whether Alt+F13 opens the
   menu bar of a program, and letting go of Win after Win+F13 the Start menu, is to be seen. Win+F1 is Windows'
   own help: with the option on for F1, the shortcut has to name it as missing.
3. A macro that types the shortcut of another macro does not start it, and the program in front gets the keys. A
   macro on F13 that presses F13 runs once, as Toggle goes on until F13 is pressed again, and as While held goes
   on until F13 is let go, also when that happens on the lock screen. If the program does not get F13, Windows
   looks for shortcuts only after `SendInput` has returned, and the shortcut has to come back later. The on-screen keyboard and an input
   method type normally, and are not recorded as nonsense.
4. The Desktop channel, "Sound of" a device and of a program: silence between sounds, a program that quits
   and comes back, and another default device in the middle of it.
5. With VB-CABLE as the microphone in a Discord call and a new mixer, the others hear the user's microphone
   and the soundboard, and neither themselves nor a video that plays. The recording has all of it.
   A program moved to a channel with a second cable is heard once in the headphones, and once in the
   recording after the Desktop channel was muted.
   - Under App Router, Apps, the list of virtual cables has the right names, users (routes, too) and count, with one
     cable and with the A+B pack. Setting CABLE Output to 44100 Hz shows the advice within two seconds, there and in
     the Mixer, and setting it back takes it away. An old driver (pack 43) shows its version and the current pack;
     the current one shows nothing.
   - Another product, or VoiceMeeter, marked as a cable is the microphone, the stream output and the cable of a route.
   - The threads of the audio devices run with raised priority: in Process Explorer, `rizzy-deck.exe` > Threads, those
     have a priority above 15 while the mixer runs, and the log has no line "audio callbacks run without raised
     priority". With the computer busy, "Device details" counts no dropouts.
6. The system microphone: with the mixer on, Sound > Input shows the cable, for calls too, and Discord set to
   "Default" hears the soundboard. Another microphone picked there is recorded by the mixer within a second, and
   the cable is the default again. After quitting, and after ending the program in the Task Manager and starting
   it again with the switch off, the real microphone is back. Muted with Rizzy Deck's shortcut, the voice is
   gone and a sound is still heard; muted in Settings, both are gone and the Soundboard page offers "Unmute".
7. Routes, on the page App Router: a program to a second output, heard on both; the same with "Keep it audible"
   off, for which the program is moved to a spare cable. A program to the microphone of another one with
   VB-CABLE: the other program is moved to the cable's input, hears the first, and has its own microphone again
   when the route is off or the deck quits. Each route's meter, and what it says without a cable. The delay
   between the original and the copy, which should be some tens of milliseconds.
8. The camera in the Camera app, a browser and Discord; in the picker of a 32-bit program, too.
9. Capturing displays, windows and a camera, with two displays of the same model. Windows does not ask for each
   source, so "Not shared" in the recorder means that Settings > Privacy & security does not allow it: turn off
   the camera for desktop apps there, see that text, turn it on again and press "Try again".
10. The palette: icons of programs, starting a program, a file and a web page, and all of them in front.
11. The clipboard history: a text from a browser, a screenshot and files from the Explorer are each kept once and go
    back with their formats; a password copied from a password manager is a row of dots that Show reveals, is pasted
    right, and is neither in the history of Win+V nor in ours after a restart. Windows has Win+V for its own
    history, so the page either says that the keys are taken, or they open ours alone.
12. The emoji picker: Win+. opens ours and not the panel of Windows, or the page Emojis says that the keys are
    taken. A picked emoji arrives in the app that was in front, and what was on the clipboard is as before.
    Windows has no flags, so those show as letters.
13. A macro that runs a script (`.cmd`), a document and a shortcut, without a console window.
14. Ctrl and the wheel over a fader: one notch is one decibel, also after another number of lines, or "One screen
    at a time", was chosen for the wheel under Settings > Mouse, and with a touchpad. With Shift as well it is a
    tenth, also after the characters of a sideways turn were changed.
15. A rule for "Steam" with `with_children = true`, with a cable for the channel: a game started from Steam goes there,
    also when Steam is closed before the game plays its first sound, and also one in a second library on another
    drive. The same with the Epic Games Launcher and GOG Galaxy, whose names and folders were written from memory.
    While there is such a rule, a thread looks at the list of processes every two seconds: it should not show in
    the Task Manager.
16. Fix Keyboard Layout with a US and a Russian layout: `ghbdtn vbh` selected in the Notepad becomes `привет мир`,
    the layout switches and the clipboard is as before; the other way round; a dead key of a layout such as
    US International; nothing is pressed in the Windows Terminal, a console window and mintty, with or without a
    selection; a program that runs as administrator is told as such. Nothing happens in a game that has the
    display for itself, in one with a borderless window and in a browser after F11, within a second of the
    change; a maximized window, also with a taskbar that hides itself, and the desktop are not full screen.
17. "Copy Text from the Screen" and "Scan a QR Code on the Screen": the picture is of the display with the pointer,
    also with a second display left of or above the first and with different scales; the part that was chosen is the
    part that is read; there is no pointer in the picture, and no yellow frame stays. With Tesseract installed, the
    page Scan downloads a language and then reads it, also when the name of the user's folder has letters that are
    not ASCII. A picture copied with Win+Shift+S, one from the clipboard history, and a file dropped on the page.
    - The text recognition of Windows itself, of which only the types were checked: without Tesseract, a text is read
      with no language chosen and with English. The page Scan names Windows as what reads. For German without its
      pack it shows `Add-WindowsCapability` with the name of the pack; that command works in PowerShell as
      administrator, and "Check Again" then finds the language. For Ukrainian it shows how to get Tesseract. With
      English and German chosen, umlauts are right and no line is there twice; the same with English from Windows and
      Ukrainian from Tesseract. `cargo test -p deck-vision -- --ignored the_system_has`
    - "Scan a QR Code with the Camera": the picture is a mirror; a code opens the result and the light of the camera
      goes off, as it does on Escape and on a click elsewhere. A camera that another program uses says so, and one that
      the privacy settings of Windows forbid, too. With two cameras, Ctrl+L chooses. Our own virtual camera is not in
      the list.
18. Recognize Song, after your own yes to the question, as each try asks Shazam: a song in a browser with "What I
    hear", with the mixer on and off, and on headphones that are not the default output but play the monitor mix;
    one application, which Windows can copy from 10 2004 on; a microphone. With nothing playing it says so and sends
    nothing. The window stays above the others when another one is clicked, also above a game in a borderless window,
    does not take the keyboard back, and grows from the bar into the result without flicker. The list of sources opens
    below the bar. The window is dragged by anything but its buttons, also to a screen with another scale, opens there
    again, also after a restart, and stays on the screen when the bar grows at an edge. A double click on its top puts
    it back to the middle. "Recognize Song Without a Window" tells the result in a notification while a game is in front.
    Opening the song in each music provider.
19. Videos, sounds and HEIC photos in the viewer: a photo and a video of a phone are upright; a video pauses when its
    window is minimized, and a sound goes on; no console window flashes; without FFmpeg the viewer shows the command
    for it, and "Try Again" finds it afterwards. Files dropped from Explorer on the main window open in the viewer,
    but not on the pages Soundboard and Scan; the page Media lists what was opened, and "Show in Folder" selects it.
    With the deck closed, `rizzy-deck open photo.jpg` shows only the photo, without an icon in the notification area,
    and ends with its window; `rizzy-deck --minimized` beside it starts the rest.
    "Open with" lists Rizzy Deck with its icon for a photo, an MKV and an MP3, after the installer and after
    `setup.ps1`, and a double click still opens what it did before. Several selected files open in one window, in the
    order of their names. "Open Default Apps" in the settings, under Viewer, opens the page of Rizzy Deck on Windows
    11 and the page for all programs on Windows 10; from there it can be made the default. After removing it, it is
    gone from "Open with" and from Default apps, and the keys under `Software\Classes\RizzyDeck.Media` are, too.
20. Fixing what you just typed, after switching it on under Settings, Keyboard layout fixing; see
    [below](#fixing-what-you-just-typed).
21. The voice changer on other channels: with a game on a channel that has a cable, its switch on the page Voice
    Changer, the button on its strip and Shift+V change its sound, and give it back without a click. On the
    soundboard it changes what you hear and what a call hears.
22. Win+L with the palette open, with the clipboard history open, with a song that is being recognized and with a
    radial menu open: all of them are gone after unlocking, and the mouse is free. The main window is as it was. With
    the clipboard history open, Escape over a radial menu closes only the menu.

## Fixing what you just typed

There is nothing to set up. The keyboard is read through raw input, which is a copy of what the devices send:
there is no keyboard hook, so no key can be held back or come late. It is off until the user switches it on. The
README has what is kept and for how long, and the limits.

What is known not to work:

- The keys of programs that run as administrator do not come, and such a program takes no change of the layout.
- Password fields are recognized by their style or through UI Automation. An app that draws its own fields and
  tells neither is read. One that does not answer within a second is not read, and shows as "a password field, or
  an app that protects the keyboard".
- Tools that send keys of their own, such as AutoHotkey or the remapping of PowerToys, make it forget what was
  typed.
- In a console window the active layout may not be known. Then nothing is read there.

To try:

- `ghbdtn vbh` and the shortcut in the Notepad, a browser, Word and the Windows Terminal; the same again to take it
  back; with Shift, with Caps Lock on from before the start, and with AltGr.
- Whether pressing again works at all: Windows has to hand on the mark that the deck gives its own keys. If it does
  not, each press starts anew.
- The settings say "Paused: a password field…" in the password field of a browser, of the Windows settings and of
  a classic dialog, and "Paused: the screen is locked" is in the log (with `RIZZY_DECK_LOG=debug`) before the first
  key of the unlock password.
- Whether anything is read while the question of the user account control is shown.
- An app on the list, a full-screen game, and another window in the middle of a fix.
