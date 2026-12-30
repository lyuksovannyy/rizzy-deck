//! The keys that do something in the windows of this application, and what becomes of them when the
//! user gives the same keys to a shortcut.
//!
//! - [`ALL`] lists them. A page makes its key bindings from an entry ([`BuiltinKey::bind`]), or
//!   compares a key press with it ([`BuiltinKey::pressed`]), and shows its keys with
//!   [`Keycaps::parse`](crate::ui::Keycaps::parse).
//! - A shortcut of the user goes first. While one is [in force](Shortcuts::is_in_force), a press of
//!   its keys reaches nothing else in any window ([`install`]), and hints with them are not drawn.
//!   That does not depend on the list, so an action that is missing from it gives way, too.
//! - [`replaced_by`] says what a shortcut replaces, to tell the user.
//!
//! Not listed: editing text, moving in a list or a grid, and the other keys for that (Ctrl+N and
//! Ctrl+P, and Home and End with the main modifier).

use crate::services::{BindingId, Services, Shortcuts};
use crate::{bridge, keys, unused_keys};
use deck_core::platform::Platform;
use deck_core::shortcut::Shortcut;
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, SharedString};

/// Where a key works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Where {
    /// In every window.
    Everywhere,
    /// On every page of the main window.
    MainWindow,
    /// On the page Mixer.
    Mixer,
    /// On the page Voice Changer.
    VoiceChanger,
    /// On the page Soundboard.
    Soundboard,
    /// On the page App Router.
    AppRouter,
    /// On the page Macros.
    Macros,
    /// In the list of macros.
    MacroList,
    /// In the actions of a macro.
    MacroActions,
    /// On the page Recorder.
    Recorder,
    /// On the page Media.
    Media,
    /// In the list of recordings.
    Recordings,
    /// In the list of files that were opened, on the page Media.
    RecentFiles,
    /// In the player of a recording.
    Player,
    /// There, while the videos of a custom layout are moved.
    Arranging,
    /// There, while the recording is edited.
    Editing,
    /// There, while a text on the recording is selected.
    OnText,
    /// On the start or the end of what is kept, in the timeline.
    TimelineEdge,
    /// In a window that shows a picture.
    Viewer,
    /// There, while the picture is edited. The keys of the viewer work as well.
    PictureEditor,
    /// There, while a video or a sound is edited. The other keys for that are those of the player on the page Media.
    ClipEditor,
    /// On the page Radial Menus.
    Radial,
    /// On the edge of the panel there, which makes it wider.
    PanelEdge,
    /// On the page AI, or in the answer that the palette shows.
    Ai,
    /// On the page Extensions.
    Extensions,
    /// On the page Shortcuts.
    Shortcuts,
    /// On the page Settings.
    Settings,
    /// In the command palette.
    Palette,
    /// In the clipboard history: its window and its page.
    Clipboard,
    /// In the emoji picker.
    Emoji,
    /// Where an area of the screen is selected.
    AreaPicker,
    /// In the window with what was read in a picture.
    ScanResult,
    /// In the window that looks for a code in front of a camera.
    ScanCamera,
    /// In the list of languages on the page Scan.
    ScanLanguages,
    /// In the window in which a song is recognized, and on the page Songs.
    Songs,
}

impl Where {
    /// The place as it is called in a sentence.
    fn name(self) -> &'static str {
        match self {
            Self::Everywhere => "every window",
            Self::MainWindow => "main window",
            Self::Mixer => "Mixer",
            Self::VoiceChanger => "Voice Changer",
            Self::Soundboard => "Soundboard",
            Self::AppRouter => "App Router",
            Self::Macros | Self::MacroList | Self::MacroActions => "Macros",
            Self::Recorder => "Recorder",
            Self::Media
            | Self::Recordings
            | Self::RecentFiles
            | Self::Player
            | Self::Arranging
            | Self::Editing
            | Self::OnText
            | Self::TimelineEdge => "Media",
            Self::Viewer | Self::PictureEditor | Self::ClipEditor => "viewer",
            Self::Radial | Self::PanelEdge => "Radial Menus",
            Self::Ai => "AI",
            Self::Extensions => "Extensions",
            Self::Shortcuts => "Shortcuts",
            Self::Settings => "Settings",
            Self::Palette => "command palette",
            Self::Clipboard => "Clipboard",
            Self::Emoji => "emoji picker",
            Self::AreaPicker => "area selection",
            Self::ScanResult => "scan result",
            Self::ScanCamera => "camera scan",
            Self::ScanLanguages => "Scan",
            Self::Songs => "Songs",
        }
    }

    /// The place with this key context, where a tooltip names keys that a command of the user may
    /// have as well. The recorder and the page Media are none: their tooltips name the keys of the command themselves.
    pub(crate) fn of_context(context: &str) -> Option<Self> {
        match context {
            "Ai" => Some(Self::Ai),
            "AppRouter" => Some(Self::AppRouter),
            "Extensions" => Some(Self::Extensions),
            _ => None,
        }
    }
}

/// A key that does something in a window of this application.
#[derive(Debug, PartialEq, Eq)]
pub struct BuiltinKey {
    /// The keys as they are written: "F2", "Mod+N", where `Mod` is Cmd on macOS and Ctrl elsewhere.
    pub keys: &'static str,
    /// What they do. The same words where the same is done in several places.
    pub title: &'static str,
    /// Where they work.
    pub place: Where,
    /// The commands that do the same. A shortcut for one of them takes nothing away.
    pub same_as: &'static [&'static str],
}

impl BuiltinKey {
    /// The keys.
    pub fn shortcut(&self) -> Option<Shortcut> {
        keys::parse(self.keys)
    }

    /// Whether this is what was pressed, with exactly these modifiers.
    pub fn pressed(&self, keystroke: &Keystroke) -> bool {
        let pressed = keys::shortcut_of(keystroke);
        pressed.is_some() && pressed == self.shortcut()
    }

    /// The keys for a tooltip, unless a shortcut of the user [has them](is_taken_at).
    pub fn hint(&self, cx: &App) -> Option<String> {
        let shortcut = self.shortcut()?;
        (!is_taken_at(shortcut, Some(self.place), cx))
            .then(|| shortcut.display_for(Platform::current()))
    }

    /// The keys for a menu, unless a shortcut of the user [has them](is_taken_at).
    pub fn shown(&self, cx: &App) -> Option<&'static str> {
        self.hint(cx).map(|_| self.keys)
    }

    /// The key binding for an action within a key context.
    pub fn bind(&self, action: impl Action, context: Option<&str>, cx: &App) -> KeyBinding {
        let context = context.map(|context| {
            // Contexts are written in the code; `KeyBinding::new` insists on them in the same way.
            KeyBindingContextPredicate::parse(context)
                .expect("a key context that can be read")
                .into()
        });
        let keys = keys::to_gpui(self.keys);
        // The tests go through the whole list.
        KeyBinding::load(&keys, Box::new(action), context, false, None, cx)
            .expect("keys that can be read")
    }
}

macro_rules! builtin_keys {
    ($($(#[$attribute:meta])* $name:ident: $place:ident, $keys:literal, $title:literal $(, $same:expr)?;)*) => {
        $(
            $(#[$attribute])*
            #[doc = concat!($keys, ": ", $title)]
            pub const $name: BuiltinKey = BuiltinKey {
                keys: $keys,
                title: $title,
                place: Where::$place,
                same_as: &[$($same)?],
            };
        )*
        /// Every key there is, in the order in which they are named.
        pub const ALL: &[&BuiltinKey] = &[$($(#[$attribute])* &$name,)*];
    };
}

builtin_keys! {
    OPEN_PALETTE: MainWindow, "Mod+K", "Command palette", "palette.toggle";
    OPEN_SETTINGS: MainWindow, "Mod+,", "Settings", "settings.open";
    CLOSE_WINDOW: MainWindow, "Mod+W", "Close window";
    QUIT: MainWindow, "Mod+Q", "Quit", "app.quit";
    NEXT_PAGE: MainWindow, "Ctrl+Tab", "Next page";
    PREVIOUS_PAGE: MainWindow, "Ctrl+Shift+Tab", "Previous page";
    #[cfg(any(target_os = "macos", test))]
    HIDE: Everywhere, "Cmd+H", "Hide";
    #[cfg(any(target_os = "macos", test))]
    HIDE_OTHERS: Everywhere, "Alt+Cmd+H", "Hide others";
    #[cfg(any(target_os = "macos", test))]
    MINIMIZE: Everywhere, "Cmd+M", "Minimize";
    // The Kit binds it.
    OPEN_ITEM_MENU: Everywhere, "Shift+F10", "Open the menu of an item";
    OPEN_ITEM_MENU_TOO: Everywhere, "Menu", "Open the menu of an item";

    RENAME_CHANNEL: Mixer, "F2", "Rename";
    MOVE_CHANNEL_LEFT: Mixer, "Alt+Left", "Move";
    MOVE_CHANNEL_RIGHT: Mixer, "Alt+Right", "Move";
    MUTE_MONITOR: Mixer, "M", "Mute for you";
    MUTE_STREAM: Mixer, "Shift+M", "Mute for the stream";
    TOGGLE_MICROPHONE: Mixer, "V", "Send to the virtual microphone or not";
    SOLO_CHANNEL: Mixer, "S", "Solo";
    LINK_FADERS: Mixer, "L", "Move both faders together or not";
    OPEN_EFFECTS: Mixer, "E", "Effects";
    TOGGLE_VOICE: Mixer, "Shift+V", "Voice changer";
    REMOVE_CHANNEL: Mixer, "Delete", "Remove";
    MOVE_EFFECT_UP: Mixer, "Alt+Up", "Move";
    MOVE_EFFECT_DOWN: Mixer, "Alt+Down", "Move";
    UNDO_EFFECT: Mixer, "Mod+Z", "Undo";

    // For the channel in the list, and for the voice in the grid.
    TOGGLE_VOICE_THERE: VoiceChanger, "Shift+V", "Voice changer";
    USE_VOICE: VoiceChanger, "Enter", "Use this voice";

    NEW_MACRO: Macros, "Mod+N", "New macro";
    SEARCH_MACROS: Macros, "Mod+F", "Search";
    UNDO_MACRO: Macros, "Mod+Z", "Undo";
    REDO_MACRO: Macros, "Mod+Shift+Z", "Redo";
    REDO_MACRO_TOO: Macros, "Mod+Y", "Redo";
    TEST_MACRO: Macros, "Mod+Enter", "Test run";
    EDIT_MACRO: MacroList, "Enter", "Edit";
    TOGGLE_MACRO: MacroList, "Space", "Turn on or off";
    DUPLICATE_MACRO: MacroList, "Mod+D", "Duplicate";
    DELETE_MACRO: MacroList, "Delete", "Delete";
    MOVE_MACRO_UP: MacroList, "Alt+Up", "Move";
    MOVE_MACRO_DOWN: MacroList, "Alt+Down", "Move";
    OPEN_ACTION: MacroActions, "Enter", "Open or close";
    ADD_ACTION: MacroActions, "A", "Add below";
    TOGGLE_ACTION: MacroActions, "Space", "Turn on or off";
    DUPLICATE_ACTION: MacroActions, "Mod+D", "Duplicate";
    DELETE_ACTION: MacroActions, "Delete", "Delete";
    MOVE_ACTION_UP: MacroActions, "Alt+Up", "Move";
    MOVE_ACTION_DOWN: MacroActions, "Alt+Down", "Move";
    LEAVE_BLOCK: MacroActions, "Alt+Left", "Move out of or into a block";
    ENTER_BLOCK: MacroActions, "Alt+Right", "Move out of or into a block";

    NEW_CHAT: Ai, "Mod+N", "New chat", "ai.new_chat";
    FOCUS_QUESTION: Ai, "Mod+L", "Go to the question", "ai.focus";
    SEARCH_CHATS: Ai, "Mod+F", "Search";
    COPY_ANSWER: Ai, "Mod+Shift+C", "Copy the answer";
    ASK_AGAIN: Ai, "Mod+R", "Ask again";
    ASK_ANOTHER: Ai, "Mod+Shift+R", "Ask another provider";
    CONTINUE_IN_AI: Ai, "Mod+Enter", "Continue in AI";
    RENAME_CHAT: Ai, "F2", "Rename";

    SEARCH_SOUNDS: Soundboard, "Mod+F", "Search";
    ADD_SOUNDS: Soundboard, "Mod+O", "Add sounds";
    ADD_BOARD: Soundboard, "Mod+N", "Add board";
    RENAME_BOARD: Soundboard, "F2", "Rename";
    MOVE_BOARD_LEFT: Soundboard, "Alt+Left", "Move";
    MOVE_BOARD_RIGHT: Soundboard, "Alt+Right", "Move";
    PLAY_SOUND: Soundboard, "Enter", "Play";
    EDIT_SOUND: Soundboard, "E", "Edit";
    RENAME_SOUND: Soundboard, "F2", "Rename";
    MOVE_SOUND_LEFT: Soundboard, "Alt+Left", "Move";
    MOVE_SOUND_RIGHT: Soundboard, "Alt+Right", "Move";
    MOVE_SOUND_UP: Soundboard, "Alt+Up", "Move";
    MOVE_SOUND_DOWN: Soundboard, "Alt+Down", "Move";

    ADD_ROUTE: AppRouter, "Mod+N", "Add route";
    // The view of the applications has this in its place.
    ADD_RULE: AppRouter, "Mod+N", "Add rule";
    EDIT_RULE: AppRouter, "Enter", "Edit";
    TOGGLE_RULE: AppRouter, "Space", "Turn on or off";
    REMOVE_RULE: AppRouter, "Delete", "Remove";

    TOGGLE_RECORDING: Recorder, "Mod+R", "Record", "recorder.toggle";
    TOGGLE_PAUSE: Recorder, "Mod+P", "Pause", "recorder.pause";
    SET_MARK: Recorder, "Mod+B", "Set a mark", "recorder.mark";
    DUPLICATE_SOURCE: Recorder, "Mod+D", "Duplicate";
    UNDO_REMOVAL: Recorder, "Mod+Z", "Undo";
    RENAME_SCENE: Recorder, "F2", "Rename";
    RENAME_FILE: Recorder, "F2", "Rename";
    DELETE_SCENE: Recorder, "Delete", "Delete";
    MOVE_SCENE_LEFT: Recorder, "Alt+Left", "Move";
    MOVE_SCENE_RIGHT: Recorder, "Alt+Right", "Move";
    MOVE_SOURCE_UP: Recorder, "Alt+Up", "Move";
    MOVE_SOURCE_DOWN: Recorder, "Alt+Down", "Move";
    // For what is not shared, in the list of sources and in the cards of split mode.
    SHARE_AGAIN: Recorder, "A", "Ask to share again";

    // The same as on the page Recorder.
    TOGGLE_RECORDING_IN_MEDIA: Media, "Mod+R", "Record", "recorder.toggle";
    TOGGLE_PAUSE_IN_MEDIA: Media, "Mod+P", "Pause", "recorder.pause";
    SET_MARK_IN_MEDIA: Media, "Mod+B", "Set a mark", "recorder.mark";

    OPEN_FILE_IN_MEDIA: Media, "Mod+O", "Open file", "viewer.open_file";

    OPEN_RECENT: RecentFiles, "Enter", "Open";
    SHOW_RECENT_IN_FOLDER: RecentFiles, "Mod+Enter", "Show in folder";
    COPY_RECENT_PATH: RecentFiles, "Mod+Shift+C", "Copy path";
    REMOVE_RECENT: RecentFiles, "Delete", "Remove";

    PLAY_CHOSEN: Recordings, "Space", "Play or pause";
    GO_TO_PLAYER: Recordings, "Enter", "Go to the player";
    DELETE_RECORDING: Recordings, "Delete", "Delete";
    DELETE_RECORDING_TOO: Recordings, "Backspace", "Delete";
    EDIT_CHOSEN: Recordings, "E", "Edit";
    RENAME_VERSION: Recordings, "F2", "Rename";

    PLAY_RECORDING: Player, "Space", "Play or pause";
    SKIP_BACK: Player, "Left", "Back 5 s";
    SKIP_FORWARD: Player, "Right", "Forward 5 s";
    NUDGE_BACK: Player, "Shift+Left", "Back 1 s";
    NUDGE_FORWARD: Player, "Shift+Right", "Forward 1 s";
    PREVIOUS_PICTURE: Player, "Comma", "Previous frame";
    NEXT_PICTURE: Player, "Period", "Next frame";
    GO_TO_START: Player, "Home", "Go to the start";
    GO_TO_END: Player, "End", "Go to the end";
    PREVIOUS_MARK: Player, "P", "Previous mark";
    NEXT_MARK: Player, "N", "Next mark";
    // While the videos are arranged, these select one.
    FIRST_VIDEO: Player, "1", "Show only one video";
    SECOND_VIDEO: Player, "2", "Show only one video";
    THIRD_VIDEO: Player, "3", "Show only one video";
    FOURTH_VIDEO: Player, "4", "Show only one video";
    FIFTH_VIDEO: Player, "5", "Show only one video";
    SIXTH_VIDEO: Player, "6", "Show only one video";
    SEVENTH_VIDEO: Player, "7", "Show only one video";
    EIGHTH_VIDEO: Player, "8", "Show only one video";
    NINTH_VIDEO: Player, "9", "Show only one video";
    ALL_VIDEOS: Player, "0", "Show all videos";
    MUTE_PLAYER: Player, "M", "Mute";
    FULL_SCREEN: Player, "F", "Full screen";
    STEP_BACK: Player, "Escape", "One step back";
    EDIT_RECORDING: Player, "E", "Edit";
    SAVE_COPY: Player, "Mod+Shift+S", "Save as, or export a recording";
    MOVE_VIDEO_LEFT: Arranging, "Left", "Move";
    MOVE_VIDEO_RIGHT: Arranging, "Right", "Move";
    MOVE_VIDEO_UP: Arranging, "Up", "Move";
    MOVE_VIDEO_DOWN: Arranging, "Down", "Move";
    MOVE_VIDEO_FAR_LEFT: Arranging, "Shift+Left", "Move farther";
    MOVE_VIDEO_FAR_RIGHT: Arranging, "Shift+Right", "Move farther";
    MOVE_VIDEO_FAR_UP: Arranging, "Shift+Up", "Move farther";
    MOVE_VIDEO_FAR_DOWN: Arranging, "Shift+Down", "Move farther";
    SHRINK_VIDEO: Arranging, "Minus", "Make smaller";
    ENLARGE_VIDEO: Arranging, "Equal", "Make larger";
    ENLARGE_VIDEO_TOO: Arranging, "Shift+Equal", "Make larger";
    SET_START: Editing, "I", "Set the start here";
    SET_END: Editing, "O", "Set the end here";
    CLEAR_TRIM: Editing, "X", "Clear the trim";
    SAVE_VERSION: Editing, "Mod+S", "Save as a version, or export a recording";
    UNDO_EDIT: Editing, "Mod+Z", "Undo";
    REDO_EDIT: Editing, "Mod+Shift+Z", "Redo";
    REDO_EDIT_TOO: Editing, "Mod+Y", "Redo";
    ZOOM_IN: Editing, "Equal", "Zoom in";
    ZOOM_IN_TOO: Editing, "Shift+Equal", "Zoom in";
    ZOOM_OUT: Editing, "Minus", "Zoom out";
    ADD_TEXT: Editing, "T", "Add text";
    TYPE_TEXT: OnText, "Enter", "Edit";
    MOVE_TEXT_LEFT: OnText, "Left", "Move";
    MOVE_TEXT_RIGHT: OnText, "Right", "Move";
    MOVE_TEXT_UP: OnText, "Up", "Move";
    MOVE_TEXT_DOWN: OnText, "Down", "Move";
    MOVE_TEXT_FAR_LEFT: OnText, "Shift+Left", "Move farther";
    MOVE_TEXT_FAR_RIGHT: OnText, "Shift+Right", "Move farther";
    MOVE_TEXT_FAR_UP: OnText, "Shift+Up", "Move farther";
    MOVE_TEXT_FAR_DOWN: OnText, "Shift+Down", "Move farther";
    START_TEXT: OnText, "Shift+I", "Show the text from here";
    END_TEXT: OnText, "Shift+O", "Show the text up to here";
    RAISE_TEXT: OnText, "Alt+Up", "Move";
    LOWER_TEXT: OnText, "Alt+Down", "Move";
    DUPLICATE_TEXT: OnText, "Mod+D", "Duplicate";
    DELETE_TEXT: OnText, "Delete", "Delete";
    DELETE_TEXT_TOO: OnText, "Backspace", "Delete";
    EDGE_BACK: TimelineEdge, "Left", "Move by one picture";
    EDGE_FORWARD: TimelineEdge, "Right", "Move by one picture";
    EDGE_FAR_BACK: TimelineEdge, "Shift+Left", "Move by one second";
    EDGE_FAR_FORWARD: TimelineEdge, "Shift+Right", "Move by one second";
    EDGE_TO_START: TimelineEdge, "Home", "Move as far as it goes";
    EDGE_TO_END: TimelineEdge, "End", "Move as far as it goes";

    NEXT_FILE: Viewer, "PageDown", "Next file";
    PREVIOUS_FILE: Viewer, "PageUp", "Previous file";
    // Along a picture that is larger than the window.
    RIGHT_IN_VIEWER: Viewer, "Right", "Next file or part";
    LEFT_IN_VIEWER: Viewer, "Left", "Previous file or part";
    DOWN_IN_VIEWER: Viewer, "Down", "Move along the picture";
    UP_IN_VIEWER: Viewer, "Up", "Move along the picture";
    // For something that stands still.
    NEXT_FILE_TOO: Viewer, "Space", "Next file";
    PLAY_ANIMATION: Viewer, "Space", "Play or pause";
    FIRST_FILE: Viewer, "Home", "First file";
    LAST_FILE: Viewer, "End", "Last file";
    PREVIOUS_FRAME: Viewer, "Comma", "Previous frame";
    NEXT_FRAME: Viewer, "Period", "Next frame";
    LOOP_ANIMATION: Viewer, "L", "Loop";
    ENLARGE_PICTURE: Viewer, "Equal", "Zoom in";
    ENLARGE_PICTURE_TOO: Viewer, "Shift+Equal", "Zoom in";
    SHRINK_PICTURE: Viewer, "Minus", "Zoom out";
    FIT_PICTURE: Viewer, "0", "Fit";
    FULL_SIZE: Viewer, "1", "Full size";
    TURN_LEFT: Viewer, "BracketLeft", "Turn left";
    TURN_RIGHT: Viewer, "BracketRight", "Turn right";
    FILL_SCREEN: Viewer, "F", "Full screen";
    FILL_SCREEN_TOO: Viewer, "F11", "Full screen";
    COPY_PICTURE: Viewer, "Mod+C", "Copy";
    COPY_FILE_PATH: Viewer, "Mod+Shift+C", "Copy path";
    OPEN_FILE: Viewer, "Mod+O", "Open file";
    SHOW_IN_FOLDER: Viewer, "Mod+Enter", "Show in folder";
    RENAME_SHOWN: Viewer, "F2", "Rename";
    DELETE_SHOWN: Viewer, "Delete", "Move to the trash";
    UNDO_SHOWN: Viewer, "Mod+Z", "Undo";
    CLOSE_VIEWER: Viewer, "Mod+W", "Close window";
    LEAVE_VIEWER: Viewer, "Escape", "One step back";
    EDIT_PICTURE: Viewer, "E", "Edit";
    CROP_PICTURE: PictureEditor, "C", "Crop";
    CROP_CLIP: ClipEditor, "C", "Crop";
    APPLY_CROP: PictureEditor, "Enter", "Apply the crop";
    SELECT_MARK: PictureEditor, "V", "Select";
    DRAW_ARROW: PictureEditor, "A", "Arrow";
    DRAW_TEXT: PictureEditor, "T", "Text";
    DRAW_RECTANGLE: PictureEditor, "R", "Rectangle";
    DRAW_ELLIPSE: PictureEditor, "O", "Ellipse";
    DRAW_LINE: PictureEditor, "L", "Line";
    DRAW_WITH_PEN: PictureEditor, "P", "Pen";
    COVER_PART: PictureEditor, "B", "Cover a part";
    DUPLICATE_MARK: PictureEditor, "Mod+D", "Duplicate";
    DELETE_MARK: PictureEditor, "Delete", "Delete";
    DELETE_MARK_TOO: PictureEditor, "Backspace", "Delete";
    SAVE_PICTURE: PictureEditor, "Mod+S", "Save as a version, or export a recording";
    SAVE_PICTURE_AS: PictureEditor, "Mod+Shift+S", "Save as, or export a recording";
    UNDO_PICTURE: PictureEditor, "Mod+Z", "Undo";
    REDO_PICTURE: PictureEditor, "Mod+Shift+Z", "Redo";
    REDO_PICTURE_TOO: PictureEditor, "Mod+Y", "Redo";

    MOVE_ITEM_LEFT: Radial, "Alt+Left", "Move";
    MOVE_ITEM_RIGHT: Radial, "Alt+Right", "Move";
    MOVE_ITEM_TO_PREVIOUS: Radial, "Alt+PageUp", "Move to another page";
    MOVE_ITEM_TO_NEXT: Radial, "Alt+PageDown", "Move to another page";
    UNDO_ITEM: Radial, "Mod+Z", "Undo";
    PANEL_EDGE_LEFT: PanelEdge, "Left", "Move the edge of the panel";
    PANEL_EDGE_RIGHT: PanelEdge, "Right", "Move the edge of the panel";
    PANEL_NARROWEST: PanelEdge, "Home", "Make the panel as narrow as it goes";
    PANEL_WIDEST: PanelEdge, "End", "Make the panel as wide as it goes";

    BACK_TO_EXTENSIONS: Extensions, "Alt+Left", "Back";
    RELOAD_EXTENSION: Extensions, "Mod+R", "Reload", "extensions.reload";
    INSTALL_EXTENSION: Extensions, "Mod+O", "Install from a folder", "extensions.install";

    SEARCH_SHORTCUTS: Shortcuts, "Mod+F", "Search";
    SEARCH_SETTINGS: Settings, "Mod+F", "Search";
    MOVE_CURRENCY_UP: Settings, "Alt+Up", "Move";
    MOVE_CURRENCY_DOWN: Settings, "Alt+Down", "Move";
    MOVE_CURRENCY_TO_TOP: Settings, "Alt+Home", "Move";
    MOVE_CURRENCY_TO_BOTTOM: Settings, "Alt+End", "Move";
    REMOVE_CURRENCY: Settings, "Delete", "Remove";
    EDIT_PROVIDER: Settings, "Enter", "Edit";
    TOGGLE_PROVIDER: Settings, "Space", "Turn on or off";
    DUPLICATE_PROVIDER: Settings, "Mod+D", "Duplicate";
    MOVE_PROVIDER_UP: Settings, "Alt+Up", "Move";
    MOVE_PROVIDER_DOWN: Settings, "Alt+Down", "Move";
    REMOVE_PROVIDER: Settings, "Delete", "Remove";
    UNDO_PROVIDER: Settings, "Mod+Z", "Undo";

    PALETTE_ACTIONS: Palette, "Mod+K", "Show actions";
    SECOND_ACTION: Palette, "Mod+Enter", "The second action";
    SHOW_DETAILS: Palette, "Mod+D", "Show details";
    // Without something to complete it moves to the next row.
    COMPLETE_QUERY: Palette, "Tab", "Complete what is typed";

    CLIPBOARD_ACTIONS: Clipboard, "Mod+K", "Show actions";
    CLIPBOARD_PAGE_ACTIONS: Clipboard, "Mod+.", "Show actions";
    SEARCH_CLIPBOARD: Clipboard, "Mod+F", "Search";
    NEXT_KIND: Clipboard, "Mod+I", "Next kind";
    PREVIOUS_KIND: Clipboard, "Mod+Shift+I", "Previous kind";
    SAVE_ENTRY: Clipboard, "Mod+Enter", "Save";
    SAVE_NOTE: Clipboard, "Enter", "Save";
    DELIVER_ENTRY: Clipboard, "Enter", "Deliver";
    DELIVER_OTHERWISE: Clipboard, "Shift+Enter", "Copy or paste instead";
    COPY_ENTRY: Clipboard, "Mod+C", "Copy";
    UNDO_ENTRY: Clipboard, "Mod+Z", "Undo";
    PLAIN_TEXT: Clipboard, "Mod+Shift+V", "Paste as plain text";
    PASTE_AS: Clipboard, "Mod+L", "Paste as";
    SHOW_HIDDEN: Clipboard, "Mod+R", "Show or hide sensitive text";
    OPEN_LINK: Clipboard, "Mod+O", "Open in browser";
    // A picture is no link.
    VIEW_PICTURE: Clipboard, "Mod+O", "Open in the viewer";
    EDIT_TEXT: Clipboard, "Mod+E", "Edit text";
    EDIT_COPIED_PICTURE: Clipboard, "Mod+E", "Edit a picture";
    READ_PICTURE: Clipboard, "Mod+Shift+T", "Copy the text of a picture";
    // Not with Q, with which macOS ends the session.
    SCAN_PICTURE: Clipboard, "Mod+Shift+S", "Scan the QR code of a picture";
    EDIT_NOTE: Clipboard, "Mod+T", "Add or edit a note";
    PIN_ENTRY: Clipboard, "Mod+P", "Pin";
    MOVE_PIN_UP: Clipboard, "Alt+Up", "Move";
    MOVE_PIN_DOWN: Clipboard, "Alt+Down", "Move";
    SCROLL_PREVIEW_UP: Clipboard, "Alt+PageUp", "Scroll the preview";
    SCROLL_PREVIEW_DOWN: Clipboard, "Alt+PageDown", "Scroll the preview";
    REMOVE_ENTRY: Clipboard, "Delete", "Remove";
    MARK_ALL: Clipboard, "Mod+A", "Select all entries";
    MERGE_ENTRIES: Clipboard, "Mod+M", "Merge";
    FILTER_KIND: Clipboard, "Mod+Shift+F", "Filter by kind";
    PAUSE_CLIPBOARD: Clipboard, "Mod+Shift+P", "Pause or resume", "clipboard.toggle_pause";
    OPEN_CLIPBOARD_PAGE: Clipboard, "Mod+Shift+O", "Open the clipboard page", "clipboard.open";
    CLEAR_CLIPBOARD: Clipboard, "Mod+Shift+Delete", "Clear the history", "clipboard.clear";
    PICK_FIRST: Clipboard, "Mod+1", "Pick by number";
    PICK_SECOND: Clipboard, "Mod+2", "Pick by number";
    PICK_THIRD: Clipboard, "Mod+3", "Pick by number";
    PICK_FOURTH: Clipboard, "Mod+4", "Pick by number";
    PICK_FIFTH: Clipboard, "Mod+5", "Pick by number";
    PICK_SIXTH: Clipboard, "Mod+6", "Pick by number";
    PICK_SEVENTH: Clipboard, "Mod+7", "Pick by number";
    PICK_EIGHTH: Clipboard, "Mod+8", "Pick by number";
    PICK_NINTH: Clipboard, "Mod+9", "Pick by number";

    PICK_EMOJI: Emoji, "Enter", "Deliver";
    COLLECT_EMOJI: Emoji, "Shift+Enter", "Add and pick another";
    EMOJI_VARIANTS: Emoji, "Alt+Enter", "Show variants";
    COPY_EMOJI: Emoji, "Mod+C", "Copy";
    NEXT_CATEGORY: Emoji, "Tab", "Next category";
    PREVIOUS_CATEGORY: Emoji, "Shift+Tab", "Previous category";
    NEXT_EMOJI_PART: Emoji, "F6", "Next part";
    PREVIOUS_EMOJI_PART: Emoji, "Shift+F6", "Previous part";

    WHOLE_SCREEN: AreaPicker, "Enter", "Take the whole screen";
    CANCEL_AREA: AreaPicker, "Escape", "Cancel";

    ACCEPT_SCAN: ScanResult, "Enter", "Copy or paste";
    ACCEPT_SCAN_OTHERWISE: ScanResult, "Shift+Enter", "Copy or paste instead";
    COPY_SCAN_REST: ScanResult, "Mod+Shift+C", "Copy the other part of a code";
    OPEN_SCANNED: ScanResult, "Mod+O", "Open, write, call or search";
    SHOW_SCANNED_SECRET: ScanResult, "Mod+R", "Show or hide the password";
    SHOW_RAW: ScanResult, "Mod+U", "Show what is in the code as it is";
    EDIT_SCAN: ScanResult, "Mod+E", "Edit text";
    DELIVER_EDITED: ScanResult, "Mod+Enter", "Copy or paste";
    JOIN_LINES: ScanResult, "Mod+J", "Join lines or keep them";
    READ_AGAIN: ScanResult, "Mod+L", "Read again in another language";
    SAVE_SCAN: ScanResult, "Mod+S", "Save as";
    SCAN_ACTIONS: ScanResult, "Mod+K", "Show actions";
    CLOSE_SCAN: ScanResult, "Escape", "Close";
    CHOOSE_CAMERA: ScanCamera, "Mod+L", "Another camera";
    RESTART_CAMERA: ScanCamera, "Mod+R", "Start the camera again";
    CLOSE_CAMERA: ScanCamera, "Escape", "Close";
    MOVE_LANGUAGE_UP: ScanLanguages, "Alt+Up", "Move";
    MOVE_LANGUAGE_DOWN: ScanLanguages, "Alt+Down", "Move";
    REMOVE_LANGUAGE: ScanLanguages, "Delete", "Remove";

    OPEN_SONG: Songs, "Enter", "Open the song or listen again";
    COPY_SONG: Songs, "Mod+C", "Copy";
    COPY_SONG_LINK: Songs, "Mod+Shift+C", "Copy the link of the song";
    LISTEN_AGAIN: Songs, "Mod+R", "Recognize a song", "songs.recognize";
    SONG_ACTIONS: Songs, "Mod+K", "Show actions";
    CLOSE_SONG: Songs, "Escape", "Close";
    MOVE_SONG_WINDOW_LEFT: Songs, "Alt+Left", "Move the window";
    MOVE_SONG_WINDOW_RIGHT: Songs, "Alt+Right", "Move the window";
    MOVE_SONG_WINDOW_UP: Songs, "Alt+Up", "Move the window";
    MOVE_SONG_WINDOW_DOWN: Songs, "Alt+Down", "Move the window";
    // On the page, where Mod+K opens the palette.
    SONG_PAGE_ACTIONS: Songs, "Mod+.", "Show actions";
    SEARCH_SONGS: Songs, "Mod+F", "Search";
    REMOVE_SONG: Songs, "Delete", "Remove";
    UNDO_SONG: Songs, "Mod+Z", "Undo";
}

/// Lets the shortcuts of the user go first, in every window that is open now or later.
pub(crate) fn install(cx: &mut App) {
    // The Kit binds only Shift+F10.
    cx.bind_keys([OPEN_ITEM_MENU_TOO.bind(ShowContextMenu, None, cx)]);
    // Before the key bindings and before every view. What reads keys the same way, to record them,
    // still gets them; the lists with such a reader of their own ask `is_replaced` themselves.
    cx.intercept_keystrokes(|event, window, cx| {
        if is_replaced(&event.keystroke, cx) {
            unused_keys::undo_reaction(window, cx);
            cx.stop_propagation();
        }
    })
    .detach();
    let changes = Services::global(cx).shortcuts.subscribe();
    // Hints and warnings are all over the windows.
    bridge::deliver_to_app(changes, cx, |_, cx| cx.refresh_windows()).detach();
}

fn shortcuts(cx: &App) -> Option<&Shortcuts> {
    Services::try_global(cx).map(|services| &services.shortcuts)
}

/// Whether a shortcut of the user has these keys, so that nothing in a window may react to them.
pub fn is_replaced(keystroke: &Keystroke, cx: &App) -> bool {
    keys::shortcut_of(keystroke).is_some_and(|shortcut| has_shortcut(shortcut, cx))
}

/// The same for keys that are not pressed, but about to be shown.
pub fn has_shortcut(shortcut: Shortcut, cx: &App) -> bool {
    shortcuts(cx).is_some_and(|shortcuts| shortcuts.is_in_force(shortcut))
}

/// The same in their written form.
pub fn are_replaced(keys: &str, cx: &App) -> bool {
    keys::parse(keys).is_some_and(|shortcut| has_shortcut(shortcut, cx))
}

/// Whether the keys no longer do in this place what they did. They still do when the shortcut that
/// has them is for a command that does [the same](BuiltinKey::same_as).
pub fn is_taken_at(shortcut: Shortcut, place: Option<Where>, cx: &App) -> bool {
    shortcuts(cx).is_some_and(|shortcuts| {
        let mut owners = shortcuts.in_force_on(shortcut).into_iter();
        owners.any(|id| !does_the_same(&id, shortcut, place, ALL))
    })
}

fn does_the_same(
    id: &BindingId,
    shortcut: Shortcut,
    place: Option<Where>,
    all: &[&BuiltinKey],
) -> bool {
    let BindingId::Command(id) = id else {
        return false;
    };
    let mut here = all
        .iter()
        .filter(|key| Some(key.place) == place && key.shortcut() == Some(shortcut));
    here.any(|key| key.same_as.contains(&id.as_str()))
}

/// What a shortcut of the user took the keys from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    /// In short: "Replaces Rename in this app."
    pub text: SharedString,
    /// With the places, and how to get it back.
    pub detail: SharedString,
}

/// What this binding took its keys from, while it is in force.
pub fn replaced_by(id: &BindingId, cx: &App) -> Option<Replaced> {
    let keys = shortcuts(cx)?.keys_in_force(id);
    let command = match id {
        BindingId::Command(id) => Some(id.as_str()),
        BindingId::Owned { .. } => None,
    };
    let (own, more) = keys.split_first()?;
    let own = describe(*own, command, ALL);
    // One that it has besides its own, so the user may not expect it.
    let more = (more.iter()).filter_map(|keys| describe_more(*keys, command, ALL));
    own.into_iter().chain(more).reduce(|all, next| Replaced {
        text: format!("{} {}", all.text, next.text).into(),
        detail: format!("{} {}", all.detail, next.detail).into(),
    })
}

/// How many are named before the rest is only counted.
const MOST_NAMED: usize = 3;

fn describe(keys: Shortcut, command: Option<&str>, all: &[&BuiltinKey]) -> Option<Replaced> {
    let (named, was) = used_for(keys, command, all)?;
    let keys = keys.display_for(Platform::current());
    Some(Replaced {
        text: format!("Replaces {named} in this app.").into(),
        detail: format!(
            "In this app {keys} was for {was}. Remove this shortcut or choose other keys to get it \
             back."
        )
        .into(),
    })
}

/// The same for a further combination of a shortcut.
fn describe_more(keys: Shortcut, command: Option<&str>, all: &[&BuiltinKey]) -> Option<Replaced> {
    let (named, was) = used_for(keys, command, all)?;
    let keys = keys.display_for(Platform::current());
    Some(Replaced {
        text: format!("{keys} was for {named} in this app.").into(),
        detail: format!(
            "In this app {keys} was for {was}. It belongs to this shortcut too, as that also works \
             with more modifiers held."
        )
        .into(),
    })
}

/// What the keys do in this app: in short, and with the places.
fn used_for(
    keys: Shortcut,
    command: Option<&str>,
    all: &[&BuiltinKey],
) -> Option<(String, String)> {
    let same = |key: &BuiltinKey| command.is_some_and(|id| key.same_as.contains(&id));
    let mut found: Vec<(&str, Vec<&str>)> = Vec::new();
    let gone = all.iter().filter(|key| key.shortcut() == Some(keys));
    for key in gone.filter(|key| !same(key)) {
        let place = key.place.name();
        match found.iter_mut().find(|(title, _)| *title == key.title) {
            Some((_, places)) if places.contains(&place) => {}
            Some((_, places)) => places.push(place),
            None => found.push((key.title, vec![place])),
        }
    }
    if found.is_empty() {
        return None;
    }
    let mut named: Vec<String> = (found.iter().take(MOST_NAMED))
        .map(|(title, _)| (*title).to_owned())
        .collect();
    if found.len() > MOST_NAMED {
        named.push(format!("{} more", found.len() - MOST_NAMED));
    }
    let with_places = found.iter();
    let with_places = with_places.map(|(title, at)| format!("{title} ({})", at.join(", ")));
    Some((listed(&named), listed(&with_places.collect::<Vec<_>>())))
}

/// "A", "A and B", "A, B and C".
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    fn text(keys: &str, command: Option<&str>) -> Option<String> {
        let keys = keys::parse(keys).unwrap();
        describe(keys, command, ALL).map(|replaced| replaced.text.to_string())
    }

    #[test]
    fn every_key_can_be_pressed_and_bound() {
        for key in ALL {
            let shortcut = key.shortcut();
            assert!(shortcut.is_some(), "{}", key.keys);
            let keystroke = Keystroke::parse(keys::to_gpui(key.keys).leak()).unwrap();
            assert_eq!(keys::shortcut_of(&keystroke), shortcut, "{}", key.keys);
            assert!(key.pressed(&keystroke), "{}", key.keys);
        }
    }

    #[test]
    fn a_key_counts_only_with_its_own_modifiers() {
        for keys in ["ctrl-f2", "shift-f2", "f3", "shift"] {
            let keystroke = Keystroke::parse(keys).unwrap();
            assert!(!RENAME_SCENE.pressed(&keystroke), "{keys}");
        }
    }

    #[test]
    fn a_warning_names_what_was_there() {
        assert_eq!(
            text("F2", None).as_deref(),
            Some("Replaces Rename in this app.")
        );
        let detail = describe(keys::parse("F2").unwrap(), None, ALL).unwrap();
        assert_eq!(
            detail.detail,
            "In this app F2 was for Rename (Mixer, AI, Soundboard, Recorder, Media, viewer). Remove this \
             shortcut or choose other keys to get it back."
        );
        assert_eq!(
            text("Mod+N", None).as_deref(),
            Some("Replaces New macro, New chat, Add board and 2 more in this app.")
        );
        assert_eq!(text("F9", None), None);
        let more = describe_more(keys::parse("Shift+F6").unwrap(), None, ALL).unwrap();
        assert!(
            more.text.contains(" was for Previous ") && more.text.ends_with(" in this app."),
            "{more:?}"
        );
        assert_eq!(text("Shift+F2", None), None);
    }

    #[test]
    fn two_are_joined_and_many_are_counted() {
        const fn key(title: &'static str) -> BuiltinKey {
            BuiltinKey {
                keys: "F2",
                title,
                place: Where::Mixer,
                same_as: &[],
            }
        }
        let all = [key("A"), key("B"), key("C"), key("D"), key("E")];
        let all: Vec<_> = all.iter().collect();
        let say = |count: usize| {
            let keys = keys::parse("F2").unwrap();
            describe(keys, None, &all[..count]).unwrap().text
        };
        assert_eq!(say(2), "Replaces A and B in this app.");
        assert_eq!(say(3), "Replaces A, B and C in this app.");
        assert_eq!(say(5), "Replaces A, B, C and 2 more in this app.");
    }

    #[test]
    fn a_shortcut_for_the_same_replaces_nothing() {
        assert_eq!(text("Mod+B", Some("recorder.mark")), None);
        assert!(text("Mod+B", Some("recorder.toggle")).is_some());
        // The rest of it is still gone.
        assert_eq!(
            text("Mod+K", Some("palette.toggle")).as_deref(),
            Some("Replaces Show actions in this app.")
        );
    }

    #[test]
    fn a_hint_stays_where_the_shortcut_does_the_same() {
        let palette = BindingId::Command("palette.toggle".into());
        let keys = keys::parse("Mod+K").unwrap();
        let same = |id: &BindingId, place| does_the_same(id, keys, place, ALL);
        assert!(same(&palette, Some(Where::MainWindow)));
        assert!(!same(&palette, Some(Where::Palette)), "Show actions");
        assert!(!same(&palette, None));
        let other = BindingId::Command("recorder.mark".into());
        assert!(!same(&other, Some(Where::MainWindow)));
        let owned = BindingId::Owned {
            owner: "macros".into(),
            id: "palette.toggle".into(),
        };
        assert!(!same(&owned, Some(Where::MainWindow)));
    }

    #[test]
    fn marking_every_entry_is_listed() {
        assert_eq!(
            text("Mod+A", None).as_deref(),
            Some("Replaces Select all entries in this app.")
        );
    }

    #[test]
    fn the_keys_of_the_clipboard_actions_are_listed() {
        let in_the_list: Vec<_> = (ALL.iter())
            .filter(|key| key.place == Where::Clipboard)
            .map(|key| key.shortcut())
            .collect();
        let items = crate::clipboard::menu::tests::every_item();
        let offered: Vec<_> = (items.iter())
            .filter(|item| item.shortcut.is_some())
            .collect();
        assert_eq!(offered.len(), items.len(), "each has keys");
        for item in &offered {
            let title = &item.title;
            assert!(in_the_list.contains(&item.shortcut), "{title} is missing");
        }

        // The other way round: nothing is listed that is gone. These are not in the menu.
        let of_the_view = [
            &CLIPBOARD_ACTIONS,
            &CLIPBOARD_PAGE_ACTIONS,
            &SEARCH_CLIPBOARD,
            &NEXT_KIND,
            &PREVIOUS_KIND,
            &SAVE_ENTRY,
            &COPY_ENTRY,
            &UNDO_ENTRY,
            &MARK_ALL,
            &PICK_FIRST,
            &PICK_SECOND,
            &PICK_THIRD,
            &PICK_FOURTH,
            &PICK_FIFTH,
            &PICK_SIXTH,
            &PICK_SEVENTH,
            &PICK_EIGHTH,
            &PICK_NINTH,
        ]
        .map(|key| key.shortcut());
        for keys in in_the_list {
            let is_used =
                of_the_view.contains(&keys) || offered.iter().any(|item| item.shortcut == keys);
            assert!(is_used, "{keys:?} does nothing in the clipboard history");
        }

        // Both take their keys from here, so that a hint can go together with its key.
        let sources = [
            include_str!("clipboard/menu.rs"),
            include_str!("clipboard/view.rs"),
        ];
        for source in sources {
            let source = source.split("#[cfg(test)]").next().unwrap();
            for own in ["\"Mod+", "\"Alt+", "\"Shift+", "mod_key!"] {
                assert!(!source.contains(own), "{own} is written there");
            }
        }
    }

    #[test]
    fn the_keys_of_the_emoji_picker_say_what_they_do() {
        assert_eq!(
            text("F6", None).as_deref(),
            Some("Replaces Next part in this app.")
        );
        let detail = describe(keys::parse("Mod+R").unwrap(), None, ALL).unwrap();
        let detail = detail.detail;
        assert!(
            detail.contains("Show or hide sensitive text (Clipboard)"),
            "{detail}"
        );
        // There is one history, without tabs.
        assert_eq!(text("Mod+Shift+M", None), None);
        assert_eq!(text("Mod+Shift+D", None), None);
    }
}
