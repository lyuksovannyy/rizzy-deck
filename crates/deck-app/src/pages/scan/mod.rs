//! Reading text and codes: the commands with their shortcuts, the languages with what is missing for them,
//! and what happens to a text.
//!
//! Reading itself starts with a command, see [`crate::scan`]. Nothing is installed from here: the page
//! shows the command that does it.

mod languages;

use super::Page;
use super::settings::SettingControl;
use crate::bridge;
use crate::scan;
use crate::services::{
    Delivery, MediaError, Request, ScanJob, ScanSettings, ServiceId, Services, sentence,
};
use crate::shell::Wanted;
use crate::theme::{ActiveTokens as _, text, u};
use crate::ui::{
    ICON_GAP, Named as _, PageScaffold, ROW_INSET, SettingRow, ShortcutField, icon, setting_group,
};
use deck_core::command::{Command, CommandError, Invocation};
use deck_core::settings::Section as _;
use deck_vision::language::Tag;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::*;
use languages::LanguageList;
use serde::Deserialize;
use std::sync::Arc;

/// Reads a text on the screen. Takes `languages`, a list of tags such as `["en", "uk"]`, and `delivery`,
/// which is "copy", "paste" or "copy_and_paste" and skips the window with the result.
pub const SCAN_TEXT: &str = "scan.text";
/// Reads a QR code or a barcode on the screen.
pub const SCAN_CODE: &str = "scan.code";

/// The category of the commands.
const CATEGORY: &str = "Scan";

/// The languages somebody wanted to read a text in and could not. It may be that none was chosen.
#[derive(Default)]
struct Asked(Option<Vec<Tag>>);

impl Global for Asked {}

/// Opens the page and says what is needed first to read these languages, which need not be those in the
/// settings.
pub fn ask_for_languages(wanted: Vec<Tag>, cx: &mut App) {
    cx.set_global(Asked(Some(wanted)));
    Services::global(cx).request(Request::OpenPage(ScanPage::ID.into()));
}

/// The page's view.
pub struct ScanPage {
    languages: Entity<LanguageList>,
    shortcuts: [Entity<ShortcutField>; 2],
    controls: Vec<(SharedString, SharedString, Entity<SettingControl>)>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Page for ScanPage {
    const ID: &'static str = "scan";
    const TITLE: &'static str = "Scan";
    const ICON: &'static str = "scan-text";

    fn install(cx: &mut App) {
        cx.default_global::<Asked>();
        languages::bind_keys(cx);
        register(Services::global(cx));
    }

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let services = Services::global(cx).clone();
        cx.observe_global_in::<Asked>(window, |this, window, cx| this.take_asked(window, cx))
            .detach();
        let settings = services.settings.all_descriptors().into_iter();
        // The list has a place of its own.
        let ours = settings.filter(|setting| {
            setting.section == ScanSettings::NAME && setting.id != "scan.languages"
        });
        let controls = ours
            .map(|setting| {
                let (title, about) = (setting.title.clone(), setting.description.clone());
                let control = cx.new(|cx| SettingControl::new(setting, window, cx));
                // A value that is refused shows why.
                cx.observe(&control, |_, _, cx| cx.notify()).detach();
                (title.into(), about.into(), control)
            })
            .collect();
        bridge::deliver(
            services.settings.subscribe(),
            cx,
            |this: &mut Self, _, cx| {
                for (.., control) in &this.controls {
                    control.update(cx, |_, cx| cx.notify());
                }
                this.languages.update(cx, |list, cx| list.reload(cx));
            },
        )
        .detach();
        bridge::deliver(services.changes(), cx, |this: &mut Self, changed, cx| {
            if changed.contains(&ServiceId::Scan) {
                this.languages.update(cx, |list, cx| list.check(cx));
            }
        })
        .detach();
        // The user may have installed something in the meantime.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.languages.update(cx, |list, cx| list.check(cx));
            }
        })
        .detach();
        let field = |title: &'static str, id: &str, window: &mut Window, cx: &mut App| {
            ShortcutField::for_command(title, id.into(), window, cx)
        };
        let mut this = Self {
            languages: cx.new(LanguageList::new),
            shortcuts: [
                field("Copy text from the screen", SCAN_TEXT, window, cx),
                field("Scan a code on the screen", SCAN_CODE, window, cx),
            ],
            controls,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        this.take_asked(window, cx);
        this
    }

    fn shown(&mut self, visible: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.languages.update(cx, |list, cx| match visible {
            true => list.check(cx),
            false => list.set_asked(None, cx),
        });
    }

    fn initial_focus(&self) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl ScanPage {
    fn take_asked(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // Looked at first, as each change of it leads here.
        if cx.global::<Asked>().0.is_some() {
            let asked = cx.global_mut::<Asked>().0.take();
            self.languages
                .update(cx, |list, cx| list.set_asked(asked, cx));
            self.scroll = ScrollHandle::new();
            cx.notify();
        }
    }

    /// The list of languages.
    pub fn languages(&self) -> &Entity<LanguageList> {
        &self.languages
    }

    fn render_command(
        &self,
        index: usize,
        title: &'static str,
        about: &'static str,
        cx: &App,
    ) -> AnyElement {
        let (id, wanted, name) = match index {
            0 => ("scan-text-now", Wanted::Text, "scan-text"),
            _ => ("scan-code-now", Wanted::Code, "scan-qr-code"),
        };
        let field = self.shortcuts[index].clone();
        let color = cx.tokens().text_secondary;
        let control = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(u(8.0))
            .child(field.clone())
            .child(
                Button::new(id)
                    .outline()
                    .small()
                    .icon(icon(name, 14.0, color))
                    .named("Scan Now")
                    .on_click(move |_, _, cx| scan::begin(ScanJob::new(wanted), cx)),
            );
        SettingRow::new(format!("row-{id}"), title, about)
            .menu(move |menu, cx| ShortcutField::menu(&field, menu, cx))
            .render(control, cx)
    }
}

impl Render for ScanPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let commands = vec![
            self.render_command(
                0,
                "Copy text from the screen",
                "Drag over it. What was read is shown before it is copied, unless you turn that off below.",
                cx,
            ),
            self.render_command(
                1,
                "Scan a QR code or barcode on the screen",
                "Links, Wi-Fi networks, one-time passwords and text. It needs nothing else.",
                cx,
            ),
        ];
        let settings = (self.controls.iter())
            .map(|(title, about, control)| {
                let (error, wide) = {
                    let control = control.read(cx);
                    (control.error(), control.is_wide())
                };
                SettingRow::new(format!("row-{title}"), title.clone(), about.clone())
                    .error(error)
                    .wide(wide)
                    .menu({
                        let control = control.clone();
                        move |menu, cx| SettingControl::menu(&control, menu, cx)
                    })
                    .render(control.clone(), cx)
            })
            .collect();
        let services = Services::global(cx);
        let problem = match services.media.can_take_still() {
            Err(MediaError::Capture(error)) => Some(sentence(&error.to_string())),
            _ => None,
        };
        let tokens = cx.tokens();
        let problem = problem.map(|problem| {
            div()
                .id("scan-no-screen")
                .role(Role::Alert)
                .aria_label(problem.clone())
                .test_support()
                .flex()
                .items_start()
                .gap(u(ICON_GAP))
                .px(u(ROW_INSET))
                .py(u(8.0))
                .line_height(u(20.0))
                .child(div().h(u(20.0)).flex().items_center().child(icon(
                    "triangle-alert",
                    16.0,
                    tokens.warning,
                )))
                .child(div().flex_1().min_w_0().child(problem))
        });
        let content = div()
            .size_full()
            .relative()
            .text_size(u(text::BODY))
            .text_color(cx.tokens().text)
            .child(
                div()
                    .id("scan-page")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(u(8.0))
                    .pt(u(4.0))
                    .children(problem)
                    .child(setting_group("From the screen", commands, cx))
                    .child(self.languages.clone())
                    .child(setting_group("Text that was read", settings, cx)),
            )
            .vertical_scrollbar(&self.scroll);
        div()
            .size_full()
            .track_focus(&self.focus)
            .child(PageScaffold::new(Self::TITLE).content(content))
    }
}

/// The arguments of [`SCAN_TEXT`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct TextArgs {
    languages: Option<Vec<String>>,
    delivery: Option<Delivery>,
}

/// The arguments of [`SCAN_CODE`]: none.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct CodeArgs {}

fn text_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    let args: TextArgs = match invocation.args.is_null() {
        true => TextArgs::default(),
        false => invocation.parse_args()?,
    };
    let mut languages = None;
    if let Some(wanted) = args.languages {
        if wanted.is_empty() {
            return Err(invocation.invalid_args("languages is empty"));
        }
        let tags: Vec<Tag> = wanted.iter().map(|tag| Tag::new(tag)).collect();
        if let Some(unknown) = tags.iter().find(|tag| tag.language().is_none()) {
            let reason = format!("there is no language {:?}", unknown.as_str());
            return Err(invocation.invalid_args(reason));
        }
        languages = Some(tags);
    }
    Ok(ScanJob {
        languages,
        delivery: args.delivery,
        ..ScanJob::new(Wanted::Text)
    })
}

fn code_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    if !invocation.args.is_null() {
        let CodeArgs {} = invocation.parse_args()?;
    }
    Ok(ScanJob::new(Wanted::Code))
}

fn register(services: &Services) {
    type Read = fn(&Invocation) -> Result<ScanJob, CommandError>;
    let add = |command: Command, read: Read| {
        let requests = services.requests();
        services.commands.register(
            command.with_category(CATEGORY),
            Arc::new(move |invocation: &Invocation| {
                let job = read(invocation)?;
                (requests.send(Request::Scan(job))).map_err(CommandError::failed)
            }),
        );
    };
    add(
        Command::new(SCAN_TEXT, "Copy Text from the Screen")
            .with_subtitle("Drag over it. A macro does not wait for the text")
            .with_icon("scan-text")
            .with_keywords([
                "ocr",
                "recognize",
                "extract",
                "picture",
                "image",
                "screenshot",
            ]),
        text_job,
    );
    add(
        Command::new(SCAN_CODE, "Scan a QR Code on the Screen")
            .with_subtitle("Barcodes, too. A macro does not wait for it")
            .with_icon("scan-qr-code")
            .with_keywords(["qr", "barcode", "wifi", "link", "otp", "read"]),
        code_job,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::paths::Paths;
    use deck_core::serde_json::json;
    use deck_core::settings::SettingsStore;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn the_commands_take_what_they_know_and_nothing_else() {
        let (services, requests) =
            Services::new(Paths::with_root("/nowhere"), SettingsStore::in_memory());
        register(&services);
        let run = |id: &str, args| {
            let done = services.commands.invoke(&Invocation::with_args(id, args));
            match (done, requests.try_recv()) {
                (Ok(()), Ok(Request::Scan(job))) => Some(job),
                (Err(CommandError::InvalidArgs { .. }), Err(_)) => None,
                (done, request) => panic!("{done:?}, {request:?}"),
            }
        };
        let plain = run(SCAN_TEXT, json!(null)).unwrap();
        assert_eq!(plain, ScanJob::new(Wanted::Text));
        assert_eq!(run(SCAN_TEXT, json!({})).unwrap(), plain);
        let args = json!({"languages": ["uk-UA", "en"], "delivery": "copy_and_paste"});
        let job = run(SCAN_TEXT, args).unwrap();
        assert_eq!(job.languages.unwrap(), ["uk", "en"].map(Tag::new));
        assert_eq!(job.delivery, Some(Delivery::CopyAndPaste));
        for wrong in [
            json!({"languages": []}),
            json!({"languages": ["klingon"]}),
            json!({"delivery": "shout"}),
            json!({"path": "/etc/passwd"}),
        ] {
            assert_eq!(run(SCAN_TEXT, wrong), None);
        }
        let code = run(SCAN_CODE, json!(null)).unwrap();
        assert_eq!(code, ScanJob::new(Wanted::Code));
        assert_eq!(run(SCAN_CODE, json!({"delivery": "copy"})), None);
        for id in [SCAN_TEXT, SCAN_CODE] {
            let command = services.commands.get(id).unwrap();
            assert_eq!(command.default_shortcut, None);
        }
    }
}
