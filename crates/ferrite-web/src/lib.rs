//! Ferrite's embedded browser: a web page rendered off-screen by an engine
//! and drawn as an ordinary GPUI image wherever the host's layout puts it
//! (ADR 0013), so scrolling, clipping and popovers need no coordination with
//! a native child view. An agent's visual in the transcript, the Panel's
//! Preview, a ` ```mermaid ` diagram and the Browser are all drawn by it.
//!
//! What the rest of the app sees:
//!
//! - [`boot`], first thing in `main` (a Chromium helper process exits there),
//!   and [`init`] once GPUI is up. Chromium itself starts on the first page.
//! - [`element::WebView`]: a live page as a GPUI view.
//! - [`renderer`]: the screenshot an agent gets back, for core's
//!   `VisualRenderer` seam.
//! - [`diagram`]: a ` ```mermaid ` fence drawn as its diagram (ADR 0016),
//!   by the same engine.
//!
//! Inside: the engine seam ([`web`]: `Engine`/`View`, the Chromium adapter
//! on macOS and Windows, and a fake), the theme tokens a page is styled with
//! ([`tokens`]) and the engine's lazy lifecycle ([`engine`]).
#[cfg(test)]
#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

pub mod browser_control;
pub mod live_annotation;
pub mod diagram;
pub mod element;
pub mod engine;
#[cfg(feature = "browser-smoke")]
pub mod hold_trace;
pub mod renderer;
pub mod samples;
#[cfg(feature = "visual-reference")]
pub mod shots;
#[cfg(feature = "cef")]
pub mod smoke;
pub mod tokens;
pub mod web;

pub use engine::{boot, init};
