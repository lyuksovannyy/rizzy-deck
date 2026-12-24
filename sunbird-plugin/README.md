# Rizzy Deck Passthrough

A [Sunbird](https://github.com/sunbird-tools/sunbird) plugin for Discord Phoenix that makes the
current call available to rizzy-deck, live:

- the voice of every other participant, each on its own;
- your own microphone, silent while you are muted or deafened in Discord;
- every Go Live stream you watch, with its sound;
- every camera Discord receives;
- who is there, with name, picture, mute, deafen, stream and camera, where the call is, and who speaks.

Nothing is written to disk and nothing goes over the network. Only programs of your own user can
connect.

## Install

```sh
sunbird-plugin/scripts/install.sh
```

It builds `crates/deck-sunbird-native`, copies the library and the plugin into Sunbird's folder and
puts the library's hash into the plugin. It does not touch a running Discord. Then reload the plugins,
allow native code for the plugin, and restart Discord once if its page says so. `SUNBIRD_HOME`
chooses another folder.

To see what comes through, without rizzy-deck running:

```sh
cargo run -p deck-sunbird --example listen -- 60 --media
```

## Parts

| Part | Does |
| --- | --- |
| `rizzy-deck-passthrough.js` | Follows Discord's gateway: accounts, voice states, names. The settings page. |
| `crates/deck-sunbird-native` | Loaded into Discord. Reads the media and serves the app. |
| `crates/deck-sunbird` | The protocol and both ends of the link. Its crate documentation describes them. |

## Where the media comes from

Discord's media engine has a debugging feature that dumps all it decodes into files: 16-bit sound per
person, and raw 4:2:0 video per stream and camera. Turning it on takes hooks at Discord's start, and
Sunbird allows one hook per function. So there are two ways, chosen when Discord starts:

**With the Call Recorder** the recorder has already turned the dump on, as Sunbird starts plugins in the
order of their file names. The plugin then hooks nothing and follows the recorder's folder in `/dev/shm`
read-only. The recorder keeps cleaning it up and does not notice. What it frees before the plugin has
read it is left out (a picture) or bridged (a fraction of a millisecond of sound). Video needs "record
video" to be on in the recorder.

**Without it** the plugin installs the same hooks itself, with a folder of its own in `/dev/shm`. Pictures
are written only while rizzy-deck wants them, and sound (96 kB/s per person) is freed every few seconds.

Installing, turning on or turning off one of the two while Discord runs can need a restart of Discord;
the settings page says so. Do restart after turning the recorder on for the first time: until then it
shares this plugin's folder and cannot install its own hooks.

The hooks look for exact code patterns. After an update of Discord that changes one, the feature that
needs it stays off, and the page and rizzy-deck say so. Whether they match an installed Discord can be
checked without starting it:

```sh
D=~/.local/opt/discord-phoenix
MEDIA_CORE=$D/lib/discord-phoenix/libdiscord_media_core.so DISCORD=$D/bin/discord-phoenix \
  cargo test -p deck-sunbird-native installed -- --ignored
```

## Cost

While rizzy-deck is not connected the plugin's threads sleep. With the recorder it then does nothing at
all; without it, it wakes every 5 seconds in a call to free the sound. Connected, each source costs one
copy into shared memory, and only if rizzy-deck uses it. If rizzy-deck is too slow, media is dropped;
Discord never waits.

## Limits

- Sound and pictures work on 64-bit Linux PCs only. On other systems the call and its events are
  passed through, and rizzy-deck is told why there is no media.
- Discord receives a stream only while you watch it. Your own stream and camera are not received at all;
  capture those directly.
- A stream or camera that was opened before rizzy-deck connected may be decoded in video memory, where it
  cannot be read. Close and open it again, or turn on "Keep Video Ready".
- The microphone is recorded a second time from PulseAudio or PipeWire, so Discord's noise suppression
  does not apply to it.

## Tests

```sh
node --test sunbird-plugin/test/plugin.test.js
cargo test -p deck-sunbird
cargo test -p deck-sunbird-native
```
