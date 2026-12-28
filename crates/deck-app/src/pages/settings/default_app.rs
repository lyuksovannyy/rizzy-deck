//! The button that makes Rizzy Deck the program for pictures, videos and sounds, and what is so now. Nothing changes
//! without it.

use crate::services::{Services, sentence};
use crate::system::associations::{AssociationError, Group, Share, Standing};
use crate::ui::{Named as _, does};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The button. What it knows is shown by the setting around it.
pub(super) struct DefaultApp {
    /// `None` until the system has answered.
    standing: Option<Standing>,
    error: Option<SharedString>,
    /// Asks the system, or changes it.
    work: Option<Task<()>>,
    is_changing: bool,
}

impl DefaultApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The user may have been in the settings of the system.
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.look(cx);
            }
        })
        .detach();
        let mut this = Self {
            standing: None,
            error: None,
            work: None,
            is_changing: false,
        };
        this.look(cx);
        this
    }

    pub fn error(&self) -> Option<SharedString> {
        self.error.clone()
    }

    /// How it is, for the text of the setting. `None` until that is known.
    pub fn note(&self) -> Option<SharedString> {
        Some(match self.standing.as_ref()? {
            Standing::Here(shares) => summary(shares).into(),
            Standing::InSettings(_) => {
                "Rizzy Deck is listed under \u{201c}Open with\u{201d}. Windows lets only you make it the default, in \
                 its settings."
                    .into()
            }
            Standing::ByHand(text) => text.clone().into(),
        })
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        if !self.is_changing {
            self.work(None, cx);
        }
    }

    fn work(&mut self, groups: Option<Vec<Group>>, cx: &mut Context<Self>) {
        let system = Services::global(cx).associations.clone();
        self.is_changing = groups.is_some();
        let work = cx.background_spawn(async move {
            let done = groups.map(|groups| system.make_default(&groups));
            (done, system.look())
        });
        self.work = Some(cx.spawn(async move |this, cx| {
            let (done, standing) = work.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.is_changing = false;
                this.standing = Some(standing);
                if let Some(done) = done {
                    this.error = done.err().map(|error: AssociationError| {
                        log::warn!("not the default program: {error}");
                        sentence(&error.to_string()).into()
                    });
                }
                cx.notify();
            });
        }));
    }

    /// Opens the page of the system's settings where the user chooses.
    fn open_settings(&mut self, cx: &mut Context<Self>) {
        let Some(Standing::InSettings(address)) = &self.standing else {
            return;
        };
        let (address, services) = (address.clone(), Services::global(cx).clone());
        let open = cx.background_spawn(async move { services.finder.opener().open_url(&address) });
        cx.spawn(async move |this, cx| {
            let opened = open.await;
            // Fails when the page is gone.
            let _ = this.update(cx, |this, cx| {
                this.error = (opened.err()).map(|error| sentence(&error.to_string()).into());
                cx.notify();
            });
        })
        .detach();
    }

    /// What can be done now, for the button and for the menu of the row.
    pub fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let view = this.read(cx);
        let shares = match &view.standing {
            Some(Standing::Here(shares)) => *shares,
            Some(Standing::InSettings(_)) => {
                let item = PopupMenuItem::new("Open Default Apps");
                return menu.item(does(this, item, |this, _, cx| this.open_settings(cx)));
            }
            Some(Standing::ByHand(_)) | None => return menu,
        };
        let is_changing = view.is_changing;
        let item = |title: String, groups: Vec<Group>, is_so: bool| {
            // What it is already, the system changes back.
            let item = PopupMenuItem::new(title)
                .checked(is_so)
                .disabled(is_so || is_changing);
            does(this, item, move |this, _, cx| {
                this.work(Some(groups.clone()), cx);
                cx.notify();
            })
        };
        let all = shares.iter().all(|share| *share == Share::All);
        let menu = menu.item(item(
            "Open All with Rizzy Deck".into(),
            Group::ALL.into(),
            all,
        ));
        Group::ALL
            .into_iter()
            .zip(shares)
            .fold(menu, |menu, (group, share)| {
                let title = format!("Open {} with Rizzy Deck", capital(group.name()));
                menu.item(item(title, vec![group], share == Share::All))
            })
    }
}

fn capital(word: &str) -> String {
    let (first, rest) = word.split_at(1);
    first.to_uppercase() + rest
}

/// "pictures", "pictures and sounds"
fn names(shares: &[Share; 3], wanted: Share) -> Option<String> {
    let each = Group::ALL.into_iter().zip(shares);
    let names: Vec<_> = each
        .filter(|(_, share)| **share == wanted)
        .map(|(group, _)| group.name())
        .collect();
    match &names[..] {
        [] => None,
        [one] => Some((*one).to_owned()),
        [others @ .., last] => Some(format!("{} and {last}", others.join(", "))),
    }
}

fn summary(shares: &[Share; 3]) -> String {
    let what = match (names(shares, Share::All), names(shares, Share::Some)) {
        (None, None) => {
            return "Rizzy Deck is listed under \u{201c}Open with\u{201d}. You have not made it the default for \
                    anything."
                .into();
        }
        (Some(all), None) => format!("your {all}"),
        (None, Some(some)) => format!("some types of your {some}"),
        (Some(all), Some(some)) => format!("your {all}, and some types of your {some}"),
    };
    format!(
        "Rizzy Deck opens {what}. To change that back, choose another program in the settings of your desktop."
    )
}

impl Render for DefaultApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let button = Button::new("default-app").outline().small();
        let view = cx.entity();
        div().map(|this| match &self.standing {
            Some(Standing::Here(_)) => this.child(
                button
                    .named("Make Default")
                    .loading(self.is_changing)
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                        Self::menu(&view, menu, cx)
                    }),
            ),
            Some(Standing::InSettings(_)) => this.child(
                button
                    .named("Open Default Apps")
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            ),
            // The text says what to do.
            Some(Standing::ByHand(_)) | None => this,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn the_shares_are_told_in_a_sentence() {
        use Share::{All, None, Some};
        let start = |shares: [Share; 3]| {
            let text = summary(&shares);
            text.split('.').next().unwrap_or_default().to_owned()
        };
        assert!(summary(&[None; 3]).ends_with("not made it the default for anything."));
        assert_eq!(
            start([All; 3]),
            "Rizzy Deck opens your pictures, videos and sounds"
        );
        assert_eq!(
            start([All, Some, All]),
            "Rizzy Deck opens your pictures and sounds, and some types of your videos"
        );
        assert_eq!(
            start([None, Some, None]),
            "Rizzy Deck opens some types of your videos"
        );
    }
}
