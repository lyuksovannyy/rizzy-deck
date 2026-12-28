Rizzy Deck for Linux, x86_64
============================

Start it from this folder with ./rizzy-deck, or install it for your user, with an entry in the
application menu and an icon:

  ./install.sh                into ~/.local; PREFIX=/another/folder changes that
  ./install.sh --uninstall    removes it again and keeps your settings

Installed, it is also listed under "Open with" for pictures, videos and sounds. A program that you
have chosen for them stays, until you press "Make Default" in the settings of Rizzy Deck under Viewer. Where you
have chosen none, your desktop may take Rizzy Deck for a double click; install.sh then says how to go back.

It needs glibc 2.35 or later (Ubuntu 22.04, Debian 12, Fedora 36 and later), a graphics driver with Vulkan
or OpenGL, and these libraries, which most desktops have:

  Debian, Ubuntu    libpipewire-0.3-0 libasound2 libxkbcommon0 libxkbcommon-x11-0 libxcb1
                    (from Ubuntu 24.04 and Debian 13 on: libasound2t64 and libpipewire-0.3-0t64)
  Fedora            pipewire-libs alsa-lib libxkbcommon libxkbcommon-x11 libxcb
  Arch              libpipewire alsa-lib libxkbcommon libxkbcommon-x11 libxcb

"ldd ./rizzy-deck | grep 'not found'" names what is missing.

Not needed to start:

  ffmpeg 5.1 or later in the PATH        recording
  PipeWire with WirePlumber, running     virtual devices, moving applications
  an XDG desktop portal                  global shortcuts and capturing the screen on Wayland
  write access to /dev/uinput            simulated keys and mouse, pasting
  v4l2loopback                           virtual camera
  xdg-utils                              becoming the default for pictures, videos and sounds
  Noto Color Emoji                       emojis in color

The page Diagnostics in the program shows what is missing and how to get it. All of it is explained at
https://github.com/lyuksovannyy/rizzy-deck#linux

The folder licenses has the notices about the software and data in the program; install.sh puts it into
share/licenses/rizzy-deck.

This build is not signed. The page you got it from lists its SHA-256; compare it with "sha256sum".
