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
| Being the microphone of other programs, moving programs between channels | [VB-CABLE](https://vb-audio.com/Cable/), one cable for each virtual device. The A+B and C+D packs add more | The mixer hears microphones, the whole desktop and single programs, but other programs do not hear it |
| The virtual camera on Windows 11 | The camera component. The installer registers it; otherwise press "Register camera" in the recorder, under Output | No camera called Rizzy Deck Camera |
| The virtual camera on Windows 10 | [OBS Studio](https://obsproject.com/download), which need not run | No virtual camera |
| Cameras as sources, on the N editions only | The Media Feature Pack: Settings > System > Optional features | Displays and windows can be captured, cameras cannot |
| AI through a command-line tool | That tool, such as `claude` or `codex` | The HTTP providers work |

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

## From a terminal

`rizzy-deck --help` and the commands print to the terminal they were typed in. The terminal does not wait
for them, as for every windowed program; `start /wait rizzy-deck --help` does.

## To try on a real Windows

`scripts\setup.ps1` first, on a Windows without any tools: nobody has run it, and it was not even parsed by
PowerShell. Then a second time, which should change nothing, and `-Uninstall`.

One pass on Windows 10 and one on Windows 11, as unit tests cannot tell:

1. The installer, with and without the camera, and removing it again. Start the program on an N edition.
2. Shortcuts of each kind: registered ones, those with a mouse button or a single key, and hold-to-talk. The
   palette has the keyboard each time, also in front of a program that runs as administrator, where it may
   close at once but must not stay without the keyboard.
   One on F13 with "Also with Ctrl, Shift or Alt held" runs with each mix of the three, also when one is pressed
   or let go of while F13 is held, and the program in front keeps getting them. Whether Alt+F13 opens the menu
   bar of a program is to be seen.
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
