; Lists Rizzy Deck under "Open with" and in the settings for default apps. It becomes the default for nothing: since
; Windows 8 only the user can choose that. The extensions are those of crates/deck-media/src/kind.rs, and a test
; compares them. The key of each has a line of its own, so that it is not left behind empty. scripts/setup.ps1 writes
; the same for one user.

[Setup]
; Tells the Explorer at the end of an installation and a removal.
ChangesAssociations=yes

[Registry]
Root: HKLM; Subkey: "Software\Classes\RizzyDeck.Media"; ValueType: string; ValueData: "Media File"; Flags: uninsdeletekey
Root: HKLM; Subkey: "Software\Classes\RizzyDeck.Media\DefaultIcon"; ValueType: string; ValueData: "{app}\rizzy-deck.exe,0"
Root: HKLM; Subkey: "Software\Classes\RizzyDeck.Media\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Rizzy Deck"
Root: HKLM; Subkey: "Software\Classes\RizzyDeck.Media\shell\open\command"; ValueType: string; ValueData: """{app}\rizzy-deck.exe"" open ""%1"""
Root: HKLM; Subkey: "Software\rizzy-deck"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Rizzy Deck"; Flags: uninsdeletekey
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Shows pictures, videos and sounds"
Root: HKLM; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Rizzy Deck"; ValueData: "Software\rizzy-deck\Capabilities"; Flags: uninsdeletevalue
Root: HKLM; Subkey: "Software\Classes\.png"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.png\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.apng"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.apng\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jpg"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jpg\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jpeg"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jpeg\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jpe"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jpe\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jfif"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jfif\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.webp"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.webp\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.gif"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.gif\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.bmp"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.bmp\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.dib"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.dib\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.tiff"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.tiff\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.tif"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.tif\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.svg"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.svg\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.heic"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.heic\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.heif"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.heif\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.avif"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.avif\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jxl"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.jxl\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mp4"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m4v"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m4v\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.3gp"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.3gp\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mov"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.qt"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.qt\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mkv"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.webm"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.avi"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.avi\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.ts"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.ts\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m2ts"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m2ts\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mts"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mts\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mpg"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mpg\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mpeg"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mpeg\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.vob"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.vob\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.ogv"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.ogv\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.wmv"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.wmv\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.flv"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.flv\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mp3"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.mp3\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.wav"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.wav\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.flac"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.flac\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.ogg"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.ogg\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.oga"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.oga\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.opus"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.opus\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m4a"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m4a\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m4b"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.m4b\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.aac"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.aac\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.aiff"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.aiff\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.aif"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.aif\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.wma"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\Classes\.wma\OpenWithProgids"; ValueType: string; ValueName: "RizzyDeck.Media"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".png"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".apng"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jpg"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jpeg"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jpe"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jfif"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webp"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".gif"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".bmp"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".dib"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tiff"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tif"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".svg"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".heic"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".heif"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avif"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jxl"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp4"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4v"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".3gp"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mov"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".qt"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkv"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webm"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avi"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ts"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m2ts"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mts"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpg"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpeg"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".vob"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ogv"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wmv"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flv"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp3"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wav"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flac"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ogg"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".oga"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".opus"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4a"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4b"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".aac"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".aiff"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".aif"; ValueData: "RizzyDeck.Media"
Root: HKLM; Subkey: "Software\rizzy-deck\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wma"; ValueData: "RizzyDeck.Media"
