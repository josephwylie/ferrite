//! How a provider is named and marked: branding only, in one place. What a
//! provider can do is its bridge's and the shared view's (ferrite-core),
//! never decided here by its name.

use ferrite_core::provider::Provider;

use crate::{icons, theme};

/// Its name as a person says it (`Allow Claude to run this command?`).
pub fn title(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
        Provider::Grok => "Grok",
        Provider::Gemini => "Gemini",
    }
}

/// Its name lowercase, as a head or a picker section prints it (`· codex ·`):
/// the store's own spelling.
pub fn word(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claude",
        Provider::Codex => "codex",
        Provider::Grok => "grok",
        Provider::Gemini => "gemini",
    }
}

/// Its CLI's name (`Claude CLI`), for the updater.
pub fn cli(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "Claude CLI",
        Provider::Codex => "Codex CLI",
        Provider::Grok => "Grok CLI",
        Provider::Gemini => "Antigravity CLI",
    }
}

/// An effort rung as a person says it, in a menu or a Settings row:
/// `xhigh` is "Extra high", the rest capitalized.
pub fn effort_title(effort: &str) -> String {
    match effort {
        "xhigh" => "Extra high".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

/// Its logomark and brand ink: the one place brand colour is allowed.
pub fn mark(provider: Provider) -> (&'static str, u32) {
    match provider {
        Provider::Claude => (icons::CLAUDE, theme::PROVIDER_CLAUDE),
        Provider::Codex => (icons::CODEX, theme::PROVIDER_CODEX),
        Provider::Grok => (icons::GROK, theme::PROVIDER_GROK),
        Provider::Gemini => (icons::GEMINI, theme::PROVIDER_GEMINI),
    }
}

/// Its badge, the prototype's `.prov`: its logomark in `PROVIDER_INK` on an
/// `ICON` square of its brand ink at `R_CAP`, before a model's name.
pub fn badge(provider: Provider) -> gpui::Div {
    use gpui::{div, px, rgb, ParentElement as _, Styled as _};
    let (path, ink) = mark(provider);
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(theme::ICON))
        .rounded(px(theme::R_CAP))
        .bg(rgb(ink))
        .child(icons::icon(path, theme::PROVIDER_BADGE_GLYPH, theme::PROVIDER_INK))
}
