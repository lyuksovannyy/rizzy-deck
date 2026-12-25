# Roadmap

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
