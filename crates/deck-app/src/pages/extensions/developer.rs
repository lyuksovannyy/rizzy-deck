//! What somebody who writes an extension needs: the folder, the types and an example.

use super::detail::{lines, section};
use super::{Choice, ExtensionsPage, button};
use crate::services::Services;
use crate::theme::{ActiveTokens as _, u};
use crate::ui::ROW_INSET;
use deck_core::fs::{FsError, load_json, save_json, write_atomic};
use deck_ext::runs_scripts;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::*;
use std::collections::BTreeMap;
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

/// Remembers what was written, by the names of [`FILES`]: a file that has another hash now was
/// edited.
const WRITTEN: &str = ".written.json";

/// FNV-1a, which is the same in every version of the application.
fn hash(contents: &str) -> String {
    let hash = contents
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
    format!("{hash:016x}")
}

/// Writes the files that are not there yet, or are of another version. The declarations are the
/// application's; the example belongs to the user as soon as one of its files was edited, and then
/// none of them is replaced.
fn write_files(dir: &Path) -> Result<(), FsError> {
    let record = dir.join(WRITTEN);
    let mut written: BTreeMap<String, String> = load_json(&record).unwrap_or_default();
    let before = written.clone();
    let current = |name: &str| std::fs::read_to_string(dir.join(name));
    let edited = FILES.iter().any(|(name, contents)| {
        *name != TYPES
            && current(name).is_ok_and(|text| {
                text != *contents && written.get(*name).is_none_or(|old| *old != hash(&text))
            })
    });
    for (name, contents) in FILES {
        let path = dir.join(name);
        if current(name).is_ok_and(|text| text == contents) {
            written.insert(name.to_owned(), hash(contents));
            continue;
        }
        // One that cannot be read as a text was not written here, either.
        if name != TYPES && edited && path.exists() {
            continue;
        }
        write_atomic(&path, contents)?;
        written.insert(name.to_owned(), hash(contents));
    }
    if written != before {
        save_json(&record, &written)?;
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
        rows.extend(self.render_problem(cx).map(|note| {
            let note = div().px(u(ROW_INSET)).pt(u(12.0)).child(note);
            note.into_any_element()
        }));
        if let Some(Err(error)) = &self.sdk {
            rows.push(lines([error.clone()], tokens.danger));
        }

        let scripts = "TypeScript and JavaScript";
        // First when it is in the way of everything else, and last when it only puts at ease.
        if !runs_scripts() {
            rows.push(section(scripts));
            rows.push(lines(
                [
                    "TSX and JavaScript extensions do not run in this build.".into(),
                    NO_SCRIPTS.into(),
                ],
                tokens.text_secondary,
            ));
        }

        rows.push(section("Extensions folder"));
        let host = services.extensions.host();
        if let Ok(folder) = host.map(|host| host.directory()) {
            let open = folder.clone();
            rows.push(place(
                "folder",
                "Put the folder of an extension here, or a link to it, then reload the list.",
                &folder,
                vec![
                    button("open-extensions", "Open folder")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_path(open.clone(), false, cx);
                        }))
                        .into_any_element(),
                    button("reload-list", "Reload list")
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
        if runs_scripts() {
            rows.push(section(scripts));
            rows.push(lines(
                ["TSX and JavaScript extensions work in this build.".into()],
                cx.tokens().text,
            ));
        }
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
        // The declarations are replaced whatever is in them.
        let types = folder.path().join(TYPES);
        std::fs::write(&types, "old").unwrap();
        write_files(folder.path()).unwrap();
        assert_ne!(std::fs::read_to_string(types).unwrap(), "old");
    }

    #[test]
    fn an_example_that_was_edited_is_left_alone() {
        let folder = tempfile::tempdir().unwrap();
        let read = |name: &str| std::fs::read_to_string(folder.path().join(name)).unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(folder.path().join(name), text).unwrap();
        };
        let (manifest, app) = ("color-tools-tsx/manifest.json", "color-tools-tsx/App.tsx");
        write_files(folder.path()).unwrap();

        // An older version that nobody touched.
        write(app, "older");
        let mut written: BTreeMap<String, String> = load_json(folder.path().join(WRITTEN)).unwrap();
        written.insert(app.to_owned(), hash("older"));
        save_json(folder.path().join(WRITTEN), &written).unwrap();
        write_files(folder.path()).unwrap();
        assert_ne!(read(app), "older");

        // The files fit each other, so an edit of one keeps both.
        write(app, "// my work");
        write(manifest, "older");
        written = load_json(folder.path().join(WRITTEN)).unwrap();
        written.insert(manifest.to_owned(), hash("older"));
        save_json(folder.path().join(WRITTEN), &written).unwrap();
        write_files(folder.path()).unwrap();
        assert_eq!(
            (read(app).as_str(), read(manifest).as_str()),
            ("// my work", "older")
        );

        // From a version that kept no record.
        std::fs::remove_file(folder.path().join(WRITTEN)).unwrap();
        std::fs::remove_file(folder.path().join(manifest)).unwrap();
        write_files(folder.path()).unwrap();
        assert_eq!(read(app), "// my work");
        assert_ne!(read(manifest), "older", "what is missing is written");
    }
}
