# Roadmap

## Later

Not requirements for now. Nothing else in the app depends on them.

### Discord sources

Written in part. Voices, cameras and streams of a Discord call as sources in the mixer and the recorder,
through the Sunbird plugin in `sunbird-plugin/` and `crates/deck-sunbird*`.

- Switched off: the app shows nothing of it, does not look for the plugin, and is built without the plugin's
  native library. To work on it, stop the app and add this to `settings.toml` in the settings folder; it is
  not in Settings and counts from the next start:

  ```toml
  [experimental]
  discord = true
  ```

  A build with `RIZZY_DECK_BUNDLE_PLUGIN=1` includes the native library, so that the app can install the
  plugin. Without it, the app takes the library that lies next to the program, if there is one, and
  `sunbird-plugin/scripts/install.sh` builds and installs it alone. What the plugin does is in
  `sunbird-plugin/README.md`.
- State: the plugin, the protocol and the receiver exist for 64-bit Linux and are tested with a pretended
  call only. They have not been tried in a live call or installed into a real Sunbird.
- Still to do on Linux: a pass with a live call (who is in the call, who speaks, each voice, camera and
  stream as its own source, recording people apart, people who join late).
- Still to do on Windows and macOS: the taps for voices, cameras and streams. They need Discord's own
  binaries for those systems; today those systems only get who is in the call.
- Known limit: a person added as a mixer channel can be in a recording twice; the recorder warns about it.

### Rules for browser tabs

Not started. Rules in the App Router that send the sound of a browser tab to a channel by its site: a SoundCloud
tab to Music, for example, while a call in another tab of the same browser goes to Voice.

- Needs a browser extension that tells the app which tab plays which stream, for each family of browsers:
  - Blink: Chrome, Brave, Edge, Opera and Vivaldi
  - Gecko: Firefox
  - WebKit: Safari
- Without an extension, applications keep being sent to channels as they are now.
- Open questions: how an extension finds the stream that belongs to a tab, what to do where a browser gives the
  system the sound of several tabs as one stream, how the extensions reach the app, and how they are published
  and installed. The sites somebody has open are private: the app should learn only of tabs that play sound, and
  not write them to a log.

### Songs

Not started. Songs are recognized from what plays, through Shazam, and open in the browser. What may follow:

- **A song in a file or a recording**: recognize what plays at one place of a recording or of a sound file. It starts
  in the player, so it waits for the page Media.
- **Title and artist from the player itself**, before anything is recorded: over MPRIS on Linux and the media controls
  of Windows. If the player tells them, nothing has to be sent. Open questions: how good the names are that browsers
  give, and whether macOS lets an app ask.
- **Opening in the Spotify app** instead of the browser. Open question: whether the app that is registered for
  `spotify:` addresses really searches.
- **Exporting the history**, as a CSV file.

## Planned

Not started. Both need a phone app for Android and iOS, which does not exist yet.

### Shared clipboard between devices

Copy on one device, paste on another: the desktop and Android and iOS phones, in the manner of KDE Connect.

- Synced through a server, so devices do not have to be on the same network.
- Needs the phone app.
- Open questions: who runs the server (self-hosted, hosted, or both), end-to-end encryption and device
  pairing, what is synced besides text (images, files), and what iOS allows a background app to read from
  the clipboard.

### Phone as a webcam

Use a phone's camera as a video source on the desktop.

- The phone app streams its camera to rizzy-deck, where it becomes a source like any other camera: usable
  in scenes and recordable on its own.
- Exposed to other applications through the virtual camera (`deck-vcam`), which needs a virtual camera
  driver on Windows and macOS; on Linux v4l2loopback and the PipeWire node already cover it.
- Needs the phone app.
- Open questions: transport (local network, USB, or through the same server as the clipboard), latency
  target, and whether the phone's microphone comes along as an audio source.
