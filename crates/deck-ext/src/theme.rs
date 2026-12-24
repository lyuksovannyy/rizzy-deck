//! The app's look, as extensions get it.
//!
//! [`HostTheme::from_kit`] reads the GPUI Kit theme, which already holds the user's accent. It
//! reaches an extension in two forms: as design tokens over Native Shell's own
//! ([`HostTheme::overrides`]), which restyle a running view in place, and as the `deck.theme`
//! event for code that wants the values.

use std::collections::BTreeMap;

use gpui_kit::component::Theme;
use gpui_kit::{Hsla, Rgba, SharedString};
use serde_json::{Value, json};

/// Colors, radius and fonts under the names of shadcn's design tokens.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostTheme {
    /// Whether the app is dark.
    pub dark: bool,
    /// Whether the user asked for less motion.
    pub reduce_motion: bool,
    /// Token names ("primary", "radius", "font-sans") and their CSS values.
    pub tokens: BTreeMap<&'static str, String>,
}

impl HostTheme {
    /// The look of `theme`.
    pub fn from_kit(theme: &Theme, reduce_motion: bool) -> Self {
        let c = &theme.colors;
        let colors = [
            ("background", c.background),
            ("foreground", c.foreground),
            ("card", c.group_box),
            ("card-foreground", c.group_box_foreground),
            ("popover", c.popover),
            ("popover-foreground", c.popover_foreground),
            ("primary", c.primary),
            ("primary-foreground", c.primary_foreground),
            ("primary-hover", c.primary_hover),
            ("primary-active", c.primary_active),
            ("secondary", c.secondary),
            ("secondary-foreground", c.secondary_foreground),
            ("muted", c.muted),
            ("muted-foreground", c.muted_foreground),
            ("accent", c.accent),
            ("accent-foreground", c.accent_foreground),
            ("destructive", c.danger),
            ("destructive-foreground", c.danger_foreground),
            ("border", c.border),
            ("input", c.input),
            ("ring", c.ring),
        ];
        let mut tokens: BTreeMap<_, _> = colors.map(|(name, color)| (name, css(color))).into();
        tokens.insert("radius", format!("{}px", f32::from(theme.radius)));
        for (name, family) in [
            ("font-sans", &theme.font_family),
            ("font-mono", &theme.mono_font_family),
        ] {
            if let Some(family) = css_family(family) {
                tokens.insert(name, family);
            }
        }
        Self {
            dark: theme.mode.is_dark(),
            reduce_motion,
            tokens,
        }
    }

    /// The theme file that `AppView::set_theme_overrides` takes. The values are for both
    /// appearances: they change with the app's own.
    pub fn overrides(&self) -> String {
        json!({ "cssVars": { "light": self.tokens, "dark": self.tokens } }).to_string()
    }

    /// The data of a `deck.theme` event and of `host.params.theme`.
    pub fn to_json(&self) -> Value {
        json!({
            "dark": self.dark,
            "reduce_motion": self.reduce_motion,
            "tokens": self.tokens,
        })
    }
}

fn css(color: Hsla) -> String {
    let color = Rgba::from(color);
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        byte(color.r),
        byte(color.g),
        byte(color.b),
        byte(color.a)
    )
}

/// A family as CSS quotes it; none for GPUI's name of the system's font, which is the default.
fn css_family(family: &SharedString) -> Option<String> {
    (!family.is_empty() && !family.starts_with('.'))
        .then(|| format!("\"{}\"", family.replace(['"', '\\'], "")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::hsla;

    #[test]
    fn native_shell_reads_every_token() {
        let mut theme = HostTheme {
            dark: true,
            ..HostTheme::default()
        };
        theme
            .tokens
            .insert("primary", css(hsla(0.0, 1.0, 0.5, 0.5)));
        theme.tokens.insert("primary-hover", "#010203ff".to_owned());
        theme.tokens.insert("radius", "8px".to_owned());
        theme
            .tokens
            .insert("font-sans", css_family(&"Inter \"X\"".into()).unwrap());
        assert_eq!(theme.tokens["primary"], "#ff000080");
        assert_eq!(theme.tokens["font-sans"], "\"Inter X\"");
        assert_eq!(css_family(&".SystemUIFont".into()), None);

        let read = nsh_base::Theme::from_json(&theme.overrides()).unwrap();
        assert_eq!(f32::from(read.radius), 8.0);
        assert!(read.color("primary-hover").is_some());
        assert_ne!(read.primary, nsh_base::Theme::default().primary);
    }
}
