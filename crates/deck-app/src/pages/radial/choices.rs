//! What an item can do and look like: the commands there are, icons, emoji, and a menu to start
//! with.

use crate::assets::Assets;
use crate::services::Services;
use deck_core::command::{Command, CommandRegistry, Invocation};
use deck_core::fuzzy::{FuzzyMatcher, rank};
use deck_core::serde_json::json;
use deck_radial::{Icon, RadialItem, RadialMenu, RadialPage};
use gpui_kit::{AssetSource as _, SharedString};
use std::sync::OnceLock;

/// The command that changes the scene, and takes the scene as its argument.
const SWITCH: &str = "scene.switch";

/// Something an item can do.
#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    /// What it is called in the list, and at first on the ring.
    pub title: String,
    /// The category and what else there is to say.
    pub detail: String,
    /// The Lucide name of its icon.
    pub icon: Option<String>,
    /// What runs.
    pub invocation: Invocation,
    /// What the search looks at.
    words: String,
}

impl Action {
    fn of(command: &Command) -> Self {
        let detail = [command.category.as_str(), command.subtitle.as_str()];
        let detail: Vec<_> = detail.into_iter().filter(|part| !part.is_empty()).collect();
        Self {
            title: command.title.clone(),
            detail: detail.join(" \u{b7} "),
            icon: (command.icon.clone()).filter(|icon| has_icon(icon)),
            invocation: Invocation::new(command.id.clone()),
            words: format!(
                "{} {} {}",
                command.title,
                command.category,
                command.keywords.join(" ")
            ),
        }
    }

    /// A new item that does this.
    pub fn item(&self) -> RadialItem {
        let item = RadialItem::new(self.title.clone(), self.invocation.clone());
        match &self.icon {
            Some(icon) => item.with_icon(Icon::Lucide(icon.clone())),
            None => item,
        }
    }
}

/// What the middle of a ring does if it has no action.
pub fn cancel() -> Action {
    Action {
        title: "Cancel".into(),
        detail: "Closes the menu".into(),
        icon: Some("x".into()),
        invocation: Invocation::new("radial.cancel"),
        words: "Cancel close nothing".into(),
    }
}

/// Everything an item can do, by category. Sounds, boards and macros have commands of their own;
/// the scenes, which are arguments of one, are added here.
pub fn actions(services: &Services) -> Vec<Action> {
    let mut commands = services.commands.list();
    commands.retain(|command| !command.needs_args);
    commands.sort_by_key(|command| {
        // The commands of this feature would open a menu from a menu, so they come last.
        let is_ours = command.id.is_under("radial");
        (is_ours, command.category.to_lowercase())
    });
    let mut actions: Vec<_> = commands.iter().map(Action::of).collect();
    if let Ok(recorder) = services.recorder.handle() {
        let switch =
            (actions.iter()).position(|action| action.invocation.command.as_str() == SWITCH);
        if let Some(place) = switch {
            let scenes = recorder.scenes();
            let scenes = scenes.scenes.iter().map(|scene| Action {
                title: scene.name.clone(),
                detail: "Recorder \u{b7} Switch to this scene".into(),
                icon: Some("clapperboard".into()),
                invocation: Invocation::with_args(SWITCH, json!({ "scene": scene.id })),
                words: format!("{} switch scene recorder", scene.name),
            });
            actions.splice(place + 1..place + 1, scenes);
        }
    }
    actions
}

/// The actions that match, best first.
pub fn search_actions(query: &str, actions: &[Action]) -> Vec<Action> {
    rank(query.trim(), actions, |action| action.words.as_str())
        .into_iter()
        .map(|found| found.item.clone())
        .collect()
}

/// What an invocation is called: the title of its command, or its id if there is none (any more).
pub fn title_of(invocation: &Invocation, commands: &CommandRegistry) -> Result<String, String> {
    match commands.get(invocation.command.as_str()) {
        Some(command) => Ok(command.title),
        None => Err(invocation.command.to_string()),
    }
}

/// Every Lucide icon, by name.
pub fn icons() -> &'static [SharedString] {
    static ICONS: OnceLock<Vec<SharedString>> = OnceLock::new();
    ICONS.get_or_init(|| {
        let files = Assets.list("icons/").unwrap_or_default();
        let mut names: Vec<_> = (files.iter())
            .filter_map(|file| {
                let name = file.strip_prefix("icons/").unwrap_or(file);
                Some(SharedString::from(name.strip_suffix(".svg")?.to_owned()))
            })
            .collect();
        names.sort();
        names
    })
}

fn has_icon(name: &str) -> bool {
    (icons().binary_search_by(|icon| icon.as_ref().cmp(name))).is_ok()
}

/// Shown first, before anything is typed: what people put on such a menu.
const POPULAR: &[&str] = &[
    "volume-2",
    "volume-x",
    "mic",
    "mic-off",
    "megaphone",
    "music",
    "audio-lines",
    "headphones",
    "circle-dot",
    "square",
    "play",
    "pause",
    "skip-forward",
    "rewind",
    "bookmark",
    "clapperboard",
    "video",
    "webcam",
    "camera",
    "monitor",
    "gamepad-2",
    "swords",
    "shield",
    "crosshair",
    "heart",
    "star",
    "zap",
    "flame",
    "bomb",
    "skull",
    "ghost",
    "face-slightly-smiling",
    "face-grinning",
    "face-slightly-frowning",
    "thumbs-up",
    "thumbs-down",
    "keyboard",
    "mouse",
    "globe",
    "search",
    "folder",
    "terminal",
    "settings",
    "lock",
    "power",
    "bell",
    "message-circle",
    "phone-off",
];

/// Emoji with words to find them by. Any other can be typed or pasted into the search.
const EMOJI: &[(&str, &str)] = &[
    ("😀", "grin happy smile"),
    ("😂", "joy laugh tears"),
    ("🤣", "rofl laugh"),
    ("😊", "smile blush"),
    ("😍", "love heart eyes"),
    ("😎", "cool sunglasses"),
    ("🤔", "think hmm"),
    ("😐", "neutral"),
    ("🙄", "eye roll"),
    ("😴", "sleep"),
    ("😭", "cry sad"),
    ("😡", "angry rage"),
    ("🤯", "mind blown"),
    ("😱", "scream fear"),
    ("🥳", "party celebrate"),
    ("🤡", "clown"),
    ("💀", "skull dead"),
    ("👻", "ghost"),
    ("👽", "alien"),
    ("🤖", "robot voice"),
    ("💩", "poop"),
    ("👍", "thumbs up yes"),
    ("👎", "thumbs down no"),
    ("👏", "clap applause"),
    ("👋", "wave hello bye"),
    ("🙏", "please thanks"),
    ("💪", "strong muscle"),
    ("🤝", "handshake deal"),
    ("👀", "eyes look"),
    ("💖", "heart love"),
    ("💔", "broken heart"),
    ("🔥", "fire hot"),
    ("⭐", "star favorite"),
    ("✨", "sparkles"),
    ("⚡", "lightning fast"),
    ("💥", "boom explosion"),
    ("🎉", "party tada"),
    ("🎈", "balloon"),
    ("🏆", "trophy win"),
    ("🥇", "gold medal first"),
    ("🎯", "target aim"),
    ("🎮", "game controller"),
    ("🎲", "dice random"),
    ("🃏", "joker card"),
    ("🎵", "music note"),
    ("🎶", "music notes"),
    ("🎤", "microphone sing"),
    ("🎧", "headphones"),
    ("🎸", "guitar"),
    ("🥁", "drum"),
    ("🎺", "trumpet"),
    ("📯", "horn airhorn"),
    ("🎬", "clapper scene movie"),
    ("🎥", "camera record"),
    ("📷", "photo camera"),
    ("📺", "tv screen"),
    ("💻", "laptop computer"),
    ("⌨️", "keyboard"),
    ("🖱️", "mouse"),
    ("📞", "phone call"),
    ("🔔", "bell notification"),
    ("🔕", "mute bell"),
    ("🔊", "loud volume"),
    ("🔇", "mute silent"),
    ("🔒", "lock"),
    ("🔑", "key"),
    ("🔧", "wrench tool"),
    ("🔨", "hammer build"),
    ("⚙️", "settings gear"),
    ("💣", "bomb"),
    ("🔫", "gun water"),
    ("🗡️", "sword dagger"),
    ("🛡️", "shield defend"),
    ("🏹", "bow arrow"),
    ("🧪", "potion"),
    ("💊", "pill heal"),
    ("🩹", "bandage heal"),
    ("🍺", "beer"),
    ("☕", "coffee break"),
    ("🍕", "pizza food"),
    ("🍿", "popcorn"),
    ("🚀", "rocket launch"),
    ("🚗", "car drive"),
    ("✈️", "plane fly"),
    ("🏠", "home house"),
    ("🌍", "world globe"),
    ("☀️", "sun day"),
    ("🌙", "moon night"),
    ("🌧️", "rain"),
    ("❄️", "snow cold"),
    ("🌈", "rainbow"),
    ("🐶", "dog"),
    ("🐱", "cat meow"),
    ("🐸", "frog"),
    ("🦆", "duck quack"),
    ("🐐", "goat"),
    ("🦄", "unicorn"),
    ("💰", "money"),
    ("💎", "gem diamond"),
    ("⏰", "alarm clock"),
    ("⏳", "hourglass wait"),
    ("✅", "check done yes"),
    ("❌", "cross no"),
    ("❓", "question"),
    ("❗", "exclamation"),
    ("⛔", "stop forbidden"),
    ("🚩", "flag red"),
    ("📌", "pin"),
    ("📝", "note write"),
    ("🗑️", "trash delete"),
    ("🛑", "stop sign"),
];

/// The icons and emoji for what was typed. Text that is no word is an icon itself.
pub fn search_icons(query: &str) -> Vec<Icon> {
    let query = query.trim();
    let emoji = EMOJI.iter().map(|(emoji, _)| Icon::Emoji((*emoji).into()));
    if query.is_empty() {
        let popular = POPULAR.iter().map(|name| Icon::Lucide((*name).into()));
        let rest = icons()
            .iter()
            .filter(|name| !POPULAR.contains(&name.as_ref()));
        return popular
            .chain(emoji)
            .chain(rest.map(|name| Icon::Lucide(name.to_string())))
            .collect();
    }
    if !query.is_ascii() && query.chars().count() <= 8 {
        return vec![Icon::Emoji(query.to_owned())];
    }
    let dashed = query.to_lowercase().replace(' ', "-");
    // Words in the name, not letters strewn over it: with so many icons those are noise.
    let mut names: Vec<_> = (icons().iter())
        .filter(|name| name.contains(&dashed))
        .collect();
    names.sort_by_key(|name| (**name != dashed, !name.starts_with(&dashed), name.len()));
    let matcher = FuzzyMatcher::new(query);
    let found = EMOJI.iter().filter(|(_, words)| {
        let mut words = words.split(' ');
        words.any(|word| word.starts_with(&query.to_lowercase()) || matcher.is_empty())
    });
    let found = found.map(|(emoji, _)| Icon::Emoji((*emoji).into()));
    let names = names.into_iter().map(|name| Icon::Lucide(name.to_string()));
    names.chain(found).collect()
}

/// A menu of what most people want within reach, as far as the commands exist.
pub fn starter(commands: &CommandRegistry) -> RadialMenu {
    let pages = [
        (
            "Quick actions",
            &[
                ("Stop sounds", "volume-x", "soundboard.stop_all"),
                ("Record", "circle-dot", "recorder.toggle"),
                ("Save replay", "rewind", "recorder.save_replay"),
                ("Set a mark", "bookmark", "recorder.mark"),
                ("Next scene", "clapperboard", "scene.switch"),
                ("Camera", "webcam", "vcam.toggle"),
                ("Mute mic", "mic-off", "microphone.toggle_mute"),
                ("Stop macros", "circle-stop", "macros.stop_all"),
            ][..],
        ),
        (
            "Tools",
            &[
                ("Palette", "search", "palette.toggle"),
                ("Next board", "music", "soundboard.board.next"),
                ("Pause", "pause", "recorder.pause"),
                ("Replay on/off", "timer-reset", "recorder.toggle_replay"),
            ][..],
        ),
    ];
    let mut menu = RadialMenu::new("Quick menu");
    let pages: Vec<_> = pages
        .into_iter()
        .filter_map(|(name, wanted)| {
            let items: Vec<_> = (wanted.iter())
                .filter(|(_, _, command)| commands.get(command).is_some())
                .map(|(label, icon, command)| {
                    RadialItem::new(*label, Invocation::new(*command))
                        .with_icon(Icon::Lucide((*icon).to_owned()))
                })
                .map(Some)
                .collect();
            let mut page = RadialPage::new(name);
            page.slots = items.try_into().ok()?;
            Some(page)
        })
        .collect();
    if let Some(first) = pages.first() {
        menu.initial_page = first.id.clone();
        menu.pages = pages;
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn named_icons_exist() {
        for name in POPULAR {
            assert!(has_icon(name), "{name}");
        }
        assert!(icons().len() > 1000);
        assert!(!has_icon("nope"));
    }

    #[test]
    fn icons_are_found_by_word() {
        let lucide = |name: &str| Icon::Lucide(name.into());
        assert_eq!(search_icons("mic off")[0], lucide("mic-off"));
        assert_eq!(search_icons("play")[0], lucide("play"));
        assert!(search_icons("airhorn").contains(&Icon::Emoji("📯".into())));
        assert_eq!(search_icons("🦖"), [Icon::Emoji("🦖".into())]);
        assert_eq!(search_icons("zzzz"), []);
        assert_eq!(search_icons("").len(), icons().len() + EMOJI.len());
    }

    #[test]
    fn the_first_menu_only_has_what_works() {
        let commands = CommandRegistry::new();
        // Nothing to offer still makes a menu that can be filled.
        assert_eq!(starter(&commands).pages.len(), 1);
        for id in ["recorder.toggle", "palette.toggle", "soundboard.stop_all"] {
            commands.register(Command::new(id, id), Arc::new(|_: &_| Ok(())));
        }
        let menu = starter(&commands);
        assert_eq!(menu.pages.len(), 2);
        assert_eq!(menu.pages[0].slots.len(), 2);
        assert_eq!(menu.start_index(None), 0);
        for (_, item) in menu.pages.iter().flat_map(|page| page.slots.items()) {
            assert!(commands.get(item.action.command.as_str()).is_some());
            let Some(Icon::Lucide(icon)) = &item.icon else {
                panic!("{item:?} has no icon");
            };
            assert!(has_icon(icon), "{icon}");
        }
    }
}
