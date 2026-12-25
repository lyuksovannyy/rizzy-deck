//! What an extension may do, shown before it is enabled.

use super::detail::{Note, byline, lines, permissions, section};
use super::{Asked, Choice, ExtensionsPage, button};
use crate::services::{Services, sentence};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::ROW_INSET;
use deck_ext::manifest::MANIFEST_FILE;
use deck_ext::{ExtensionHost, Manifest, runs_scripts};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where the extension under review comes from.
#[derive(Clone)]
enum Origin {
    /// A folder it is copied from, and the version that this replaces.
    Folder {
        folder: PathBuf,
        replaces: Option<String>,
    },
    /// It is installed, and off.
    Installed,
}

/// An extension the user decides about. The host approves what a manifest asks for as a whole, so
/// what is shown here has to be what is enabled in the end.
pub(super) struct Review {
    manifest: Arc<Manifest>,
    origin: Origin,
    pub focus: FocusHandle,
}

impl Review {
    pub(super) fn to_enable(manifest: Arc<Manifest>, cx: &App) -> Self {
        Self {
            manifest,
            origin: Origin::Installed,
            focus: cx.focus_handle(),
        }
    }
}

/// Reads the manifest in `folder`, and finds out which installed version it would replace.
fn inspect(host: &ExtensionHost, folder: &Path) -> Result<(Manifest, Option<String>), String> {
    if !folder.join(MANIFEST_FILE).is_file() {
        return Err(format!(
            "There is no {MANIFEST_FILE} in {}. Choose the folder that has it.",
            folder.display()
        ));
    }
    let manifest = Manifest::load(folder).map_err(|error| {
        format!(
            "The extension in {} cannot be installed: {error}",
            folder.display()
        )
    })?;
    let old = host.extension(&manifest.id);
    if old.as_ref().is_some_and(|old| old.is_builtin()) {
        return Err(format!(
            "The id \u{201c}{}\u{201d} belongs to an extension that is part of rizzy-deck. \
             Give this one another id in its {MANIFEST_FILE}.",
            manifest.id
        ));
    }
    let replaces = old.map(|old| {
        old.manifest
            .map_or_else(|| "that cannot run".to_owned(), |m| m.version.clone())
    });
    Ok((manifest, replaces))
}

/// Installs or enables what was reviewed, and nothing else: the files may have changed since.
fn carry_out(
    host: &ExtensionHost,
    reviewed: &Manifest,
    origin: &Origin,
    enable: bool,
) -> Result<(), String> {
    let name = &reviewed.name;
    if let Origin::Folder { folder, replaces } = origin {
        let changed = Manifest::load(folder).ok().as_ref() != Some(reviewed);
        if changed {
            return Err(format!(
                "{name} was not installed, because its {MANIFEST_FILE} changed in the meantime. \
                 Choose the folder again."
            ));
        }
        host.install(folder, replaces.is_some())
            .map_err(|error| format!("{name} could not be installed: {error}"))?;
    }
    if !enable {
        return Ok(());
    }
    let listed = host.extension(&reviewed.id).and_then(|info| info.manifest);
    if listed.as_deref() != Some(reviewed) {
        return Err(format!(
            "{name} was not enabled, because its {MANIFEST_FILE} changed in the meantime. \
             Enable it to see what it asks for now."
        ));
    }
    host.enable(&reviewed.id)
        .map_err(|error| format!("{name} could not be enabled: {error}"))
}

/// "2 pages, 1 command and 3 settings".
fn additions(manifest: &Manifest) -> Option<String> {
    let count = |count: usize, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {many}")),
    };
    let mut parts: Vec<String> = [
        count(manifest.pages.len(), "page", "pages"),
        count(manifest.commands.len(), "command", "commands"),
        count(
            manifest.palette.items.len(),
            "palette entry",
            "palette entries",
        ),
        count(manifest.settings.len(), "setting", "settings"),
    ]
    .into_iter()
    .flatten()
    .collect();
    let last = parts.pop()?;
    Some(if parts.is_empty() {
        last
    } else {
        format!("{} and {last}", parts.join(", "))
    })
}

impl ExtensionsPage {
    pub(super) fn start_review(
        &mut self,
        review: Review,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.problem = None;
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        review.focus.focus(window, cx);
        self.review = Some(review);
        cx.notify();
    }

    /// Takes an installation that a command asked for.
    pub(super) fn take_asked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asked) = cx.try_global::<Asked>().filter(|asked| asked.0.is_some()) else {
            return;
        };
        let folder = asked.0.as_ref().and_then(|args| args.folder.clone());
        cx.set_global(Asked(None));
        self.surface = None;
        match folder {
            Some(folder) => self.inspect_folder(folder, window, cx),
            None => self.ask_folder(window, cx),
        }
    }

    /// Opens the system's dialog for a folder to install from.
    pub(super) fn ask_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Review".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) => {
                    if let Some(folder) = paths.into_iter().next() {
                        this.inspect_folder(folder, window, cx);
                    }
                }
                Ok(Err(error)) => {
                    log::warn!("no file dialog: {error}");
                    let text = "The file dialog could not be opened. Copy the folder into the \
                                extensions folder instead, then choose Look again.";
                    this.selected = Choice::Developer;
                    this.write_sdk(cx);
                    this.fail_install(text.into(), cx);
                }
                // Cancelled.
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Shows what the extension in this folder may do, to decide whether to install it.
    pub fn inspect_folder(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let extensions = Services::global(cx).extensions.clone();
        let read = folder.clone();
        let found = cx.background_executor().spawn(async move {
            let host = extensions.host().map_err(|error| error.to_string())?;
            inspect(&host, &read)
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            // Fails when the window was closed in the meantime.
            let _ = this.update_in(cx, |this, window, cx| match found {
                Ok((manifest, replaces)) => {
                    let review = Review {
                        manifest: Arc::new(manifest),
                        origin: Origin::Folder { folder, replaces },
                        focus: cx.focus_handle(),
                    };
                    this.start_review(review, window, cx);
                }
                Err(error) => this.fail_install(error, cx),
            });
        })
        .detach();
    }

    fn fail_install(&mut self, error: String, cx: &mut Context<Self>) {
        log::warn!("{error}");
        self.review = None;
        self.detail_open = true;
        self.problem = Some((self.selected.clone(), sentence(&error).into()));
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        cx.notify();
    }

    fn accept(&mut self, enable: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.review.take() else {
            return;
        };
        let id = review.manifest.id.clone();
        self.selected = Choice::Extension(id.clone());
        self.detail_open = true;
        self.focus.focus(window, cx);
        self.work_for(Choice::Extension(id), cx, move |host| {
            carry_out(host, &review.manifest, &review.origin, enable)
        });
    }

    pub(super) fn render_review(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(review) = &self.review else {
            return Vec::new();
        };
        let tokens = cx.tokens();
        let manifest = &review.manifest;
        let name = &manifest.name;
        let (title, from, accept) = match &review.origin {
            Origin::Folder { folder, replaces } => (
                match replaces {
                    Some(_) => format!("Replace {name}?"),
                    None => format!("Install {name}?"),
                },
                Some(folder.display().to_string()),
                match replaces {
                    Some(_) => "Replace and enable",
                    None => "Install and enable",
                },
            ),
            Origin::Installed => (format!("Enable {name}?"), None, "Enable"),
        };
        let mut rows = vec![
            div()
                .track_focus(&review.focus)
                .px(u(ROW_INSET))
                .flex()
                .flex_col()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(
                    div()
                        .text_color(tokens.text_tertiary)
                        .child(byline(manifest)),
                )
                .children(from.map(|from| {
                    div()
                        .text_color(tokens.text_tertiary)
                        .child(format!("From {from}"))
                }))
                .children((!manifest.description.is_empty()).then(|| {
                    div()
                        .pt(u(12.0))
                        .text_color(tokens.text_secondary)
                        .child(manifest.description.clone())
                }))
                .into_any_element(),
        ];
        let note = |id, icon, color, title: SharedString, text: SharedString| {
            Note {
                id,
                icon,
                color,
                title,
                text,
                action: None,
            }
            .render(cx)
        };
        if !runs_scripts() {
            rows.push(note(
                "cannot-run",
                "circle-alert",
                tokens.danger,
                "This rizzy-deck cannot run it".into(),
                super::developer::NO_SCRIPTS.into(),
            ));
        } else if let Origin::Folder {
            replaces: Some(old),
            ..
        } = &review.origin
        {
            rows.push(note(
                "replaces",
                "info",
                tokens.text_secondary,
                format!("Takes the place of the installed version {old}").into(),
                "Its settings and what it saved stay.".into(),
            ));
        }
        rows.push(section("It may"));
        rows.push(permissions(manifest, cx));
        rows.push(lines(
            [
                "It cannot do anything else: not read your files, start programs or go online \
              unless that is listed here."
                    .into(),
            ],
            tokens.text_secondary,
        ));
        if let Some(additions) = additions(manifest) {
            rows.push(section("It adds"));
            rows.push(lines([additions.into()], tokens.text));
        }
        let only_install = matches!(&review.origin, Origin::Folder { replaces: None, .. });
        rows.push(
            div()
                .px(u(ROW_INSET))
                .pt(u(16.0))
                .flex()
                .flex_wrap()
                .gap(u(8.0))
                .child(
                    button("accept", accept)
                        .primary()
                        .disabled(!runs_scripts())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.accept(true, window, cx);
                        })),
                )
                .children(only_install.then(|| {
                    button("install-only", "Install without enabling")
                        .disabled(!runs_scripts())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.accept(false, window, cx);
                        }))
                }))
                .child(
                    button("cancel", "Cancel")
                        .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                )
                .into_any_element(),
        );
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn additions_are_counted_in_words() {
        let manifest = Manifest::parse(deck_ext::color_tools::BUILT_IN.manifest).unwrap();
        assert_eq!(
            additions(&manifest).as_deref(),
            Some("1 page, 2 commands, 1 palette entry and 1 setting")
        );
    }
}
