use gpui_kit::component::{button::{Button, ButtonVariants}, label::Label};
use gpui_kit::*;
use nsh_platform_gpui::{App as NshApp, AppOptions, AppView, Root as NshRoot};

mod ui {
    use nsh_core::prelude::*;
    #[component]
    pub fn Hello() -> impl IntoElement {
        view().w_full().h_full().child(text("Hello from Native Shell"))
    }
}

struct Shell { nsh: Entity<AppView> }

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().flex().flex_col().size_full().gap_2()
            .child(Label::new("GPUI Kit host"))
            .child(Button::new("b").primary().label("Click"))
            .child(div().flex_1().child(self.nsh.clone()))
    }
}

fn main() {
    nsh_platform_gpui::set_ui_sets(vec![nsh_base::registry()]);
    application().with_assets(assets::Assets).run(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |window, cx| {
            let nsh = cx.new(|cx| {
                let v = AppView::new(AppOptions::default(), window, cx);
                v.load(NshApp::Rust(NshRoot::of::<ui::Hello>()));
                v
            });
            cx.new(|_| Shell { nsh })
        })
        .detach_and_log_err(cx);
    });
}
