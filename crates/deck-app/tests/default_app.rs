//! The setting that makes the application the program for pictures, videos and sounds. The system is made up.

#[path = "support/menu.rs"]
mod menu;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use menu::Menus;
use rizzy_deck::cli::RemoteCommand;
use rizzy_deck::pages::settings::SettingsPage;
use rizzy_deck::services::Request;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::system::associations::{AssociationError, Associations, Group, Share, Standing};
use std::sync::{Arc, Mutex};

const ROW: &str = "setting-viewer.default_app";

/// A system that does what it is told, unless `refuses`.
struct Fake {
    standing: Mutex<Standing>,
    asked: Mutex<Vec<Vec<Group>>>,
    refuses: bool,
}

impl Associations for Fake {
    fn look(&self) -> Standing {
        self.standing.lock().unwrap().clone()
    }

    fn make_default(&self, groups: &[Group]) -> Result<(), AssociationError> {
        self.asked.lock().unwrap().push(groups.to_vec());
        if self.refuses {
            return Err(AssociationError::NoTool);
        }
        if let Standing::Here(shares) = &mut *self.standing.lock().unwrap() {
            for (group, share) in Group::ALL.iter().zip(shares) {
                if groups.contains(group) {
                    *share = Share::All;
                }
            }
        }
        Ok(())
    }
}

struct Test {
    app: Headless,
    fake: Arc<Fake>,
    window: AnyWindowHandle,
    _folder: tempfile::TempDir,
}

impl Test {
    /// The settings page at the section of the viewer.
    fn open(cx: &mut TestAppContext, standing: Standing, refuses: bool) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut app = Headless::start(folder.path()).unwrap();
        let fake = Arc::new(Fake {
            standing: Mutex::new(standing),
            asked: Mutex::default(),
            refuses,
        });
        app.services.associations = fake.clone();
        app.install(cx);
        let (page, window) = app.open_page::<SettingsPage>(cx);
        cx.update_window(window, |_, window, cx| {
            page.update(cx, |page, cx| page.show_section("viewer", window, cx));
        })
        .unwrap();
        let test = Self {
            app,
            fake,
            window,
            _folder: folder,
        };
        settle(cx, "the answer of the system", |cx| {
            !test.text(cx, "description").starts_with("Which program")
        });
        test
    }

    /// What a part of the row says.
    fn text(&self, cx: &mut TestAppContext, part: &'static str) -> String {
        cx.run_until_parked();
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            let row = window.find(ROW).bounds();
            let mut parts = window.find_all(part).into_iter();
            let it = parts.find(|it| row.contains(&it.bounds().center()));
            let text = it.and_then(|it| it.label().map(str::to_owned));
            text.unwrap_or_default()
        })
        .unwrap()
    }
}

#[gpui_kit::test]
fn only_the_button_changes_the_system(cx: &mut TestAppContext) {
    let test = Test::open(cx, Standing::Here([Share::None; 3]), false);
    let menus = Menus(test.window);
    assert!(
        test.text(cx, "description")
            .ends_with("not made it the default for anything.")
    );
    assert!(test.fake.asked.lock().unwrap().is_empty());
    let all = [
        "Open All with Rizzy Deck",
        "Open Pictures with Rizzy Deck",
        "Open Videos with Rizzy Deck",
        "Open Sounds with Rizzy Deck",
    ];
    // The row has the same menu as the button.
    menus.check(cx, ROW, &all);
    cx.update_window(test.window, |_, window, cx| {
        window.click("default-app", cx);
    })
    .unwrap();
    assert_eq!(menus.items(cx), all);
    menus.choose(cx, "Open Videos with Rizzy Deck");
    settle(cx, "the change", |cx| {
        test.text(cx, "description")
            .starts_with("Rizzy Deck opens your videos.")
    });
    assert_eq!(*test.fake.asked.lock().unwrap(), [vec![Group::Videos]]);
    menus.take(cx, ROW, "Open All with Rizzy Deck");
    settle(cx, "the change", |cx| {
        test.text(cx, "description")
            .starts_with("Rizzy Deck opens your pictures, videos and sounds.")
    });
    // There is nothing to reset, as the store does not have it.
    assert_eq!(
        test.app.services.settings.get_value("viewer.default_app"),
        None
    );
}

#[gpui_kit::test]
fn what_is_missing_is_said(cx: &mut TestAppContext) {
    let test = Test::open(cx, Standing::Here([Share::None; 3]), true);
    Menus(test.window).take(cx, ROW, "Open Sounds with Rizzy Deck");
    settle(cx, "the error", |cx| {
        test.text(cx, "error")
            .contains("Install the package xdg-utils")
    });
}

#[gpui_kit::test]
fn windows_shows_its_own_page(cx: &mut TestAppContext) {
    let address = "ms-settings:defaultapps?registeredAppUser=Rizzy%20Deck";
    let test = Test::open(cx, Standing::InSettings(address.into()), false);
    Menus(test.window).take(cx, ROW, "Open Default Apps");
    settle(cx, "the page", |_| test.app.opened.list() == [address]);
    cx.update_window(test.window, |_, window, cx| {
        window.render_frame(cx);
        window.click("default-app", cx);
    })
    .unwrap();
    settle(cx, "the page", |_| test.app.opened.list().len() == 2);
}

#[gpui_kit::test]
fn a_system_that_leaves_it_to_the_user_has_no_button(cx: &mut TestAppContext) {
    let test = Test::open(cx, Standing::ByHand("Do it so.".into()), false);
    assert_eq!(test.text(cx, "description"), "Do it so.");
    Menus(test.window).check_none(cx, ROW);
    let has_button = cx.update_window(test.window, |_, window, cx| {
        window.render_frame(cx);
        !window.find_all("default-app").is_empty()
    });
    assert!(!has_button.unwrap());
}

#[gpui_kit::test]
fn the_command_line_and_the_palette_know_it(cx: &mut TestAppContext) {
    let test = Test::open(cx, Standing::Here([Share::None; 3]), false);
    let found = test.app.services.finder.engine().query("open with");
    let mut ids = found.items.iter().map(|item| &item.id);
    assert!(ids.any(|id| id.contains("viewer.default_app")));
    let (reply, answer) = deck_core::flume::bounded(1);
    let command = RemoteCommand::Settings {
        id: Some("viewer.default_app".into()),
    };
    test.app.services.request(Request::Remote(command, reply));
    settle(cx, "the answer", |_| !answer.is_empty());
    assert_eq!(answer.recv().unwrap(), Ok(()));
}
