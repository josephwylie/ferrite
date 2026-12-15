//! How a provider, or a self-hosted server, is named and marked: branding
//! only, in one place. What a provider can do is its bridge's and the
//! shared view's (ferrite-core), never decided here by its name.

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

/// A catalog row's name in a list of a Provider's models that has no
/// marks: a served model is its id and its server (`qwen3-coder-30b ·
/// gpu`), since Claude's list holds it and two servers may serve one id.
pub fn listed_name(model: &ferrite_core::ModelInfo) -> String {
    match &model.endpoint {
        Some(server) => format!("{} \u{b7} {server}", model.display),
        None => model.display.clone(),
    }
}

/// Where a model or an account comes from, as its mark and its name say:
/// a Provider, or a server the operator hosts (ADR 0056). A served model is
/// Claude's by its Provider, but no screen names it so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Provider(Provider),
    SelfHosted,
}

impl Origin {
    /// Where `model` on `provider` comes from: a served one (`@gpu/x`) is
    /// self-hosted.
    pub fn of(provider: Provider, model: Option<&str>) -> Self {
        match ferrite_core::endpoint::Served::of(provider, model) {
            Ok(Some(_)) => Origin::SelfHosted,
            _ => Origin::Provider(provider),
        }
    }

    /// Its name, as a group or a tab heads its list.
    pub fn title(self) -> &'static str {
        match self {
            Origin::Provider(provider) => title(provider),
            Origin::SelfHosted => "Self-hosted",
        }
    }

    /// Its name in a selector: `claude`, `self-hosted`.
    pub fn word(self) -> &'static str {
        match self {
            Origin::Provider(provider) => word(provider),
            Origin::SelfHosted => "self-hosted",
        }
    }

    /// Its mark: a Provider's badge, or the server glyph another machine
    /// wears in the nav, in `TEXT_2` on no brand, in the badge's square.
    pub fn badge(self) -> gpui::Div {
        use gpui::{div, px, InteractiveElement as _, ParentElement as _, Styled as _};
        match self {
            Origin::Provider(provider) => badge(provider),
            Origin::SelfHosted => div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .size(px(theme::ICON))
                .child(
                    div()
                        .debug_selector(|| "self-hosted-mark".into())
                        .child(icons::icon(icons::SERVER, theme::ICON, theme::TEXT_2)),
                ),
        }
    }
}
