# Rizzy Deck Passthrough

A [Sunbird](https://github.com/sunbird-tools/sunbird) plugin for Discord Phoenix that makes the
current call available to rizzy-deck, live:

- the voice of every other participant, each on its own;
- your own microphone, silent while you are muted or deafened in Discord;
- every Go Live stream you watch, with its sound;
- every camera Discord receives;
- who is there, with name, picture, mute, deafen, stream and camera, where the call is, and who speaks
  (see [Limits](#limits)).

Nothing is written to disk and nothing goes over the network. Only programs of your own user can
connect.

## Install

In rizzy-deck, open Recorder, Add source. If the plugin is not connected, "Install plugin…" under Discord
asks, and then copies it into Sunbird's folder. The program brings all of it: a release build of
`rizzy-deck` also builds the native library and includes it.

A debug build does not, unless `RIZZY_DECK_BUNDLE_PLUGIN=1` is set when it is built. It uses the library that
`cargo build -p deck-sunbird-native` leaves beside it, or one in `../lib/rizzy-deck` (Linux) or
`Contents/Frameworks` (macOS). `RIZZY_DECK_BUNDLE_PLUGIN=0` leaves the library out of a release build, for
example where nothing can be linked for the target. Such a program can only say how to build the plugin, which
needs this source code and Rust:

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

The plugin cannot ask the recorder whether its hooks work. It therefore says that media can be read only
after a call has left a file that can be, reports a problem if a call with other people leaves none
within 10 seconds, and does so at once if the function the recorder must hook is still untouched.

**Without it** the plugin installs the same hooks itself, with a folder of its own in `/dev/shm`. Pictures
are written only while rizzy-deck wants them and freed as soon as they were read; sound (96 kB/s per
person) is freed every few seconds.

**A recorder that is turned on while Discord runs** finds this plugin's folder and shares it. While it
runs, every picture is written for it, it alone frees memory, and the folder stays when this plugin is
turned off or unloaded. When the recorder is turned off, the plugin takes the folder back; streams and
cameras that were open have to be opened again. Do restart Discord after turning the recorder on for the
first time, as it can install its own hooks only then.

If the plugin is reloaded during a call, its hooks for video can come back only after the call. Until
then there is only sound, and videos the engine writes are thrown away.

Installing, turning on or turning off one of the two can need a restart of Discord; the settings page
says so.

The hooks look for exact code patterns. After an update of Discord that changes one, the feature that
needs it stays off. Without the recorder the page and rizzy-deck say so from the start. With the recorder
they may say so only during the first call, as described above; a stream whose sound arrives and whose
pictures do not has a note after 5 seconds. Whether the patterns match an installed Discord can be
checked without starting it:

```sh
D=~/.local/opt/discord-phoenix
MEDIA_CORE=$D/lib/discord-phoenix/libdiscord_media_core.so DISCORD=$D/bin/discord-phoenix \
  cargo test -p deck-sunbird-native installed -- --ignored
```

## Cost

While rizzy-deck is not connected the plugin's threads sleep. With the recorder they then only look for
the first file of the first call, once per second; without it, one wakes every 5 seconds in a call to
free the sound, or four times a second in the rare case that the hooks for video are missing. In any call
Discord's cache is asked for the server's name every 30 seconds. Connected, your microphone is recorded
while you are in a call and not muted, to tell when you speak, and each source costs one copy into
shared memory, and only if rizzy-deck uses it. If rizzy-deck is too slow, media is dropped;
Discord never waits.

## Limits

- Sound and pictures work on 64-bit Linux PCs only. On other systems the call and its events are
  passed through, and rizzy-deck is told why there is no media.
- Discord receives a stream only while you watch it. Your own stream and camera are not received at all;
  capture those directly.
- A stream or camera that was opened before rizzy-deck connected may be decoded in video memory, where it
  cannot be read. Close and open it again, or turn on "Keep Video Ready".
- Who speaks is worked out from the sound Discord receives, also if "Voices" is off. Your own speaking
  comes from your microphone: turn "Your microphone" off, and the plugin never opens it and nobody is
  told when you speak.
- The new name of a server arrives up to 30 seconds late, as Sunbird has no signal for it.
- The microphone is recorded a second time from PulseAudio or PipeWire, so Discord's noise suppression
  does not apply to it.

## Tests

```sh
node --test sunbird-plugin/test/plugin.test.js
cargo test -p deck-sunbird
cargo test -p deck-sunbird-native
```
