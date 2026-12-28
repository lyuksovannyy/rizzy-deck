Rizzy Deck for Windows 10 2004 or later, x64, without an installer
==================================================================

Unpack the whole folder and start rizzy-deck.exe. Nothing has to be installed to start it.

The program is not signed. Windows says "Windows protected your PC": choose "More info", then "Run
anyway". Where Smart App Control is on, Windows refuses unsigned programs altogether.

rizzy_deck_camera_source.dll is the virtual camera for Windows 11. "Register camera" in the recorder, under
Output, registers it. The camera service of Windows cannot read the folders of a user, so put the folder
below C:\Program Files first, or use the installer, which does all that.

Recording needs FFmpeg 5.1 or later, in the PATH or beside rizzy-deck.exe:

  winget install Gyan.FFmpeg

The folder licenses has the notices about the software and data in the program.

What the other features need: https://github.com/lyuksovannyy/rizzy-deck#windows
