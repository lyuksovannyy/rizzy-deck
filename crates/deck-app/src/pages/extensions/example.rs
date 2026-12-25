//! A small extension: it draws with the theme's colors and keeps state of its own.

use nsh_base::{button, theme};
use nsh_core::prelude::*;

/// Counts how often its button is pressed.
#[component]
pub fn Example() -> impl IntoElement {
    let presses = signal(0u32);
    view()
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .child(
            text(move || match presses.get() {
                0 => "Hello from Native Shell".to_owned(),
                1 => "Pressed once".to_owned(),
                count => format!("Pressed {count} times"),
            })
            .text_color(move || theme().foreground),
        )
        .child(
            button()
                .app_class("mt-3 px-3 py-1 rounded-lg bg-primary hover:opacity-90 active:opacity-80 focus-visible:ring-2 focus-visible:ring-ring")
                .on_press(move || presses.update(|count| *count += 1))
                .child(text("Press me").app_class("text-sm font-medium text-primary-foreground")),
        )
}
