//! The `--ferrite-*` CSS custom properties a visual is styled with: Ferrite's
//! own theme (`theme.rs`), handed to the page so an agent-authored visual
//! looks like the transcript it sits in.
//!
//! The token **names** (and what each means) are the tool description's
//! contract with the agent, so they live once in core beside the tool
//! definition ([`TOKENS`]). The **values** are the theme's base block:
//! [`value`] maps every name to a base colour or metric, and a test holds
//! the two to exactly the same set. Ferrite is dark only, so there is one
//! palette, and [`theme_css`] declares it on `:root`.

use ferrite_core::settings::ReadingSize;

use ferrite_ui::theme::{self, Paint};

/// The token names and meanings: core's, beside the tool description that
/// lists them to the agent.
pub(crate) use ferrite_core::visual::TOKENS;

/// `#rrggbb` of an opaque theme colour.
fn hex(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0xff_ff_ff)
}

/// A wash laid flat on the ground, as the eye sees it: pages get opaque
/// hexes.
fn flat(paint: Paint) -> u32 {
    let alpha = (paint.rgba() & 0xff) as f32 / 255.;
    let channel = |shift: u32| {
        let top = ((paint.rgba() >> (shift + 8)) & 0xff) as f32;
        let ground = ((theme::GROUND >> shift) & 0xff) as f32;
        ((top * alpha + ground * (1. - alpha)).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// A colour token's value, or `None` for a name that isn't a colour (or
/// isn't a token).
fn colour(name: &str) -> Option<String> {
    let rgb = match name {
        "bg" => theme::GROUND,
        "band" => theme::FLOAT,
        "band2" => flat(theme::SEL),
        "fg" => theme::TEXT,
        "strong" => theme::TEXT,
        "muted" => theme::TEXT_2,
        "faint" => theme::TEXT_3,
        "border" => flat(theme::LINE),
        "border2" => flat(theme::LINE_2),
        "accent" => theme::ACCENT,
        "on-accent" => theme::ON_ACCENT,
        "float" => theme::FLOAT,
        "red" => theme::DANGER,
        "green" => theme::OK,
        "yellow" => theme::WARN,
        "blue" => theme::ANSI_BLUE,
        "magenta" => theme::MERGED,
        "cyan" => theme::ANSI_CYAN,
        "orange" => theme::OXIDE,
        "ok" => theme::OK,
        "warn" => theme::WARN,
        "danger" => theme::DANGER,
        "info" => theme::STEEL,
        // Quieter than `border`: gridlines recede behind marks.
        "grid" => flat(theme::HOVER),
        // A categorical series, in order: the base hues.
        "chart-1" => theme::ANSI_BLUE,
        "chart-2" => theme::OXIDE,
        "chart-3" => theme::OK,
        "chart-4" => theme::WARN,
        "chart-5" => theme::DANGER,
        "chart-6" => theme::MERGED,
        _ => return None,
    };
    Some(hex(rgb))
}

/// Every token's value at reading size `reading`, or `None` for a name that
/// isn't a token.
pub(crate) fn value(name: &str, reading: ReadingSize) -> Option<String> {
    if let Some(colour) = colour(name) {
        return Some(colour);
    }
    Some(match name {
        "shadow" => {
            let shadow = theme::LIFT.rgba();
            format!("rgba(0,0,0,{:.2})", (shadow & 0xff) as f32 / 255.)
        }
        "font-mono" => {
            format!(
                "\"{}\",ui-monospace,\"SF Mono\",Menlo,monospace",
                theme::FONT_CODE
            )
        }
        "font-size" => format!("{}px", theme::answer_text_size(reading)),
        "line" => format!("{}px", theme::answer_line_height(reading)),
        "radius" => format!("{}px", theme::R_CARD),
        "scheme" => "dark".into(),
        _ => return None,
    })
}

/// The theme block a page gets: every token on `:root`. Changing it
/// restyles a live page (`WebView::set_theme`).
pub(crate) fn theme_css(reading: ReadingSize) -> String {
    let mut css = String::from(":root{");
    for token in TOKENS {
        let name = token.name;
        if let Some(value) = value(name, reading) {
            css.push_str(&format!("--ferrite-{name}:{value};"));
        }
    }
    css.push_str("color-scheme:dark;}");
    css
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_token_has_a_value() {
        for token in TOKENS {
            let name = token.name;
            assert!(
                value(name, ReadingSize::default()).is_some(),
                "--ferrite-{name} has no value"
            );
        }
        assert_eq!(value("nope", ReadingSize::default()), None);
    }

    #[test]
    fn the_palette_is_the_app_theme() {
        let reading = ReadingSize::default();
        assert_eq!(value("bg", reading).unwrap(), hex(theme::GROUND));
        assert_eq!(value("accent", reading).unwrap(), hex(theme::ACCENT));
        assert_eq!(value("fg", reading).unwrap(), hex(theme::TEXT));
        assert_eq!(
            value("font-size", reading).unwrap(),
            format!("{}px", theme::answer_text_size(reading))
        );
    }

    #[test]
    fn the_block_declares_every_name_once() {
        let css = theme_css(ReadingSize::default());
        for token in TOKENS {
            let name = token.name;
            let decl = format!("--ferrite-{name}:");
            assert_eq!(css.matches(&decl).count(), 1, "{name}");
        }
        assert!(css.starts_with(&format!(":root{{--ferrite-bg:{};", hex(theme::GROUND))));
        assert!(!css.contains("url("), "the theme fetches nothing");
    }

    #[test]
    fn reading_size_restyles_the_text_tokens_only() {
        let small = theme_css(ReadingSize::SMALLEST);
        let large = theme_css(ReadingSize::LARGEST);
        // Each carries its own reading size and line, as the type table
        // sets them, and the two differ.
        let text = |reading: ReadingSize| {
            format!(
                "--ferrite-font-size:{}px;--ferrite-line:{}px;",
                theme::answer_text_size(reading),
                theme::answer_line_height(reading)
            )
        };
        assert!(small.contains(&text(ReadingSize::SMALLEST)), "{small}");
        assert!(large.contains(&text(ReadingSize::LARGEST)), "{large}");
        assert_ne!(text(ReadingSize::SMALLEST), text(ReadingSize::LARGEST));
        fn strip(css: &str) -> Vec<&str> {
            css.split(';')
                .filter(|d| !d.contains("font-size") && !d.contains("-line:"))
                .collect()
        }
        assert_eq!(strip(&small), strip(&large));
    }
}
