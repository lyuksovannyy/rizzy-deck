//! What somebody who writes an extension needs: the folder, the types and an example.

use super::detail::{lines, section};
use super::{Choice, ExtensionsPage, button};
use crate::services::Services;
use crate::theme::{ActiveTokens as _, u};
use crate::ui::ROW_INSET;
use deck_core::fs::{FsError, write_atomic};
use deck_ext::runs_scripts;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::*;
use std::path::Path;

/// Why this build runs only the extensions that are part of it.
pub(super) const NO_SCRIPTS: &str = "It was built without the cargo feature \u{201c}tsx\u{201d}, \
     so only the built-in extensions run. The feature is on unless the build turned it off.";

/// The folder in the data directory that the files below are written to. An installed application
/// has no source tree next to it, so it brings them along.
const SDK_DIR: &str = "extension-sdk";
const TYPES: &str = "deck-ui.d.ts";
const EXAMPLE: &str = "color-tools-tsx";

/// The files for authors, and where they go below [`SDK_DIR`].
const FILES: [(&str, &str); 3] = [
    (
        TYPES,
        include_str!("../../../../../extensions/types/deck-ui.d.ts"),
    ),
    (
        "color-tools-tsx/manifest.json",
        include_str!("../../../../../extensions/examples/color-tools-tsx/manifest.json"),
    ),
    (
        "color-tools-tsx/App.tsx",
        include_str!("../../../../../extensions/examples/color-tools-tsx/App.tsx"),
    ),
];

/// Writes the files that are not there yet, or are of another version.
fn write_files(dir: &Path) -> Result<(), FsError> {
    for (name, contents) in FILES {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == contents) {
            continue;
        }
        write_atomic(&path, contents)?;
    }
    Ok(())
}

impl ExtensionsPage {
    /// Makes sure that the files for authors are there.
    pub(super) fn write_sdk(&mut self, cx: &mut Context<Self>) {
        if self.sdk.as_ref().is_some_and(Result::is_ok) {
            return;
        }
        let dir = Services::global(cx).paths.data_dir.join(SDK_DIR);
        let written = cx
            .background_executor()
            .spawn(async move { write_files(&dir) });
        cx.spawn(async move |this, cx| {
            let written = written.await;
            // Fails when the window was closed, and then nobody asks for the files.
            let _ = this.update(cx, |this, cx| {
                this.sdk = Some(written.map_err(|error| {
                    log::warn!("the files for extension authors: {error}");
                    format!("The files could not be written: {error}").into()
                }));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_developer(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let services = Services::global(cx).clone();
        let sdk = services.paths.data_dir.join(SDK_DIR);
        let (types, example) = (sdk.join(TYPES), sdk.join(EXAMPLE));
        let ready = matches!(self.sdk, Some(Ok(())));
        let tokens = cx.tokens();
        let mut rows = vec![
            div()
                .px(u(ROW_INSET))
                .flex()
                .flex_col()
                .gap(u(4.0))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Write an extension"),
                )
                .child(div().text_color(tokens.text_secondary).child(
                    "A folder with a manifest.json, which says what the extension adds and may \
                     do, and its code in one TSX or JavaScript file.",
                ))
                .into_any_element(),
        ];
        rows.extend(self.render_problem(cx));
        if let Some(Err(error)) = &self.sdk {
            rows.push(lines([error.clone()], tokens.danger));
        }

        rows.push(section("TypeScript and JavaScript"));
        rows.push(if runs_scripts() {
            lines(["This rizzy-deck runs them.".into()], tokens.text)
        } else {
            lines(
                ["This rizzy-deck cannot run them.".into(), NO_SCRIPTS.into()],
                tokens.text_secondary,
            )
        });

        rows.push(section("Extensions folder"));
        let host = services.extensions.host();
        if let Ok(folder) = host.map(|host| host.directory()) {
            let open = folder.clone();
            rows.push(place(
                "folder",
                "Put a folder here, or a link to one, and it is in the list.",
                &folder,
                vec![
                    button("open-extensions", "Open folder")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_path(open.clone(), false, cx);
                        }))
                        .into_any_element(),
                    button("look-again", "Look again")
                        .disabled(self.busy.contains(&Choice::Developer))
                        .on_click(cx.listener(|this, _, _, cx| this.reload_all(cx)))
                        .into_any_element(),
                ],
                cx,
            ));
        }

        rows.push(section("Type declarations"));
        let (shown, copied) = (types.clone(), types.display().to_string());
        rows.push(place(
            "types",
            "The components of \u{201c}deck/ui\u{201d}, for your editor.",
            &types,
            vec![
                button("copy-types", "Copy path")
                    .disabled(!ready)
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    })
                    .into_any_element(),
                button("show-types", "Show in folder")
                    .disabled(!ready)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_path(shown.clone(), true, cx);
                    }))
                    .into_any_element(),
            ],
            cx,
        ));

        rows.push(section("Example"));
        let (open, install) = (example.clone(), example.clone());
        rows.push(place(
            "example",
            "Color Tools in TSX: a page, a panel, commands, palette results and a setting.",
            &example,
            vec![
                button("open-example", "Open folder")
                    .disabled(!ready)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_path(open.clone(), false, cx);
                    }))
                    .into_any_element(),
                button("install-example", "Install\u{2026}")
                    .disabled(!ready)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.inspect_folder(install.clone(), window, cx);
                    }))
                    .into_any_element(),
            ],
            cx,
        ));
        rows
    }
}

/// A path, what is there, and what to do with it.
fn place(
    id: &'static str,
    about: &'static str,
    path: &Path,
    actions: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let tokens = cx.tokens();
    div()
        .id(id)
        .test_support()
        .px(u(ROW_INSET))
        .py(u(4.0))
        .flex()
        .flex_col()
        .child(about)
        .child(
            div()
                .text_color(tokens.text_tertiary)
                .child(path.display().to_string()),
        )
        .child(
            div()
                .pt(u(8.0))
                .flex()
                .flex_wrap()
                .gap(u(8.0))
                .children(actions),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_ext::Manifest;

    #[test]
    fn the_files_for_authors_hold_an_extension_that_can_be_installed() {
        let folder = tempfile::tempdir().unwrap();
        write_files(folder.path()).unwrap();
        let manifest = Manifest::load(&folder.path().join(EXAMPLE)).unwrap();
        assert_eq!(manifest.id, EXAMPLE);
        // An old version is replaced.
        let types = folder.path().join(TYPES);
        std::fs::write(&types, "old").unwrap();
        write_files(folder.path()).unwrap();
        assert_ne!(std::fs::read_to_string(types).unwrap(), "old");
    }
}
