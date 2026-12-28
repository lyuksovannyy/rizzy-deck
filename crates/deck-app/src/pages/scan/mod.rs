//! Reading text and codes: the commands with their shortcuts, a place for pictures, the languages with what
//! is missing for them, and what happens to a text.
//!
//! Reading itself is in [`crate::scan`]. No program is installed from here: the page shows the command that
//! does it. The data for a language can be downloaded, if the user says so.

mod languages;
mod picture;

use super::Page;
use super::settings::SettingControl;
use crate::bridge;
use crate::scan;
use crate::services::{
    Delivery, MediaError, Request, ScanJob, ScanSettings, ScanSource, ServiceId, Services, sentence,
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
use picture::PictureArea;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::path::PathBuf;
use std::sync::Arc;

/// Reads a text on the screen. Takes `languages`, a list of tags such as `["en", "uk"]`, and `delivery`,
/// which is "copy", "paste" or "copy_and_paste" and skips the window with the result.
pub const SCAN_TEXT: &str = "scan.text";
/// Reads a QR code or a barcode on the screen.
pub const SCAN_CODE: &str = "scan.code";
/// Reads a text in the picture that was copied. Takes what [`SCAN_TEXT`] takes.
pub const SCAN_COPIED_TEXT: &str = "scan.text_clipboard";
/// Reads a code in the picture that was copied.
pub const SCAN_COPIED_CODE: &str = "scan.code_clipboard";
/// Reads a text in an image file. Takes what [`SCAN_TEXT`] takes, and `path`; without that the user chooses.
pub const SCAN_FILE_TEXT: &str = "scan.text_file";
/// Reads a code in an image file. Takes `path`.
pub const SCAN_FILE_CODE: &str = "scan.code_file";
/// Reads a code in front of a camera.
pub const SCAN_CAMERA_CODE: &str = "scan.code_camera";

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
    picture: Entity<PictureArea>,
    shortcuts: [Entity<ShortcutField>; 3],
    controls: Vec<(SharedString, SharedString, Entity<SettingControl>)>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl Page for ScanPage {
    const ID: &'static str = "scan";
    const TITLE: &'static str = "Scan";
    const ICON: &'static str = "scan-text";
    const TAKES_FILES: bool = true;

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
            picture: cx.new(PictureArea::new),
            shortcuts: [
                field("Copy text from the screen", SCAN_TEXT, window, cx),
                field("Scan a code on the screen", SCAN_CODE, window, cx),
                field("Scan a code with the camera", SCAN_CAMERA_CODE, window, cx),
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

    /// The place for a picture.
    pub fn picture(&self) -> &Entity<PictureArea> {
        &self.picture
    }

    fn render_command(
        &self,
        index: usize,
        title: &'static str,
        about: &'static str,
        cx: &App,
    ) -> AnyElement {
        let screen = ScanSource::Screen;
        let (id, name, job) = match index {
            0 => ("scan-text-now", "scan-text", (Wanted::Text, screen)),
            1 => ("scan-code-now", "scan-qr-code", (Wanted::Code, screen)),
            _ => (
                "scan-camera-now",
                "webcam",
                (Wanted::Code, ScanSource::Camera),
            ),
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
                    .on_click(move |_, _, cx| {
                        let (wanted, source) = job.clone();
                        scan::begin(ScanJob::of(wanted, source), cx);
                    }),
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
        let camera = vec![self.render_command(
            2,
            "Scan a QR code or barcode with the camera",
            "Hold it in front of the camera. The camera is on only while its window is open.",
            cx,
        )];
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
                    .child(setting_group("From the camera", camera, cx))
                    .child(self.picture.clone())
                    .child(self.languages.clone())
                    .child(setting_group("Text that was read", settings, cx)),
            )
            .vertical_scrollbar(&self.scroll);
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let is_over = event.bounds.contains(&event.event.position);
                    (this.picture).update(cx, |area, cx| area.set_target(is_over, cx));
                }),
            )
            // They left the window, about which no move tells.
            .on_file_drop_exit(cx.listener(|this, _, _, cx| {
                (this.picture).update(cx, |area, cx| area.set_target(false, cx));
            }))
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                (this.picture).update(cx, |area, cx| area.drop_files(files.paths(), cx));
            }))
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

/// The arguments of [`SCAN_FILE_TEXT`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct FileTextArgs {
    languages: Option<Vec<String>>,
    delivery: Option<Delivery>,
    path: Option<PathBuf>,
}

/// The arguments of [`SCAN_CODE`], [`SCAN_COPIED_CODE`] and [`SCAN_CAMERA_CODE`]: none.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct CodeArgs {}

/// The arguments of [`SCAN_FILE_CODE`].
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct FileCodeArgs {
    path: Option<PathBuf>,
}

fn args<T: DeserializeOwned + Default>(invocation: &Invocation) -> Result<T, CommandError> {
    match invocation.args.is_null() {
        true => Ok(T::default()),
        false => invocation.parse_args(),
    }
}

/// A path from somewhere else would mean another file here.
fn file(path: Option<PathBuf>, invocation: &Invocation) -> Result<ScanSource, CommandError> {
    match path {
        Some(path) if !path.is_absolute() => {
            Err(invocation.invalid_args("path has to begin at the root of the disk"))
        }
        path => Ok(ScanSource::File(path)),
    }
}

fn text_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    text_job_of(args(invocation)?, ScanSource::Screen, invocation)
}

fn copied_text_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    text_job_of(args(invocation)?, ScanSource::Clipboard, invocation)
}

fn file_text_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    let FileTextArgs {
        languages,
        delivery,
        path,
    } = args(invocation)?;
    let args = TextArgs {
        languages,
        delivery,
    };
    text_job_of(args, file(path, invocation)?, invocation)
}

fn text_job_of(
    args: TextArgs,
    source: ScanSource,
    invocation: &Invocation,
) -> Result<ScanJob, CommandError> {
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
        ..ScanJob::of(Wanted::Text, source)
    })
}

fn code_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    let CodeArgs {} = args(invocation)?;
    Ok(ScanJob::new(Wanted::Code))
}

fn copied_code_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    let CodeArgs {} = args(invocation)?;
    Ok(ScanJob::of(Wanted::Code, ScanSource::Clipboard))
}

fn camera_code_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    let CodeArgs {} = args(invocation)?;
    Ok(ScanJob::of(Wanted::Code, ScanSource::Camera))
}

fn file_code_job(invocation: &Invocation) -> Result<ScanJob, CommandError> {
    let FileCodeArgs { path } = args(invocation)?;
    Ok(ScanJob::of(Wanted::Code, file(path, invocation)?))
}

/// The words by which the commands for texts and for codes are found.
const TEXT_WORDS: [&str; 6] = [
    "ocr",
    "recognize",
    "extract",
    "picture",
    "image",
    "screenshot",
];
const CODE_WORDS: [&str; 6] = ["qr", "barcode", "wifi", "link", "otp", "read"];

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
            .with_keywords(TEXT_WORDS),
        text_job,
    );
    add(
        Command::new(SCAN_CODE, "Scan a QR Code on the Screen")
            .with_subtitle("Barcodes, too. A macro does not wait for it")
            .with_icon("scan-qr-code")
            .with_keywords(CODE_WORDS),
        code_job,
    );
    add(
        Command::new(SCAN_COPIED_TEXT, "Copy Text from the Copied Picture")
            .with_subtitle("The picture on the clipboard, or a copied image file")
            .with_icon("scan-text")
            .with_keywords(TEXT_WORDS),
        copied_text_job,
    );
    add(
        Command::new(SCAN_COPIED_CODE, "Scan a QR Code in the Copied Picture")
            .with_subtitle("The picture on the clipboard, or a copied image file")
            .with_icon("scan-qr-code")
            .with_keywords(CODE_WORDS),
        copied_code_job,
    );
    add(
        Command::new(SCAN_FILE_TEXT, "Copy Text from an Image File\u{2026}")
            .with_subtitle("PNG, JPEG, WebP, BMP, TIFF or GIF")
            .with_icon("file-scan")
            .with_keywords(TEXT_WORDS),
        file_text_job,
    );
    add(
        Command::new(SCAN_FILE_CODE, "Scan a QR Code in an Image File\u{2026}")
            .with_subtitle("PNG, JPEG, WebP, BMP, TIFF or GIF")
            .with_icon("file-scan")
            .with_keywords(CODE_WORDS),
        file_code_job,
    );
    add(
        Command::new(SCAN_CAMERA_CODE, "Scan a QR Code with the Camera")
            .with_subtitle("Barcodes, too. The camera is on only while its window is open")
            .with_icon("qr-code")
            .with_keywords(CODE_WORDS.into_iter().chain(["webcam"])),
        camera_code_job,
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
        let args = json!({"languages": ["en"], "delivery": "copy"});
        let copied = run(SCAN_COPIED_TEXT, args).unwrap();
        assert_eq!(copied.source, ScanSource::Clipboard);
        assert_eq!(copied.languages.unwrap(), [Tag::new("en")]);
        let copied = run(SCAN_COPIED_CODE, json!(null)).unwrap();
        assert_eq!(copied, ScanJob::of(Wanted::Code, ScanSource::Clipboard));
        let camera = run(SCAN_CAMERA_CODE, json!(null)).unwrap();
        assert_eq!(camera, ScanJob::of(Wanted::Code, ScanSource::Camera));
        assert_eq!(run(SCAN_CAMERA_CODE, json!({"camera": "x"})), None);
        let root = if cfg!(windows) { "C:\\a.png" } else { "/a.png" };
        for (id, wanted) in [
            (SCAN_FILE_TEXT, Wanted::Text),
            (SCAN_FILE_CODE, Wanted::Code),
        ] {
            let file = run(id, json!({"path": root})).unwrap();
            let expected = ScanSource::File(Some(root.into()));
            assert_eq!(file, ScanJob::of(wanted, expected));
            let chosen = run(id, json!(null)).unwrap();
            assert_eq!(chosen, ScanJob::of(wanted, ScanSource::File(None)));
            assert_eq!(run(id, json!({"path": "a.png"})), None);
            assert_eq!(run(id, json!({"file": root})), None);
        }
        for id in [
            SCAN_TEXT,
            SCAN_CODE,
            SCAN_COPIED_TEXT,
            SCAN_COPIED_CODE,
            SCAN_FILE_TEXT,
            SCAN_FILE_CODE,
            SCAN_CAMERA_CODE,
        ] {
            let command = services.commands.get(id).unwrap();
            assert_eq!(command.default_shortcut, None);
        }
    }
}
