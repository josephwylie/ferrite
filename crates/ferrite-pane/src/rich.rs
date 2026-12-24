//! Native rich text with a stable parser per answer run. Appending tokens
//! advances the toolkit parser; unrelated pane renders do not parse again.
use gpui::base::text::{TextView, TextViewState, TextViewStyle};
use gpui::component::input::{Textarea, TextareaState};
use gpui::{prelude::*, px, rems, rgb, App, Entity, Focusable, SharedString, Window};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

use crate::link_target::{LinkTarget, Open};
use ferrite_ui::theme;

pub fn init(cx: &mut App) {
    cx.bind_keys(CONTROL_CONTEXTS.map(|context| {
        gpui::KeyBinding::new("enter", gpui::NoAction {}, Some(context))
    }));
}

/// The key contexts of the transcript's native controls: a code block's
/// actions and an inline link's tab stop (the toolkit's `LinkStop`).
const CONTROL_CONTEXTS: [&str; 2] = ["TranscriptCodeActions", "LinkStop"];

/// Code actions and links form a native keyboard island inside the
/// transcript: Tab walks them and ⏎ presses the focused one.
pub fn controls_focused(window: &Window) -> bool {
    window.context_stack().iter().any(|context| {
        CONTROL_CONTEXTS
            .iter()
            .any(|name| context.contains(name))
    })
}

/// Replace a native text output's source without losing the reader's
/// place: the selection, its direction, and the scroll offset.
fn keep_place(
    state: &mut TextareaState,
    source: &str,
    window: &mut Window,
    cx: &mut gpui::Context<TextareaState>,
) {
    let mut selected = state.selected_range();
    // The native range setter accepts anchor → caret order.
    // Keep backward selections backward across new chunks.
    if !selected.is_empty() && state.cursor() == selected.start {
        selected = selected.end..selected.start;
    }
    let scroll = state.scroll_offset();
    state.set_value(source.to_string(), window, cx);
    // Native setters clip replacement offsets to UTF-8 and
    // defer scroll clamping until the new layout is ready.
    state.set_selected_range(selected, cx);
    state.set_scroll_offset(scroll, cx);
}

#[derive(Clone)]
enum NativeText {
    Rich(Entity<TextViewState>),
    Output(Entity<TextareaState>),
}

/// Which native control a cached source is shown in.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Rich,
    Output,
}

impl NativeText {
    fn is(&self, kind: Kind) -> bool {
        matches!(
            (self, kind),
            (NativeText::Rich(_), Kind::Rich) | (NativeText::Output(_), Kind::Output)
        )
    }
}

struct CachedText {
    source: String,
    state: NativeText,
    touched: u64,
}

/// The kinds of native text a transcript keys under its namespace
/// (`select.rs`): `{kind}{namespace}-…`.
const TEXT_KINDS: [&str; 4] = ["markdown-", "literal-", "thinking-", "output-"];

/// What a Pane's cache may hold of native text, by `held`, and in entries.
const TEXT_BUDGET: usize = 32 * 1024 * 1024;
const TEXT_ENTRIES: usize = 256;

/// The most recent lookups belong to texts being drawn together; none of
/// them is evicted for another, or a frame showing more than the budget
/// would rebuild them all every frame. A frame looks up fewer than this.
const DRAWN_TOGETHER: u64 = 64;

/// What a cached native text holds, its parsed document and laid-out lines
/// with them: measured in Sep 2026 by the memory freed as entries dropped,
/// about 59 KiB for a 317-byte paragraph, 317 KiB for 2 KB and 3.4 MiB for
/// 25 KB of drawn Markdown. Its source bytes alone understate it a
/// hundredfold.
fn held(source: &str) -> usize {
    32 * 1024 + source.len() * 144
}

/// Pane-owned native text entities survive temporarily hidden Subjects. The
/// least recently used run is discarded only at this explicit cache limit:
/// `TEXT_ENTRIES`, or `TEXT_BUDGET` of what the texts hold.
#[derive(Clone, Default)]
pub struct TextCache(
    Rc<RefCell<(u64, HashMap<SharedString, CachedText>, usize)>>,
    Rc<RefCell<(Option<std::path::PathBuf>, Option<crate::preview::Preview>)>>,
    /// The transcript (its namespace) that hosts this cache's path targets:
    /// their ⌘-click (`file_links::PathTarget::scope`).
    Rc<RefCell<Option<SharedString>>>,
);

impl TextCache {
    #[cfg(any(test, feature = "test-support"))]
    pub fn retained_handles(&self) -> usize {
        Rc::strong_count(&self.0)
    }

    /// Every native text this cache holds, by id.
    #[cfg(any(test, feature = "test-support"))]
    pub fn cached_ids(&self) -> Vec<SharedString> {
        self.0.borrow().1.keys().cloned().collect()
    }

    pub fn file_context(&self, cwd: Option<&std::path::Path>, preview: &crate::preview::Preview) {
        *self.1.borrow_mut() = (cwd.map(std::path::Path::to_path_buf), Some(preview.clone()));
    }

    /// Host this cache's path targets in the transcript `scope` (its
    /// namespace): the one drawing now, so its card and ⌘-click route there.
    pub(crate) fn set_path_scope(&self, scope: SharedString) {
        let mut current = self.2.borrow_mut();
        if current.as_ref() != Some(&scope) {
            *current = Some(scope);
        }
    }

    fn path_scope(&self) -> Option<SharedString> {
        self.2.borrow().clone()
    }

    pub fn output_focused(&self, namespace: &str, window: &Window, cx: &App) -> bool {
        let prefix = format!("output-{namespace}-");
        self.0.borrow().1.iter().any(|(id, text)| {
            id.starts_with(&prefix)
                && matches!(&text.state,
                NativeText::Output(state) if state.focus_handle(cx).is_focused(window))
        })
    }

    pub fn clear_output_selection(&self, namespace: &str, cx: &mut App) {
        let prefix = format!("output-{namespace}-");
        for (id, text) in &self.0.borrow().1 {
            if let NativeText::Output(state) = &text.state {
                if id.starts_with(&prefix) && !state.read(cx).selected_range().is_empty() {
                    state.update(cx, |state, cx| {
                        let cursor = state.cursor();
                        state.set_selected_range(cursor..cursor, cx);
                    });
                }
            }
        }
    }

    /// Release every native text built under `namespace`: a transcript's
    /// key that can never be drawn again (its history regenerated under a
    /// new one, or the transcript released).
    pub fn forget_namespace(&self, namespace: &str) {
        let prefixes = TEXT_KINDS.map(|kind| format!("{kind}{namespace}-"));
        let mut cache = self.0.borrow_mut();
        let cache = &mut *cache;
        let mut freed = 0;
        cache.1.retain(|id, text| {
            let stale = prefixes
                .iter()
                .any(|prefix| id.starts_with(prefix.as_str()));
            if stale {
                freed += held(&text.source);
            }
            !stale
        });
        cache.2 -= freed;
    }

    pub fn redirect_namespace(&self, from: &str, to: &str) {
        let mut cache = self.0.borrow_mut();
        let keys: Vec<_> = cache
            .1
            .keys()
            .filter_map(|key| {
                TEXT_KINDS.into_iter().find_map(|kind| {
                    key.strip_prefix(&format!("{kind}{from}"))
                        .map(|tail| (key.clone(), SharedString::from(format!("{kind}{to}{tail}"))))
                })
            })
            .collect();
        for (from, to) in keys {
            if let Some(state) = cache.1.remove(&from) {
                if let Some(replaced) = cache.1.insert(to, state) {
                    cache.2 -= held(&replaced.source);
                }
            }
        }
    }

    fn cached(
        &self,
        id: SharedString,
        source: &str,
        kind: Kind,
        window: &mut Window,
        cx: &mut App,
    ) -> NativeText {
        let mut cache = self.0.borrow_mut();
        // A retained entry of another kind is a different control; it cannot
        // be updated in place, so it is rebuilt.
        if cache.1.get(&id).is_some_and(|text| !text.state.is(kind)) {
            if let Some(old) = cache.1.remove(&id) {
                cache.2 -= held(&old.source);
            }
        }
        cache.0 += 1;
        let touched = cache.0;
        let prior = cache.1.get(&id).map_or(0, |text| held(&text.source));
        let holds = held(source);
        while (!cache.1.contains_key(&id) && cache.1.len() >= TEXT_ENTRIES)
            || cache.2.saturating_sub(prior) + holds > TEXT_BUDGET
        {
            let Some(oldest) = cache
                .1
                .iter()
                .filter(|(key, text)| *key != &id && text.touched + DRAWN_TOGETHER < touched)
                .min_by_key(|(_, text)| text.touched)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            if let Some(old) = cache.1.remove(&oldest) {
                cache.2 -= held(&old.source);
            }
        }
        cache.2 = cache.2.saturating_sub(prior) + holds;
        let text = cache.1.entry(id).or_insert_with(|| CachedText {
            source: source.to_string(),
            state: match kind {
                Kind::Output => NativeText::Output(cx.new(|cx| {
                    let mut state = TextareaState::new(window, cx).auto_grow(1, 12);
                    state.set_value(source.to_string(), window, cx);
                    state
                })),
                Kind::Rich => NativeText::Rich(cx.new(|cx| TextViewState::markdown(source, cx))),
            },
            touched,
        });
        if text.source != source {
            match &text.state {
                NativeText::Rich(state) => state.update(cx, |state, cx| {
                    if let Some(suffix) = source.strip_prefix(&text.source) {
                        state.push_str(suffix, cx);
                    } else {
                        state.set_text(source, cx);
                    }
                }),
                NativeText::Output(state) => {
                    state.update(cx, |state, cx| keep_place(state, source, window, cx))
                }
            }
            text.source = source.to_string();
        }
        text.touched = touched;
        text.state.clone()
    }

    fn state(
        &self,
        id: SharedString,
        source: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<TextViewState> {
        let NativeText::Rich(state) = self.cached(id, source, Kind::Rich, window, cx) else {
            unreachable!("rich text and output have separate namespaces")
        };
        state
    }
}

#[derive(IntoElement)]
pub struct Markdown {
    id: SharedString,
    /// Shared, so a preview's document renders without being copied.
    source: SharedString,
    cache: TextCache,
    muted: bool,
    /// Body ink in place of the default content ink.
    ink: Option<u32>,
    /// The work's tier (`quiet`): muted, its code plain.
    quiet: bool,
    /// One line, never wrapped (`activity`).
    single_line: bool,
    /// A sent prompt's words (`prompt`).
    prompt: bool,
    /// The skills `ferrite-skill:` links name (`skills`).
    skills: std::sync::Arc<[ferrite_core::SessionCommand]>,
    document: Option<gpui::base::TextSelectionDocument>,
    /// A find's occurrences to mark (`crate::find`).
    find: Option<gpui::base::text::TextFind>,
    /// The answer is streaming: each run of words that arrives sharpens in
    /// (`motion::STREAM_FADE`, `TextView::fresh`).
    streaming: bool,
    /// The stream ended at this instant: what still arrives lands within
    /// `motion::STREAM_LAND`.
    landing: Option<std::time::Instant>,
    /// Its paragraphs and list items wrap pretty (`pretty`).
    pretty: bool,
}

impl Markdown {
    pub fn selection_document(
        mut self,
        document: Option<gpui::base::TextSelectionDocument>,
    ) -> Self {
        self.document = document;
        self
    }

    pub fn find(mut self, find: Option<gpui::base::text::TextFind>) -> Self {
        self.find = find;
        self
    }

    /// Bring each run of words that streams in (`streaming`) in out of a
    /// blur; off, any still arriving lands at once.
    pub fn streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }

    /// The stream ended at `ended`: the runs still arriving speed up to land
    /// within `motion::STREAM_LAND` (Claude's fast finish at turn end),
    /// rather than at once.
    pub fn landing(mut self, ended: Option<std::time::Instant>) -> Self {
        self.landing = ended;
        self
    }

    pub fn muted(mut self) -> Self {
        self.muted = true;
        self
    }

    /// Wrap its paragraphs and list items so none ends on a lone word, as
    /// the transcript's prose does (the prototype's
    /// `.tx p,.tx li{text-wrap:pretty}`).
    pub fn pretty(mut self) -> Self {
        self.pretty = true;
        self
    }

    /// Set the body in `ink`, its bold and native links too — a link lifts
    /// by its underline (headings keep their ink).
    pub fn ink(mut self, ink: u32) -> Self {
        self.ink = Some(ink);
        self
    }

    /// Set the run in the work's tier (an activity line): `TEXT_2`
    /// unless inked otherwise, its code (a command, a bundle id) a step
    /// brighter on no chip.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Set the run as an activity line: quiet, one line at its own width,
    /// never wrapped (its box cuts it, `pane::EdgeCut`), its paths plain
    /// words underlined only under the pointer.
    pub fn activity(mut self) -> Self {
        self.single_line = true;
        self.quiet()
    }

    /// A sent prompt's words: its code in the prompt's own chip, and no
    /// prose measure (the bubble is the measure).
    pub fn prompt(mut self) -> Self {
        self.prompt = true;
        self
    }

    /// The skills a prompt's `ferrite-skill:` links name, with the
    /// descriptions their tooltips read.
    pub fn skills(mut self, skills: std::sync::Arc<[ferrite_core::SessionCommand]>) -> Self {
        self.skills = skills;
        self
    }

    pub fn new(
        id: impl Into<SharedString>,
        source: impl Into<SharedString>,
        cache: TextCache,
    ) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            cache,
            muted: false,
            ink: None,
            quiet: false,
            single_line: false,
            prompt: false,
            skills: Default::default(),
            document: None,
            find: None,
            streaming: false,
            landing: None,
            pretty: false,
        }
    }
}

impl gpui::RenderOnce for Markdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // A parsed document keeps parts of the style it was first laid out
        // in (a list's items): a quiet run is laid out apart from the same
        // source drawn plain.
        let key = if self.quiet {
            SharedString::from(format!("{}~quiet", self.id))
        } else {
            self.id.clone()
        };
        let state = self.cache.state(key, &self.source, window, cx);
        // Prose sets its own face (the transcript's, Geist); the inherited
        // style is the Pane's.
        let face: SharedString = theme::FONT_UI.into();
        #[cfg(any(test, feature = "test-support"))]
        testing::record(
            self.id.clone(),
            state.clone(),
            gpui::TextStyle {
                font_family: face.clone(),
                ..window.text_style().clone()
            },
            cx,
        );
        // Headings scale with the reading size the answer row set.
        let base = window.text_style().font_size.to_pixels(window.rem_size());
        let text_style = style_at(window.rem_size(), base);
        let text_style = if self.muted {
            // A thought stays one step down the ink ladder, headings too.
            (1..=6).fold(
                text_style.with_foreground(rgb(theme::TEXT_2).into()),
                |style, level| {
                    style.with_heading(
                        level,
                        heading(base).text_color(rgb(theme::TEXT_2)),
                    )
                },
            )
        } else {
            text_style
        };
        let ink = self.ink.or(self.quiet.then_some(theme::TEXT_2));
        let text_style = match ink {
            Some(ink) => {
                let strong = gpui::HighlightStyle {
                    color: Some(rgb(ink).into()),
                    ..text_style.strong()
                };
                text_style
                    .with_foreground(rgb(ink).into())
                    .with_link(rgb(ink).into())
                    .with_strong(strong)
            }
            None => text_style,
        };
        // A prompt's bubble runs its words its whole width (the
        // prototype's `.turn` has no measure).
        let text_style = if self.quiet {
            text_style
                .with_inline_code(gpui::HighlightStyle {
                    color: Some(rgb(theme::TEXT_2).into()),
                    font_weight: Some(theme::W_BODY),
                    ..Default::default()
                })
                .with_inline_code_wash(None)
        } else {
            text_style
        };
        // A sent prompt's code is Claude's: `TEXT` on a
        // `SEL`, a step over the bubble.
        let text_style = if self.prompt {
            text_style
                .with_inline_code(gpui::HighlightStyle {
                    color: Some(rgb(theme::TEXT).into()),
                    font_weight: Some(theme::W_BODY),
                    ..Default::default()
                })
                .with_inline_code_wash(Some(prompt_code_wash()))
        } else {
            text_style
        };
        let text_style = if self.single_line || self.prompt {
            text_style.with_prose_max_width(None)
        } else {
            text_style
        };
        // An activity line's path is the row's own words, as Claude's are:
        // no link ink, no underline until the pointer is on it.
        let text_style = if self.single_line {
            let words = text_style.foreground();
            text_style
                .with_link(words)
                .with_link_underline(None)
                .with_link_underline_on_hover(true)
        } else {
            text_style
        };
        let text_style =
            text_style.with_prose_wrap(self.pretty.then_some(gpui::TextWrap::Pretty));
        let actions_namespace = self.id.clone();
        let (cwd, preview) = self.cache.1.borrow().clone();
        let scope = self.cache.path_scope();
        let skills = self.skills.clone();
        let link_cwd = cwd.clone();
        let link_preview = preview.clone();
        let link_scope = scope.clone();
        let on_link_click: crate::markdown_image::LinkActivateFn = std::sync::Arc::new(
            move |url, event, window, cx| {
                activate_link(
                    url,
                    event,
                    link_cwd.as_deref(),
                    link_preview.as_ref(),
                    link_scope.clone(),
                    window,
                    cx,
                );
            },
        );
        let cell = theme::tx_cell(f32::from(base));
        let image_ctx = crate::markdown_image::ImageContext {
            id_salt: self.id.clone(),
            text: state.downgrade(),
            cwd: cwd.clone(),
            preview: preview.clone(),
            frame_w: theme::IMAGE_CELLS * cell,
            on_link_click: on_link_click.clone(),
        };
        // A ```mermaid fence draws as its diagram (`visual::diagram`); the
        // fence's Markdown (the source, moved in) says whether it has closed.
        let diagrams = self
            .source
            .contains(crate::visual::diagram::LANGUAGE)
            .then_some(self.source);
        let view = TextView::new(&state)
            .link_renderer(move |url, label, window, cx| {
                // A prompt's skill, as its token.
                if let Some(name) = url.strip_prefix(SKILL_SCHEME) {
                    let skill = skills.iter().find(|skill| skill.name == name)?;
                    return Some(crate::pane::prompt::skill_token(label, skill, window));
                }
                if let Some(id) = url.strip_prefix(THREAD_SCHEME) {
                    let thread = ferrite_core::ThreadId::new(id.parse().ok()?);
                    return Some(crate::link_chip::thread_chip(
                        thread,
                        label,
                        scope.clone(),
                        window,
                    ));
                }
                // An issue ref and an activity line's path stay native links
                // (their underline under the pointer); a click opens them.
                if url.starts_with(ISSUE_SCHEME) || url.starts_with(PATH_SCHEME) {
                    return None;
                }
                let file = crate::file_links::FileLink::resolve(url, cwd.as_deref())?;
                Some(crate::attachments::inline_file(
                    file,
                    label,
                    preview.as_ref(),
                    scope.clone(),
                    window,
                    cx,
                ))
            })
            .image_renderer(move |ix, image, window, cx| {
                Some(crate::markdown_image::render_image(
                    ix, image, &image_ctx, window, cx,
                ))
            })
            .when_some(self.document, |view, document| {
                view.selection_document(document, self.id)
            })
            .find(self.find)
            .fresh((self.streaming || self.landing.is_some()).then(|| streamed_paint(self.landing)))
            .font_family(face)
            .min_w_0()
            // Use natural height inside the transcript's own scroll container.
            .max_lines(if self.single_line { 1 } else { usize::MAX })
            // A list's items take the inherited ink, not the style's.
            .when_some(ink, |view, ink| view.text_color(rgb(ink)))
            .style(text_style)
            .on_link_click(move |url, event, window, cx| on_link_click(url, event, window, cx))
            .when_some(diagrams, |view, source| {
                view.code_block_view(move |block, element, window, cx| {
                    let fence = block.span.and_then(|span| source.get(span.start..span.end));
                    match fence {
                        Some(fence)
                            if block.lang().as_deref()
                                == Some(crate::visual::diagram::LANGUAGE) =>
                        {
                            crate::visual::diagram::or_code(
                                fence,
                                block.code().to_string(),
                                element,
                                f32::from(base),
                                window,
                                cx,
                            )
                        }
                        _ => element,
                    }
                })
            })
            .code_block_actions(move |block, window, cx| {
                let id: SharedString =
                    format!("code-actions-{actions_namespace}-{:?}", block.span).into();
                let code = block.code();
                let language = block.lang();
                let actions = window.use_keyed_state(id, cx, |_, cx| CodeActions {
                    code: code.clone(),
                    language: language.clone(),
                    copied: false,
                    focus: cx.focus_handle(),
                });
                actions.update(cx, |actions, cx| {
                    if actions.code != code || actions.language != language {
                        actions.code = code;
                        actions.language = language;
                        actions.copied = false;
                        cx.notify();
                    }
                });
                actions
            });
        gpui::div()
            .w_full()
            .min_w_0()
            .child(view)
            .into_any_element()
    }
}

fn activate_link(
    url: &SharedString,
    event: &gpui::ClickEvent,
    cwd: Option<&std::path::Path>,
    preview: Option<&crate::preview::Preview>,
    scope: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
) {
    let activate = match event {
        gpui::ClickEvent::Mouse(click) => matches!(
            click.up.button,
            gpui::MouseButton::Left | gpui::MouseButton::Middle
        ),
        gpui::ClickEvent::Keyboard(_) => true,
        gpui::ClickEvent::Touch(click) => !click.long_press,
    };
    if !activate {
        return;
    }
    let target = LinkTarget::resolve(url, cwd);
    if url.starts_with(PATH_SCHEME) {
        if let (LinkTarget::File(file), Some(scope)) = (&target, scope.as_ref()) {
            let at = file
                .location
                .as_deref()
                .and_then(crate::file_links::location_line);
            let target = crate::file_links::PathTarget::new(file.path.clone())
                .at_line(at)
                .in_scope(scope.clone());
            crate::file_links::open_target(&target, window, cx);
            return;
        }
    }
    match (&target, scope) {
        (LinkTarget::RepoPullRequest { number, url }, scope) => {
            let how = Open::of(event);
            let routed = how == Open::Primary
                && scope.is_some_and(|scope| {
                    crate::file_links::open_pull_request(&scope, *number, url.clone(), window, cx)
                });
            if !routed {
                let browser = if how == Open::Primary {
                    Open::Integrated
                } else {
                    how
                };
                LinkTarget::External(url.clone()).open(browser, preview, window, cx);
            }
        }
        _ => {
            target.open(Open::of(event), preview, window, cx);
        }
    }
}

/// Each fenced block holds its own copy confirmation (`COPIED_HOLD_MS`), also
/// while the answer streams.
/// The source comes directly from the native code node, never rendered labels.
struct CodeActions {
    code: SharedString,
    language: Option<SharedString>,
    copied: bool,
    focus: gpui::FocusHandle,
}

impl gpui::Render for CodeActions {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let code = self.code.clone();
        // The overlay covers the whole block (the vendor lays it over the
        // code with no layout of its own). The block's head (the
        // prototype's `.chead`): `CODE_HEAD_H` over the code, the language
        // at the left in `T_XS` mono `TEXT_3`, `S5` in, the actions at the
        // right, `S2` in, shown at rest. Its insets count from inside the
        // block's hairline, which the prototype draws inside its edge.
        let mut actions = gpui::div()
            .key_context("TranscriptCodeActions")
            .track_focus(&self.focus)
            .debug_selector(|| "code-actions".into())
            .absolute()
            .top(px(-theme::HAIRLINE_W))
            .left(px(theme::S5 - theme::HAIRLINE_W))
            .right(px(theme::S2 - theme::HAIRLINE_W))
            .h(px(theme::CODE_HEAD_H))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(theme::CH))
            .font_family(theme::FONT_UI)
            .text_size(px(theme::T_XS))
            .text_color(rgb(theme::TEXT_2))
            .child(
                gpui::div()
                    .debug_selector(|| "code-language".into())
                    .min_w_0()
                    .truncate()
                    .font_family(theme::FONT_CODE)
                    .text_color(rgb(theme::TEXT_3))
                    .children(self.language.clone()),
            );
        let mut shown = gpui::div()
            .flex()
            .items_center()
            .gap(px(theme::S2));
        if self
            .language
            .as_ref()
            .is_some_and(|lang| lang.eq_ignore_ascii_case("html"))
        {
            shown = shown.child(code_action("preview-html", cx).label("Preview").on_click(
                move |_, window, cx| {
                    use gpui::component::WindowExt as _;
                    let html = code.clone();
                    window.open_dialog(cx, move |dialog, window, _| {
                        reading_dialog(
                            dialog,
                            "html-preview",
                            "HTML preview",
                            TextView::html("html-preview-text", html.clone())
                                .style(style(window.rem_size())),
                        )
                    });
                },
            ));
        }
        // `Copy ⌘C`: the key read from the key table, as a mono suffix on a
        // wrapper (a kit button's own tooltip is plain text).
        shown = shown.child(
            gpui::div()
                .id("copy-code-tip")
                .flex_shrink_0()
                .tooltip(ferrite_ui::menu::action_tooltip(
                    "Copy",
                    "cockpit::CopySelection",
                ))
                .child(
                    code_action("copy-code", cx)
                        .debug_selector(|| "copy-code".into())
                        .accessibility_label("Copy code")
                        .child(
                            // At the target's right, where `Copy` stands as
                            // the prototype's does; `Copied` fills it.
                            gpui::div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(theme::S3))
                                .child(ferrite_ui::icons::icon(
                                    if self.copied {
                                        ferrite_ui::icons::CHECK
                                    } else {
                                        ferrite_ui::icons::COPY
                                    },
                                    theme::ICON_SM,
                                    theme::TEXT_2,
                                ))
                                .child(if self.copied { "Copied" } else { "Copy" }),
                        )
                        .when(self.copied, |button| {
                            button.debug_selector(|| "code-copied".into())
                        })
                        .on_click(cx.listener(|view, _, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                view.code.to_string(),
                            ));
                            view.copied = true;
                            cx.notify();
                            // `Copied` holds a moment, then the block's
                            // `Copy` is ready again.
                            let hold = std::time::Duration::from_millis(theme::COPIED_HOLD_MS);
                            cx.spawn(async move |view, cx| {
                                cx.background_executor().timer(hold).await;
                                let _ = view.update(cx, |view, cx| {
                                    view.copied = false;
                                    cx.notify();
                                });
                            })
                            .detach();
                        })),
                ),
        );
        actions = actions.child(shown);
        gpui::div()
            .debug_selector(|| "code-overlay".into())
            .relative()
            .size_full()
            .child(actions)
    }
}

/// A quiet text action in a fence's head (the prototype's `.btn.quiet`):
/// `T_XS` `TEXT_2` with no ground, the hover overlay under the pointer
/// (the one 150ms blend), pressed at once, a stable `CODE_ACTION_MIN_W`
/// target `CTL_XS + S1` high (`.chead .btn`), `S4` in.
fn code_action(id: &'static str, cx: &App) -> gpui::component::button::Button {
    ferrite_ui::components::faded_button(
        id,
        theme::TRANSPARENT.into(),
        theme::HOVER.into(),
        theme::SEL.into(),
        rgb(theme::TEXT_2).into(),
        cx,
    )
    .h(px(theme::CTL_XS + theme::S1))
    .min_w(px(theme::CODE_ACTION_MIN_W))
    .px(px(theme::S4))
    .rounded(px(theme::R_CTL))
    .font_family(theme::FONT_UI)
    .text_size(px(theme::T_XS))
    .line_height(px(theme::LH_SM))
    .flex_shrink_0()
    .tab_stop(true)
}

/// How a streamed run is painted as its words arrive: each new run
/// sharpens out of a blur and settles into place over `STREAM_FADE`
/// (`ferrite_ui::arrival`), and what still arrives when the turn ends
/// (`landing`) lands over `STREAM_LAND`.
fn streamed_paint(landing: Option<std::time::Instant>) -> gpui::base::text::TextFresh {
    gpui::base::text::TextFresh {
        fade: ferrite_ui::motion::STREAM_FADE.duration(),
        ease: Rc::new(|t| ferrite_ui::motion::STREAM_FADE.progress(t)),
        paint: Rc::new(ferrite_ui::arrival::paint_glyph),
        land: landing.map(|ended| (ended, ferrite_ui::motion::STREAM_LAND)),
    }
}

/// A prompt's skill: `[/name](<ferrite-skill:name>)`, drawn in `MERGED`.
pub(crate) const SKILL_SCHEME: &str = "ferrite-skill:";
/// A Thread linked in prose: `[title](ferrite-thread:12)`, drawn as
/// `link_chip::thread_chip`.
pub(crate) const THREAD_SCHEME: &str = "ferrite-thread:";
/// The scheme `file_links::link_targets` gives an issue ref (`#212`).
pub(crate) const ISSUE_SCHEME: &str = "issue:";
/// The scheme of a path in an activity line (a call's argument, a
/// directory): a native link in the line's flow, never a chip,
/// that opens the file as a prose path does.
pub(crate) const PATH_SCHEME: &str = "ferrite-path:";

/// Markdown's look at the Standard reading size (see the WP-B section of
/// `theme.rs` for the rules). Rems convert with the active root font size.
pub fn style(rem_size: gpui::Pixels) -> TextViewStyle {
    style_at(rem_size, px(theme::T_MD))
}

/// Markdown's look for prose set at `base`: headings are its size
/// (`heading_size`), each on its own pixel line height.
pub fn style_at(rem_size: gpui::Pixels, base: gpui::Pixels) -> TextViewStyle {
    let rem = |value: f32| rems(value / f32::from(rem_size));
    let size = f32::from(base);
    let line = theme::prose_line_height(size);
    let cell = theme::tx_cell(size);
    // A fence is set a half step under the prose, as a diff is.
    let code_size = size - theme::TX_BLOCK_STEP;
    let code_line = theme::code_line_height(code_size);
    let mut style = TextViewStyle::default()
        .with_dark(true)
        .with_foreground(rgb(theme::TEXT).into())
        .with_muted_foreground(rgb(theme::TEXT_2).into())
        // Links and paths read `TEXT`, underlined only under the
        // pointer, as T3's are.
        .with_link(rgb(theme::TEXT).into())
        .with_link_underline(Some(rgb(theme::TEXT).into()))
        .with_link_underline_on_hover(true)
        .with_link_focus(Some(theme::PRIMARY_RING.into()))
        // An image in an answer sits in the prompt image's frame:
        // `IMAGE_CELLS` wide at the prose's size, a 1px `LINE` edge.
        .with_image(
            gpui::StyleRefinement::default()
                .w(px(theme::IMAGE_CELLS * cell))
                .rounded(px(theme::R_CARD))
                .border_1()
                .border_color(theme::LINE)
                .bg(theme::CODE_FILL),
        )
        .with_image_gap(px(theme::S4))
        .with_selection(theme::SELECTION.into())
        .with_strong(gpui::HighlightStyle {
            color: Some(rgb(theme::TEXT).into()),
            font_weight: Some(theme::W_STRONG),
            ..Default::default()
        })
        // A fence is the block box (the prototype's `.code`): `CODE_FILL`,
        // `R_CARD` corners, a 1px `LINE`, its head (`CODE_HEAD_H`) and `S1`
        // over the code, `S5` at the sides and under it, a step under the
        // prose on code's line, its code in one `TEXT_2` ink. The hairline takes room here, so the
        // padding gives it back.
        .with_code_background(gpui::transparent_black())
        .with_code_block(
            gpui::StyleRefinement::default()
                .px(px(theme::S5 - theme::HAIRLINE_W))
                .pt(px(theme::CODE_HEAD_H + theme::S1 - theme::HAIRLINE_W))
                .pb(px(theme::S5 - theme::HAIRLINE_W))
                // A fence holds to the measure too (`max-width: 108ch`).
                .max_w(px(theme::MEASURE_CH * cell))
                .w_auto()
                .bg(theme::CODE_FILL)
                .border_1()
                .border_color(theme::LINE)
                .rounded(px(theme::R_CARD))
                .font_family(theme::FONT_CODE)
                .font_weight(theme::W_BODY)
                .text_size(px(code_size))
                .line_height(px(code_line))
                .text_color(rgb(theme::TEXT_2)),
        )
        // Inline code is the file chip's face (`inline_code_wash`): mono
        // `TEXT` at body weight.
        .with_inline_code(gpui::HighlightStyle {
            color: Some(rgb(theme::TEXT).into()),
            font_weight: Some(theme::W_BODY),
            ..Default::default()
        })
        .with_inline_code_font(Some(theme::FONT_CODE.into()))
        .with_inline_code_wash(Some(inline_code_wash()))
        // A table's rules run the full column (Claude's); every column after
        // its first stands `TABLE_COLUMN_W` wide or its content's width —
        // inline code at its own face — past that, the slack before them
        // and no room after the last (the prototype's `.tbl`). Where the
        // contents are wider than the pane, their text wraps; every one
        // left-aligned as Claude's are — numbers too, unless the table's
        // own `---:` asks otherwise; its rules, the head's and the rows',
        // are the one `LINE`.
        .with_border(theme::LINE.into())
        .with_trailing_column_w(Some(px(theme::tx_scaled(theme::TABLE_COLUMN_W, size))))
        .with_table({
            // No box and no ground.
            let mut table = gpui::StyleRefinement::default()
                .border_0()
                .w_auto()
                .bg(gpui::transparent_black());
            table.overflow.x = Some(gpui::Overflow::Scroll);
            table
        })
        // A cell (the prototype's `.tbl td`) is `T_SM` on the prose's
        // line, `S3` above and below; a cell that wraps grows its row. A
        // column's text starts on the column's edge (the first on the
        // prose's), `S5` of room after it. The head (`.tbl th`) is
        // `W_LABEL` `TEXT_3` over a `LINE_2` rule.
        .with_table_cell(ferrite_ui::components::tabular(
            gpui::StyleRefinement::default()
                .border_r_0()
                .pl(px(0.))
                .pr(px(theme::S5))
                .py(px(theme::S3))
                .flex()
                .flex_col()
                .justify_center()
                .text_size(px(theme::tx_scaled(theme::T_SM, size)))
                .line_height(px(line)),
        ))
        .with_table_head(
            gpui::StyleRefinement::default()
                .pt(px(0.))
                .bg(gpui::transparent_black())
                .text_color(rgb(theme::TEXT_3))
                .font_weight(theme::W_LABEL)
                .border_color(theme::LINE_2),
        )
        .with_blockquote(
            gpui::StyleRefinement::default()
                .border_l(px(theme::QUOTE_RULE_W))
                .border_color(theme::LINE)
                .text_color(rgb(theme::TEXT_2))
                .not_italic()
                .pl(px(list_hang(size) - theme::QUOTE_RULE_W))
                .pr(px(0.)),
        )
        .with_rule(
            gpui::StyleRefinement::default()
                .h(px(theme::HAIRLINE_W))
                .bg(theme::LINE)
                .my(px(theme::S2)),
        )
        // Prose holds to the measure (`MEASURE_CH` cells), left-aligned;
        // code, tables and rules keep the column.
        .with_prose_max_width(Some(px((theme::MEASURE_CH * cell).round())))
        // A list (the prototype's `.tx ul`): its text `list_hang` in, the
        // marker in the item's ink `MARKER_GAP` before it.
        .with_list_hang(Some(gpui::base::text::ListHang {
            width: px(list_hang(size)),
            gap: px(MARKER_GAP),
        }))
        .with_list_markers(
            gpui::StyleRefinement::default().text_color(rgb(theme::TEXT)),
            ferrite_ui::components::tabular(
                gpui::StyleRefinement::default().text_color(rgb(theme::TEXT)),
            ),
        )
        // Blocks stand `S5` apart (the prototype's `.ans{gap:12px}`), so
        // an answer reads as one piece; a heading takes the same. A tight
        // list's items stand `S1` further apart than their lines.
        .with_paragraph_gap(rem(theme::tx_scaled(theme::S5, size)))
        .with_list_item_gap(px(theme::S1))
        .with_heading_spacing(rem(0.), None)
        .with_heading_base_font_size(base)
        .with_heading_font_size(|_, base| px(heading_size(f32::from(base))));
    for level in 1..=6 {
        style = style.with_heading(level, heading(base));
    }
    style
}

/// A list marker's room before its item's text: where Blink sets the
/// prototype's disc (`.tx ul`), its ink 11px short of the text.
const MARKER_GAP: f32 = theme::S4 + theme::S1;

/// How far in a list's text starts at reading size `size` (the
/// prototype's `.tx ul{padding-left:18px}`); quoted text starts there too.
fn list_hang(size: f32) -> f32 {
    theme::tx_scaled(theme::S6 + theme::S1, size)
}

/// The inline-code chip's wash, the prototype's inline file chip
/// (`.fchip`): `GLASS` at `R_CHIP` in a `LINE_2` ring, its `S3` of
/// padding laid out as room either side of the run, so the text after it
/// moves along, and the ground painted over that room.
pub fn inline_code_wash() -> gpui::base::text::InlineCodeWash {
    gpui::base::text::InlineCodeWash {
        color: theme::GLASS.hsla(),
        radius: px(theme::R_CHIP),
        // The wash covers the laid-out room either side and no more, so
        // it meets neither neighbouring space.
        overhang: px(0.),
        pad: px(theme::S3),
        inset_y: px(0.),
        ring: Some(theme::LINE_2.hsla()),
    }
}

/// `inline_code_wash` in a sent prompt's bubble: `SEL`.
fn prompt_code_wash() -> gpui::base::text::InlineCodeWash {
    gpui::base::text::InlineCodeWash {
        color: theme::SEL.hsla(),
        ..inline_code_wash()
    }
}

/// A heading's size at prose size `base`: the body's, on a whole pixel.
/// Every level stands apart by weight and ink alone (`heading`).
fn heading_size(base: f32) -> f32 {
    base.round()
}

/// A heading's weight, ink and pixel line height at prose size `base`.
fn heading(base: gpui::Pixels) -> gpui::StyleRefinement {
    let size = heading_size(f32::from(base));
    gpui::StyleRefinement::default()
        .font_weight(theme::W_STRONG)
        .text_color(rgb(theme::TEXT))
        .line_height(px(theme::prose_line_height(size)))
}

/// A code token's highlight: ink by class (slice 01 §2.6), comments italic.
/// The one mapping both the Markdown fence and the plain fallback paint.
pub(crate) fn syntax_style(class: ferrite_core::transcript::Class) -> gpui::HighlightStyle {
    use ferrite_core::transcript::Class;
    let ink = match class {
        Class::Plain => theme::SYN_PLAIN,
        Class::Keyword => theme::SYN_KEYWORD,
        Class::Str => theme::SYN_STRING,
        Class::Number => theme::SYN_NUMBER,
        Class::Comment => theme::SYN_COMMENT,
        Class::Function => theme::SYN_FUNCTION,
        Class::Type => theme::SYN_TYPE,
        Class::Punct => theme::SYN_PUNCT,
    };
    gpui::HighlightStyle {
        color: Some(rgb(ink).into()),
        font_style: (class == Class::Comment).then_some(gpui::FontStyle::Italic),
        ..Default::default()
    }
}

/// Literal provider output shares Markdown's selection engine and keeps
/// the parent's typography. A collision-free code fence preserves exact text.
#[derive(IntoElement)]
pub struct Literal {
    pub id: SharedString,
    pub text: SharedString,
    pub highlights: Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>,
    pub cache: TextCache,
    pub document: Option<gpui::base::TextSelectionDocument>,
    /// A find's occurrences to mark (`crate::find`).
    pub find: Option<gpui::base::text::TextFind>,
}

/// The same literal document feeds native rendering and offscreen copy.
pub(crate) fn literal_source(text: &str) -> String {
    let fence = "`".repeat(
        text.split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(3),
    );
    format!("{fence}\n{text}\n{fence}")
}

impl gpui::RenderOnce for Literal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let inherited = window.text_style();
        let source = literal_source(&self.text);
        let highlights = self.highlights;
        let text = self.text.clone();
        let style = style(window.rem_size())
            .with_foreground(inherited.color)
            .with_paragraph_gap(rems(0.))
            .with_code_background(gpui::transparent_black())
            .with_code_block(
                gpui::StyleRefinement::default()
                    .p_0()
                    .font_family(inherited.font_family.clone())
                    .text_size(inherited.font_size.to_pixels(window.rem_size()))
                    .line_height(inherited.line_height_in_pixels(window.rem_size())),
            );
        let state = self.cache.state(self.id.clone(), &source, window, cx);
        #[cfg(any(test, feature = "test-support"))]
        testing::record(self.id.clone(), state.clone(), inherited.clone(), cx);
        TextView::new(&state)
            .when_some(self.document, |view, document| {
                view.selection_document(document, self.id)
            })
            .find(self.find)
            .w_full()
            .min_w_0()
            // Use natural height inside the transcript's own scroll container.
            .max_lines(usize::MAX)
            .style(style)
            // The retained state re-parses off the main thread, so for a frame
            // after the text changes its block still holds the previous text.
            // The highlights index this text; they wait for its parse.
            .code_block_highlighter(move |block| {
                if block.code() == text {
                    highlights.clone()
                } else {
                    Vec::new()
                }
            })
    }
}

/// Large tool disclosures use the toolkit's virtualized text input layout.
/// One exact source preserves Unicode/newlines and avoids Markdown's per-glyph
/// selection hit regions for very long lines. The native control owns copying.
#[derive(IntoElement)]
pub struct Output {
    pub id: SharedString,
    pub text: SharedString,
    pub cache: TextCache,
    pub aria_label: SharedString,
    pub fill: bool,
    /// A find's occurrences to mark (`crate::find`).
    pub find: Option<gpui::base::text::TextFind>,
}

impl gpui::RenderOnce for Output {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let NativeText::Output(state) =
            self.cache
                .cached(self.id.clone(), &self.text, Kind::Output, window, cx)
        else {
            unreachable!("output has its own namespace")
        };
        state.update(cx, |state, cx| state.set_find(self.find, cx));
        #[cfg(any(test, feature = "test-support"))]
        testing::record_output(self.id, state.clone(), cx);
        Textarea::new(&state)
            .readonly(true)
            .appearance(false)
            .bordered(false)
            .aria_label(self.aria_label)
            .w_full()
            .min_w_0()
            .when(self.fill, |view| view.h_full())
            .p_0()
            .font_family(window.text_style().font_family.clone())
            .text_size(window.text_style().font_size.to_pixels(window.rem_size()))
            .text_color(window.text_style().color)
    }
}

/// A dialog to read in (the HTML preview, What's New), on the sheet
/// recipe: raised, the strong edge (the kit's border), the Pane radius, a
/// mono title, over prose at reading width that scrolls past
/// `READING_DIALOG_MAX_H`.
pub fn reading_dialog(
    dialog: gpui::component::dialog::Dialog,
    id: &'static str,
    title: impl Into<SharedString>,
    body: impl IntoElement,
) -> gpui::component::dialog::Dialog {
    dialog
        .title(
            gpui::div()
                .font_family(theme::FONT_UI)
                .text_size(px(theme::T_MD))
                .line_height(px(theme::LH_LG))
                .font_weight(theme::W_LABEL)
                .text_color(rgb(theme::TEXT))
                .child(title.into()),
        )
        .width(px(theme::TX_W))
        .bg(rgb(theme::FLOAT))
        .rounded(px(theme::R_PANE))
        .child(
            gpui::div()
                .id(id)
                .font_family(theme::FONT_UI)
                .text_size(px(theme::T_MD))
                .line_height(px(theme::LH_TX))
                .text_color(rgb(theme::TEXT))
                .max_h(px(theme::READING_DIALOG_MAX_H))
                .overflow_y_scroll()
                .child(body),
        )
}

#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use super::*;
    use std::collections::HashMap;

    /// Each text by its id, held by its cache alone.
    #[derive(Default)]
    struct Views(HashMap<SharedString, (gpui::WeakEntity<TextViewState>, gpui::TextStyle)>);
    impl gpui::Global for Views {}

    #[derive(Default)]
    struct Outputs(HashMap<SharedString, gpui::WeakEntity<TextareaState>>);
    impl gpui::Global for Outputs {}

    /// Native text wrapper renders, keyed by the stable text identity. Kept
    /// separate from the entity registries: a cached entity may render again
    /// without being reconstructed.
    #[derive(Default)]
    struct Renders(HashMap<SharedString, usize>);
    impl gpui::Global for Renders {}

    fn record_render(id: &SharedString, cx: &mut App) {
        if cx.try_global::<Renders>().is_none() {
            cx.set_global(Renders::default());
        }
        *cx.global_mut::<Renders>().0.entry(id.clone()).or_default() += 1;
    }

    pub fn reset_renders(cx: &mut App) {
        if cx.try_global::<Renders>().is_none() {
            cx.set_global(Renders::default());
        } else {
            cx.global_mut::<Renders>().0.clear();
        }
    }

    pub fn renders_with_prefix(prefix: &str, cx: &App) -> usize {
        cx.try_global::<Renders>()
            .map(|renders| {
                renders
                    .0
                    .iter()
                    .filter(|(id, _)| id.starts_with(prefix))
                    .map(|(_, count)| count)
                    .sum()
            })
            .unwrap_or_default()
    }

    /// The native wrappers seen in a clean render, independent of how often
    /// GPUI scheduled each during the frame.
    pub fn rendered_identities_with_prefix(prefix: &str, cx: &App) -> Vec<SharedString> {
        cx.try_global::<Renders>()
            .map(|renders| {
                renders
                    .0
                    .keys()
                    .filter(|id| id.starts_with(prefix))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn record_output(id: SharedString, state: Entity<TextareaState>, cx: &mut App) {
        if cx.try_global::<Outputs>().is_none() {
            cx.set_global(Outputs::default());
        }
        record_render(&id, cx);
        cx.global_mut::<Outputs>().0.insert(id, state.downgrade());
    }

    pub fn output(id: &str, cx: &App) -> Option<Entity<TextareaState>> {
        cx.try_global::<Outputs>()?.0.get(id)?.upgrade()
    }

    pub(super) fn view(id: &str, cx: &App) -> Option<Entity<TextViewState>> {
        cx.global::<Views>().0.get(id)?.0.upgrade()
    }

    fn first<'a>(prefix: &str, cx: &'a App) -> Option<(Entity<TextViewState>, &'a gpui::TextStyle)> {
        let mut views = cx.global::<Views>().0.iter();
        views.find_map(|(id, (state, style))| {
            id.starts_with(prefix).then(|| state.upgrade()).flatten().map(|state| (state, style))
        })
    }

    /// Every text that still stands.
    pub(super) fn views(cx: &App) -> Vec<Entity<TextViewState>> {
        cx.global::<Views>().0.values().filter_map(|(state, _)| state.upgrade()).collect()
    }

    pub fn first_entity(prefix: &str, cx: &App) -> Option<gpui::EntityId> {
        first(prefix, cx).map(|(state, _)| state.entity_id())
    }

    /// Read the native parser's actual output after a fixture has settled.
    pub fn full_text(prefix: &str, cx: &mut App) -> Option<String> {
        let (state, _) = first(prefix, cx)?;
        state.update(cx, |state, cx| state.select_all(cx));
        Some(state.read(cx).selected_text())
    }

    pub fn selected_text(prefix: &str, cx: &App) -> Option<String> {
        first(prefix, cx).map(|(state, _)| state.read(cx).selected_text())
    }

    /// The face a recorded text view was laid out in (its inherited family,
    /// or a Markdown view's prose face).
    pub fn font_family(prefix: &str, cx: &App) -> Option<SharedString> {
        first(prefix, cx).map(|(_, style)| style.font_family.clone())
    }

    pub fn font_size(prefix: &str, cx: &App) -> Option<gpui::Pixels> {
        first(prefix, cx).map(|(_, style)| style.font_size.to_pixels(px(theme::T_MD)))
    }

    pub fn record(
        id: SharedString,
        state: Entity<TextViewState>,
        style: gpui::TextStyle,
        cx: &mut App,
    ) {
        if cx.try_global::<Views>().is_none() {
            cx.set_global(Views::default());
        }
        record_render(&id, cx);
        cx.global_mut::<Views>().0.insert(id, (state.downgrade(), style));
    }

    pub fn bounds(id: &str, item: usize, cx: &App) -> Option<gpui::Bounds<gpui::Pixels>> {
        let state = view(id, cx)?;
        let state = state.read(cx);
        state.list_state().bounds_for_item(item).or_else(|| (item == 0).then(|| state.bounds()))
    }

    pub fn select_all(cx: &mut App) {
        for state in views(cx) {
            state.update(cx, |state, cx| state.select_all(cx));
        }
    }

    // Aim within simple paragraph fixtures using native view bounds and font metrics.
    pub fn caret(
        id: &str,
        item: usize,
        paragraphs: usize,
        text: &str,
        byte: usize,
        window: &Window,
        cx: &App,
    ) -> Option<gpui::Point<gpui::Pixels>> {
        let (state, style) = cx.global::<Views>().0.get(id)?;
        let mut bounds = state.upgrade()?.read(cx).bounds();
        let size = style.font_size.to_pixels(window.rem_size());
        let gap = px(theme::tx_scaled(theme::S5, f32::from(size)));
        let stride = (bounds.size.height + gap) / paragraphs.max(1) as f32;
        let line_height = stride - gap;
        bounds.origin.y += stride * item as f32;
        let run = gpui::TextRun {
            len: text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.to_string().into(), size, &[run], None);
        Some(gpui::point(
            bounds.left() + line.x_for_index(byte) + px(0.5),
            bounds.top() + line_height * 0.5,
        ))
    }

    /// Aim at a byte through the native wrapper's actual wrapped line layout.
    /// Unlike `caret`, this is for a single markdown paragraph that wraps.
    pub fn wrapped_caret(
        id: &str,
        text: &str,
        byte: usize,
        window: &Window,
        cx: &App,
    ) -> Option<gpui::Point<gpui::Pixels>> {
        let (state, style) = cx.global::<Views>().0.get(id)?;
        let bounds = state.upgrade()?.read(cx).bounds();
        // A paragraph wraps at the prose measure (`MEASURE_CH` cells at its
        // size) inside a wider view.
        let font_size = style.font_size.to_pixels(window.rem_size());
        let measure = (theme::MEASURE_CH * theme::tx_cell(f32::from(font_size))).round();
        let wrap = bounds.size.width.min(px(measure));
        let line_height = style.line_height_in_pixels(window.rem_size());
        let run = gpui::TextRun {
            len: text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = window
            .text_system()
            .shape_text(text.into(), font_size, &[run], Some(wrap), None)
            .ok()?
            .into_iter()
            .next()?;
        let position = layout.position_for_index(byte, line_height)?;
        Some(gpui::point(
            bounds.left() + position.x + px(0.5),
            bounds.top() + position.y + line_height * 0.5,
        ))
    }
}

#[cfg(test)]
pub(crate) use file_link_tests::WideCode;

#[cfg(test)]
mod file_link_tests {
    use super::*;
    use gpui::{div, Context, Modifiers, Render, TestAppContext, VisualTestContext};

    struct LinkFixture {
        cache: TextCache,
        source: String,
        cwd: std::path::PathBuf,
        preview: crate::preview::Preview,
        font_size: f32,
        line_height: Option<f32>,
    }
    impl Render for LinkFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.cache.file_context(Some(&self.cwd), &self.preview);
            use gpui::base::ElementExt;
            div().flex().size_full().child(
                div().flex_1().min_w_0().child(
                    div().size_full().child(
                        div()
                            .text_size(px(self.font_size))
                            .when_some(self.line_height, |this, line| this.line_height(px(line)))
                            .child(Markdown::new(
                                "file-link-fixture",
                                self.source.clone(),
                                self.cache.clone(),
                            ))
                            .text_selection_scope(gpui::base::TextSelectionScopeId::default()),
                    ),
                ),
            )
        }
    }

    fn fixture<'a>(
        cx: &'a mut TestAppContext,
        source: &str,
    ) -> (Entity<LinkFixture>, &'a mut VisualTestContext) {
        cx.update(crate::pane::init_components);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let preview = crate::preview::Preview::new(cx);
            let view = cx.new(|_| LinkFixture {
                cache: TextCache::default(),
                source: source.into(),
                cwd: std::env::temp_dir(),
                preview,
                font_size: theme::T_MD,
                line_height: None,
            });
            gpui::component::Root::new(view, window, cx).bordered(false)
        });
        let view = root.read_with(cx, |root, _| {
            root.view().clone().downcast::<LinkFixture>().unwrap()
        });
        (view, cx)
    }

    /// The card of the link to `name`, written with `/` as an agent does: the
    /// link resolves to a path in the platform's separators.
    fn card(cx: &mut VisualTestContext, name: &str) -> gpui::Bounds<gpui::Pixels> {
        let mut path = std::env::temp_dir();
        path.extend(name.split('/'));
        cx.debug_bounds(Box::leak(
            format!("file-attachment-{}", path.display()).into_boxed_str(),
        ))
        .unwrap()
    }

    #[gpui::test]
    fn list_text_columns_align_across_digits_continuations_and_reading_sizes(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = fixture(cx, "");
        cx.simulate_resize(gpui::size(px(320.), px(720.)));
        for font_size in [14., 18.] {
            for start in [9_u32, 99] {
                let indent = " ".repeat(start.to_string().len() + 2);
                let source = format!(
                    "{start}. [first](first.md) with a description that wraps onto another line.\n\n{indent}[continued](continued.md)\n\n{indent}- [nested](nested.md)\n\n{indent}[resumed](resumed.md)\n{}. [second](second.md)",
                    start + 1,
                );
                view.update(cx, |view, cx| {
                    view.font_size = font_size;
                    view.source = source;
                    cx.notify();
                });
                cx.run_until_parked();
                let first = card(cx, "first.md");
                let continued = card(cx, "continued.md");
                let second = card(cx, "second.md");
                let resumed = card(cx, "resumed.md");
                let nested = card(cx, "nested.md");
                assert!(
                    (first.left() - second.left()).abs() < px(0.5),
                    "{start} and {} share one text column at {font_size}px: {first:?}, {second:?}",
                    start + 1,
                );
                assert!(
                    (first.left() - continued.left()).abs() < px(0.5),
                    "continuation starts at the text column: {first:?}, {continued:?}"
                );
                assert!(
                    (first.left() - resumed.left()).abs() < px(0.5),
                    "continuation after a nested list keeps its original text column"
                );
                assert!(nested.left() >= first.left() + px(font_size));
                assert!(nested.right() <= px(320.));
                let selected =
                    cx.update(|_, cx| testing::full_text("file-link-fixture", cx).unwrap());
                assert_eq!(
                    selected.trim_end(),
                    "first with a description that wraps onto another line.\ncontinued\nnested\nresumed\nsecond"
                );
                cx.simulate_resize(gpui::size(px(300.), px(720.)));
                cx.run_until_parked();
                assert_eq!(
                    cx.update(|_, cx| testing::selected_text("file-link-fixture", cx)),
                    Some(selected),
                    "resizing the measured list preserves exact selected text"
                );
                cx.simulate_resize(gpui::size(px(320.), px(720.)));
            }
            // One hang for every list and quote: bullet text, ordinal text
            // (one digit or two) and quoted text all start `list_hang` in
            // at the reading size.
            view.update(cx, |view, cx| {
                view.source = "- [bullet](ul.md)\n\ntext\n\n9. [nine](nine.md)\n10. [ten](ten.md)\n\ntext\n\n> [quoted](quote.md)".into();
                cx.notify();
            });
            cx.run_until_parked();
            let bullet = card(cx, "ul.md");
            let hang = px(list_hang(font_size));
            assert!(
                (bullet.left() - hang).abs() < px(0.5),
                "list text hangs its 18px in at {font_size}px: {bullet:?}"
            );
            let quote = card(cx, "quote.md");
            assert!(
                (quote.left() - bullet.left()).abs() < px(0.5),
                "quoted text shares the bullet's text column at {font_size}px: {quote:?}, {bullet:?}"
            );
            // An ordered list takes the same hang unless its widest marker
            // (in the face the window shapes it in) and its gap outgrow it:
            // with Geist's figures that is only from 100 up.
            let ten = cx.update(|window, _| {
                let run = gpui::TextRun {
                    len: 3,
                    font: window.text_style().font(),
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window
                    .text_system()
                    .layout_line("10.", px(font_size), &[run], None)
                    .width
            });
            let column = hang.max(ten + px(MARKER_GAP));
            let (nine, ten) = (card(cx, "nine.md"), card(cx, "ten.md"));
            assert!(
                (nine.left() - ten.left()).abs() < px(0.5),
                "9. and 10. share one column: {nine:?}, {ten:?}"
            );
            assert!(
                (nine.left() - column).abs() < px(0.5),
                "the ordered column is the hang or the widest marker: {nine:?} vs {column:?}"
            );
        }
    }

    /// A fence is its head row and its code in the block box: `CODE_HEAD_H`
    /// and `S1` over a line of code, `S5` under it, the 1px hairline inside
    /// that. The header overlay takes
    /// no layout of its own, and revealing the actions from the keyboard
    /// moves nothing.
    #[gpui::test]
    fn a_fence_is_its_header_code_and_padding_and_its_actions_take_no_room(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = fixture(cx, "```rust\nfn main() {}\n```");
        cx.simulate_resize(gpui::size(px(420.), px(300.)));
        cx.run_until_parked();
        let block = cx.update(|_, cx| testing::bounds("file-link-fixture", 0, cx).unwrap());
        assert_eq!(
            block.size.height,
            px(
                theme::code_line_height(theme::T_MD - theme::TX_BLOCK_STEP)
                    + theme::CODE_HEAD_H
                    + theme::S1
                    + theme::S5
            ),
            "a header and one line of code in its box"
        );
        let actions = cx
            .debug_bounds("code-actions")
            .expect("the overlay is laid out at rest");
        assert!(actions.top() >= block.top() && actions.right() <= block.right());
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| testing::bounds("file-link-fixture", 0, cx).unwrap()),
            block,
            "revealing the actions leaves the block where it was"
        );
        assert_eq!(cx.debug_bounds("code-actions"), Some(actions));
    }

    const MERMAID: &str = "Before\n\n```mermaid\ngraph TD\n  a --> b\n```\n\nAfter";

    /// A ```mermaid fence shows as code, asks for its diagram once that code
    /// is on screen, and shows the diagram (cropped to what it drew, at its
    /// own height) once drawn.
    #[gpui::test]
    fn a_mermaid_fence_draws_as_its_diagram(cx: &mut TestAppContext) {
        let engine = std::rc::Rc::new(crate::visual::web::fake::FakeEngine::new());
        cx.update(|cx| {
            crate::visual::engine::Visuals::install(engine.clone(), cx);
            crate::visual::diagram::init(true, cx);
        });
        let (_, cx) = fixture(cx, MERMAID);
        cx.simulate_resize(gpui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("mermaid-diagram").is_none(),
            "code until drawn"
        );
        assert_eq!(
            engine.journal().len(),
            1,
            "one page opened: {:?}",
            engine.journal()
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let diagram = cx
            .debug_bounds("mermaid-diagram")
            .expect("the diagram replaces the fence");
        let height = crate::visual::web::fake::CONTENT_HEIGHT as f32;
        assert!(
            (diagram.size.height - px(height)).abs() < px(1.),
            "{diagram:?}"
        );
        assert_eq!(
            engine.live_views(),
            0,
            "no page stays open for a drawn diagram"
        );
    }

    /// A fence in a quote closes on a quoted line, and draws all the same.
    #[gpui::test]
    fn a_mermaid_fence_in_a_quote_draws(cx: &mut TestAppContext) {
        let engine = std::rc::Rc::new(crate::visual::web::fake::FakeEngine::new());
        cx.update(|cx| {
            crate::visual::engine::Visuals::install(engine.clone(), cx);
            crate::visual::diagram::init(true, cx);
        });
        let (_, cx) = fixture(cx, "> ```mermaid\n> graph TD\n> ```\n\nAfter");
        cx.simulate_resize(gpui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("mermaid-diagram").is_some());
    }

    /// Without an engine, or with visuals off, the fence stays code.
    #[gpui::test]
    fn a_mermaid_fence_stays_code_without_visuals(cx: &mut TestAppContext) {
        cx.update(|cx| crate::visual::diagram::init(true, cx));
        let (_, cx) = fixture(cx, MERMAID);
        cx.simulate_resize(gpui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("mermaid-diagram").is_none());
        assert!(
            cx.debug_bounds("code-actions").is_some(),
            "the fence is drawn"
        );
    }

    #[gpui::test]
    fn a_mermaid_fence_stays_code_with_visuals_off(cx: &mut TestAppContext) {
        let engine = std::rc::Rc::new(crate::visual::web::fake::FakeEngine::new());
        cx.update(|cx| {
            crate::visual::engine::Visuals::install(engine.clone(), cx);
            crate::visual::diagram::init(false, cx);
        });
        let (_, cx) = fixture(cx, MERMAID);
        cx.simulate_resize(gpui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        assert!(engine.journal().is_empty(), "nothing is drawn");
        assert!(cx.debug_bounds("mermaid-diagram").is_none());
    }

    /// Laid out, a fence and a table wider than the column both end on the
    /// column's edge, never past it.
    #[gpui::test]
    fn wide_blocks_end_on_the_column_edge(cx: &mut TestAppContext) {
        let wide = "X".repeat(120);
        let source = format!(
            "Before\n\n```rust\nlet a = 1;\n```\n\n| a | b |\n|---|---|\n| {wide} | 1 |\n\nAfter"
        );
        let (_view, cx) = fixture(cx, &source);
        cx.simulate_resize(gpui::size(px(420.), px(520.)));
        cx.run_until_parked();
        let fence = cx.debug_bounds("code-overlay").expect("the fence");
        let table = cx
            .debug_bounds("horizontal-scroll-viewport")
            .expect("the table's viewport");
        assert!(
            (fence.right() - px(420.)).abs() <= px(1.),
            "the fence ends on the column: {fence:?}"
        );
        // The fence's overlay sits inside its 1px border; the table's
        // viewport is the box itself.
        assert!(
            (table.right() - px(420.)).abs() <= px(1.),
            "the table ends where the fence does: {table:?} / {fence:?}"
        );
    }

    /// CP7 regression 3: a table that fits its column wraps no cell —
    /// inline code is measured in its own face with its chip's room, and
    /// the spare width is shared out — so each row stays one
    /// `BAR` line under the head, as Claude's does.
    #[gpui::test]
    fn a_table_that_fits_keeps_its_code_on_one_line(cx: &mut TestAppContext) {
        let source = "| Command | Result |\n| --- | --- |\n| `ls /definitely-missing-dir` | Exit 1: `No such file or directory` |\n| `sleep 15 && echo done` | Exit 0: printed `done` after 15s |";
        let (_view, cx) = fixture(cx, source);
        cx.simulate_resize(gpui::size(px(640.), px(400.)));
        cx.run_until_parked();
        let track = cx
            .debug_bounds("markdown-table-track")
            .expect("the table's track");
        let one_line = theme::BAR_LG + 2.0 * theme::BAR + 2.0;
        assert!(
            f32::from(track.size.height) <= one_line,
            "every cell on one line: {track:?}, at most {one_line}"
        );
    }

    /// The table track's size and the room it has, in a column `width` wide.
    fn table_track(
        cx: &mut TestAppContext,
        source: &str,
        width: f32,
    ) -> (gpui::Size<gpui::Pixels>, gpui::Pixels) {
        let (_view, cx) = fixture(cx, source);
        cx.simulate_resize(gpui::size(px(width), px(900.)));
        cx.run_until_parked();
        let track = cx
            .debug_bounds("markdown-table-track")
            .expect("the table's track");
        let viewport = cx
            .debug_bounds("horizontal-scroll-viewport")
            .expect("the table's viewport");
        (track.size, viewport.size.width)
    }

    /// Prose in any column wraps inside the pane: nothing is left past its
    /// edge to scroll to.
    #[gpui::test]
    fn a_table_of_sentences_wraps_inside_the_pane(cx: &mut TestAppContext) {
        let sentence = "Moves the conversation, unpushed commits and uncommitted files over";
        for source in [
            format!("| What | Why |\n|---|---|\n| **{sentence}** (#1) | {sentence}. {sentence}. `git worktree add` |"),
            format!("| # | What | Why | Cost |\n|---|---|---|---|\n| 1 | {sentence} | {sentence} | {sentence} |"),
        ] {
            for width in [420., 640., 1000.] {
                let (track, room) = table_track(cx, &source, width);
                assert!(
                    track.width <= room + px(1.),
                    "{track:?} in {room:?} at {width}: {source}"
                );
                assert!(
                    f32::from(track.height) > theme::BAR_LG + theme::BAR + 2.0,
                    "the sentences wrap: {track:?} at {width}"
                );
            }
        }
    }

    /// A file link in a cell is drawn whole beside prose that can wrap, and
    /// inside its cell where there is no room for that.
    #[gpui::test]
    fn a_file_link_in_a_table_is_not_cut(cx: &mut TestAppContext) {
        let path = "crates/ferrite-pane/src/rich.rs";
        let (_view, cx) = fixture(cx, &format!("See [{path}]({path})"));
        cx.simulate_resize(gpui::size(px(1000.), px(900.)));
        cx.run_until_parked();
        let whole = card(cx, path).size.width;

        let prose = "What changed in the file, in a sentence that needs to wrap";
        for (cell, source) in [
            (
                "markdown-table-cell-1-0",
                format!("| File | What |\n|---|---|\n| [{path}]({path}) | {prose} |"),
            ),
            (
                "markdown-table-cell-1-1",
                format!("| What | File |\n|---|---|\n| {prose} | [{path}]({path}) |"),
            ),
            (
                "markdown-table-cell-1-1",
                format!("| What | File | Why |\n|---|---|---|\n| {prose} | [{path}]({path}) | {prose} |"),
            ),
        ] {
            let (_view, cx) = fixture(cx, &source);
            for (width, fits) in [(1000., true), (600., true), (280., false)] {
                cx.simulate_resize(gpui::size(px(width), px(900.)));
                cx.run_until_parked();
                let chip = card(cx, path);
                let cell = cx.debug_bounds(cell).expect("the file's cell");
                assert!(
                    chip.right() <= cell.right(),
                    "{chip:?} in {cell:?} at {width}: {source}"
                );
                assert_eq!(chip.size.width == whole, fits, "{chip:?} at {width}: {source}");
            }
        }
    }

    #[gpui::test]
    fn fenced_code_copy_preserves_source_and_confirms_without_copying_chrome(
        cx: &mut TestAppContext,
    ) {
        let code = "    first  line\n\tλ🙂 with spaces  \n\nlast";
        let (view, cx) = fixture(cx, &format!("Before\n\n```rust\n{code}\n```\n\nAfter"));
        cx.simulate_resize(gpui::size(px(420.), px(520.)));
        cx.run_until_parked();
        let copy = cx
            .debug_bounds("copy-code")
            .expect("fenced blocks expose Copy");
        assert!(copy.size.height >= px(theme::LH_LG));
        assert!(copy.size.width >= px(theme::CODE_ACTION_MIN_W));
        // The padded edge belongs to the action, not text selection behind it.
        cx.simulate_click(
            gpui::point(copy.left() + px(2.), copy.center().y),
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("code-copied"), Some(copy));
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some(code)
        );
        assert!(
            cx.debug_bounds("code-copied").is_some(),
            "copy has local confirmation"
        );
        cx.update(|window, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("stale".into()));
            window.focus_next(cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some(code)
        );
        let before = cx.update(|_, cx| testing::first_entity("file-link-fixture", cx).unwrap());
        view.update(cx, |view, cx| {
            view.source.push_str(" more prose");
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(testing::first_entity("file-link-fixture", cx), Some(before));
            let selected = testing::full_text("file-link-fixture", cx).unwrap();
            assert!(selected.contains(code));
            assert!(!selected.contains("Copied"), "header is not source content");
        });
        assert!(
            cx.debug_bounds("code-copied").is_some(),
            "appending prose retains block feedback"
        );
    }

    /// A fence's header stands in the block's top: the language at the
    /// left, the code's inset in from the block's edge, and the actions the
    /// head's inset in from the right, on one `LH_LG` line. The overlay lies
    /// inside the block's hairline; the header counts from the block's outer
    /// edge, as the prototype's inset ring does. A fence with no language
    /// says nothing at the left.
    #[gpui::test]
    fn a_fences_header_holds_its_language_and_its_actions(cx: &mut TestAppContext) {
        let (view, cx) = fixture(
            cx,
            "```rust
let count = 2;
```",
        );
        cx.simulate_resize(gpui::size(px(520.), px(400.)));
        cx.run_until_parked();
        let block = cx
            .debug_bounds("code-overlay")
            .expect("the block's overlay");
        let row = cx.debug_bounds("code-actions").expect("the header row");
        let language = cx.debug_bounds("code-language").expect("the language");
        let ring = px(theme::HAIRLINE_W);
        assert_eq!(row.top(), block.top() - ring);
        // Within a pixel's snap.
        assert!(
            (row.left() - (block.left() - ring) - px(theme::S5)).abs() < px(0.5),
            "the language sits the code's inset in from the left"
        );
        assert!(
            ((block.right() + ring) - row.right() - px(theme::S2)).abs() < px(0.5),
            "the actions sit the head's inset in from the right"
        );
        assert_eq!(row.size.height, px(theme::CODE_HEAD_H));
        assert_eq!(language.left(), row.left());
        view.update(cx, |view, cx| {
            view.source = "```\nplain\n```".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("code-language")
                .is_none_or(|language| language.size.width == px(0.)),
            "no language, nothing at the left"
        );
    }

    #[gpui::test]
    fn code_copy_uses_the_new_source_after_a_stream_update(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx, "```\n    before\n```");
        cx.run_until_parked();
        let copy = cx.debug_bounds("copy-code").unwrap().center();
        cx.simulate_click(copy, Modifiers::default());
        view.update(cx, |view, cx| {
            view.source = "```\n    after\n\tnew line\n```".into();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("code-copied").is_none());
        let copy = cx.debug_bounds("copy-code").unwrap().center();
        cx.simulate_click(copy, Modifiers::default());
        assert_eq!(
            cx.update(|_, cx| cx.read_from_clipboard().unwrap().text())
                .as_deref(),
            Some("    after\n\tnew line")
        );
    }

    /// A file link opens in the Pane's preview (the Panel shows it), at
    /// the link's line; the OS is never asked.
    #[gpui::test]
    fn a_file_link_opens_in_the_preview_at_its_line(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join("ferrite-report.md");
        std::fs::write(&path, "fixture").unwrap();
        let source = format!("[report]({}:12)", path.display());
        let (view, cx) = fixture(cx, &source);
        let target = card(cx, "ferrite-report.md").center();
        cx.simulate_click(target, Modifiers::default());
        assert_eq!(cx.opened_url(), None);
        let document = view
            .read_with(cx, |view, _| view.preview.document())
            .expect("the Markdown document is retained by its Pane");
        assert_eq!(document.path, path);
        assert_eq!(&*document.text().unwrap().source, "fixture");
        assert_eq!(document.line(), Some(12));
        let code = std::env::temp_dir().join("ferrite-reader.rs");
        std::fs::write(&code, "fn ferrite() {}\n").unwrap();
        view.update(cx, |view, cx| {
            view.source = format!("[source]({})", code.display());
            cx.notify();
        });
        cx.run_until_parked();
        let target = card(cx, "ferrite-reader.rs").center();
        cx.simulate_click(target, Modifiers::default());
        let document = view
            .read_with(cx, |view, _| view.preview.document())
            .expect("another file replaces it");
        assert_eq!(document.path, code);
        assert!(!document.is_markdown());
        assert_eq!(document.line(), None);
    }

    /// A binary file opens in the preview too, which says it is no text
    /// and offers the original: the OS is asked only from there.
    #[gpui::test]
    fn a_binary_file_link_opens_a_preview_that_says_so(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join("ferrite-reader.bin");
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
        let source = format!("[binary]({})", path.display());
        let (view, cx) = fixture(cx, &source);
        let target = card(cx, "ferrite-reader.bin").center();

        cx.simulate_click(target, Modifiers::default());

        assert_eq!(cx.opened_url(), None);
        let document = view.read_with(cx, |view, _| view.preview.document().unwrap());
        assert!(matches!(
            document.body,
            crate::preview::Body::Unshown(crate::preview::Unshown::Binary)
        ));
    }

    #[gpui::test]
    fn file_cards_wrap_inline_and_preserve_markdown_and_copying(cx: &mut TestAppContext) {
        let source = "Before [**report**](report.md:12) after.\n\n- Read [notes](notes.txt).\n\n| File | Result |\n| --- | --- |\n| [data](data.csv) | Ready |\n\n[web](https://example.com/report.pdf)";
        let (view, cx) = fixture(cx, source);
        cx.simulate_resize(gpui::size(px(600.), px(400.)));
        let wide = card(cx, "report.md");
        assert!(
            wide.left() > px(20.),
            "card follows the leading prose inline: {wide:?}"
        );
        assert!(
            wide.size.height < px(2. * theme::T_MD),
            "the link sits on one prose line: {wide:?}"
        );
        assert!(card(cx, "notes.txt").top() > wide.bottom());
        assert!(card(cx, "data.csv").top() > card(cx, "notes.txt").bottom());
        cx.update(|_, cx| {
            let state = super::testing::view("file-link-fixture", cx).unwrap();
            state.update(cx, |state, cx| state.select_all(cx));
            let selected = state.read(cx).selected_text();
            assert!(selected.contains("Before report after."), "{selected}");
            assert!(selected.contains("notes") && selected.contains("data"));
        });
        // Narrower than `Before ` and the card.
        cx.simulate_resize(gpui::size(px(110.), px(500.)));
        let narrow = card(cx, "report.md");
        assert!(
            narrow.top() > wide.top(),
            "card wraps as a unit: {narrow:?}"
        );
        assert!(
            narrow.right() <= px(110.),
            "card fits narrow pane: {narrow:?}"
        );
        // Appending source updates the same native parser/entity.
        let original = cx.update(|_, cx| super::testing::first_entity("file-link-fixture", cx));
        view.update(cx, |view, cx| {
            view.source.push_str(" More text.");
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| super::testing::first_entity("file-link-fixture", cx)),
            original
        );
    }

    /// A paragraph holding a chip is laid out in the prose's own style, not
    /// the root's: one line box, grown to the chip's line (`file_chip_line`)
    /// as the prototype's is, and the text before the chip as wide as the
    /// recorded style shapes it.
    #[gpui::test]
    fn a_paragraph_with_a_file_chip_keeps_the_prose_line(cx: &mut TestAppContext) {
        let (view, cx) = fixture(cx, "Before [report](report.md) after.");
        view.update(cx, |view, cx| {
            view.line_height = Some(theme::LH_TX);
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(400.), px(200.)));
        cx.run_until_parked();
        let paragraph = cx.update(|_, cx| testing::bounds("file-link-fixture", 0, cx).unwrap());
        // On the test window's whole pixels.
        assert_eq!(
            paragraph.size.height,
            px(theme::file_chip_line(theme::T_MD).round())
        );
        let chip = card(cx, "report.md");
        let before = cx.update(|window, cx| {
            testing::caret("file-link-fixture", 0, 1, "Before ", 7, window, cx).unwrap()
        });
        assert!(
            (chip.left() - (before.x - px(0.5))).abs() < px(0.5),
            "the chip follows text shaped at the prose size: {chip:?} vs {before:?}"
        );
    }

    /// A file link is measured in the face and size it is drawn in (the
    /// prose's, at medium weight), so a name that fits `INLINE_FILE_MAX_W`
    /// is drawn whole: `transcript.rs:405` at the app's width is never
    /// ellipsized.
    #[gpui::test]
    fn a_file_chip_that_fits_is_drawn_whole(cx: &mut TestAppContext) {
        let (_, cx) = fixture(cx, "Built in [transcript.rs](transcript.rs:405), then.");
        cx.simulate_resize(gpui::size(px(720.), px(200.)));
        cx.run_until_parked();
        let chip = card(cx, "transcript.rs");
        let want = cx.update(|window, _| {
            crate::link_chip::Chip {
                icon: ferrite_ui::icons::FILE,
                ink: theme::TEXT,
                name: "transcript.rs",
                location: ":405",
            }
            .width(px(theme::T_MD), window)
        });
        assert!(want < px(theme::INLINE_FILE_MAX_W), "{want:?}");
        assert_eq!(chip.size.width, want, "the chip is its measured width");
    }

    /// The test platform's text system with the code face half again as
    /// wide as the prose's, as Geist Mono is wider than the UI face, and
    /// the UI face's `1` half as wide as its other digits without `tnum`, and
    /// its strong weight a tenth wider than its body's. `AV` is shaped half a
    /// character wider than an `A` and a `V`, as kerning may leave a pair. A
    /// letter's raster is as wide as its advance, and a space has none. It
    /// keeps every text it is asked to shape.
    #[derive(Default)]
    pub(crate) struct WideCode {
        shaped: std::sync::Mutex<Vec<String>>,
    }

    impl WideCode {
        const CODE: gpui::FontId = gpui::FontId(2);
        const TABULAR: gpui::FontId = gpui::FontId(3);
        const STRONG: gpui::FontId = gpui::FontId(4);
        const SPACE: gpui::GlyphId = gpui::GlyphId(0);

        fn scale(font_id: gpui::FontId) -> f32 {
            match font_id {
                Self::CODE => 1.5,
                Self::STRONG => 1.1,
                _ => 1.,
            }
        }

        fn char_scale(font_id: gpui::FontId, ch: char) -> f32 {
            let narrow = ch == '1' && font_id != Self::CODE && font_id != Self::TABULAR;
            if narrow { 0.5 } else { Self::scale(font_id) }
        }
    }

    impl gpui::PlatformTextSystem for WideCode {
        fn add_fonts(&self, _: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui::Result<()> {
            Ok(())
        }
        fn all_font_names(&self) -> Vec<String> {
            Vec::new()
        }
        fn font_id(&self, font: &gpui::Font) -> gpui::Result<gpui::FontId> {
            Ok(if font.family.as_ref() == theme::FONT_CODE {
                Self::CODE
            } else if font.features.tag_value_list().contains(&("tnum".into(), 1)) {
                Self::TABULAR
            } else if font.weight >= theme::W_STRONG {
                Self::STRONG
            } else {
                gpui::FontId(1)
            })
        }
        fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
            gpui::NoopTextSystem.font_metrics(font_id)
        }
        fn typographic_bounds(
            &self,
            font_id: gpui::FontId,
            glyph: gpui::GlyphId,
        ) -> gpui::Result<gpui::Bounds<f32>> {
            gpui::NoopTextSystem.typographic_bounds(font_id, glyph)
        }
        fn advance(
            &self,
            font_id: gpui::FontId,
            glyph: gpui::GlyphId,
        ) -> gpui::Result<gpui::Size<f32>> {
            let advance = gpui::NoopTextSystem.advance(font_id, glyph)?;
            Ok(gpui::size(advance.width * Self::scale(font_id), 0.))
        }
        fn glyph_for_char(&self, font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
            gpui::NoopTextSystem.glyph_for_char(font_id, ch)
        }
        fn glyph_raster_bounds(
            &self,
            params: &gpui::RenderGlyphParams,
        ) -> gpui::Result<gpui::Bounds<gpui::DevicePixels>> {
            if params.glyph_id == Self::SPACE {
                return Ok(Default::default());
            }
            let em = f32::from(params.font_size) * params.scale_factor;
            let side = |length: f32| gpui::DevicePixels(length.round() as i32);
            Ok(gpui::Bounds::new(
                gpui::point(side(0.), side(-em * 0.5)),
                gpui::size(side(em * 0.6 * Self::scale(params.font_id)), side(em * 0.5)),
            ))
        }
        fn rasterize_glyph(
            &self,
            params: &gpui::RenderGlyphParams,
            bounds: gpui::Bounds<gpui::DevicePixels>,
        ) -> gpui::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
            gpui::NoopTextSystem.rasterize_glyph(params, bounds)
        }
        fn layout_line(
            &self,
            text: &str,
            font_size: gpui::Pixels,
            runs: &[gpui::FontRun],
        ) -> gpui::LineLayout {
            self.shaped.lock().unwrap().push(text.into());
            let mut layout = gpui::NoopTextSystem.layout_line(text, font_size, &[]);
            let em = font_size * 0.6;
            let mut x = px(0.);
            let mut start = 0;
            let mut prev = None;
            layout.runs = runs
                .iter()
                .map(|run| {
                    let glyphs = text[start..start + run.len]
                        .char_indices()
                        .map(|(ix, ch)| {
                            if prev.replace(ch) == Some('A') && ch == 'V' {
                                x += em * 0.5;
                            }
                            let glyph = gpui::ShapedGlyph {
                                id: if ch == ' ' {
                                    Self::SPACE
                                } else {
                                    gpui::GlyphId(ch.len_utf16() as u32)
                                },
                                position: gpui::point(x, px(0.)),
                                index: start + ix,
                                is_emoji: false,
                            };
                            x += em * Self::char_scale(run.font_id, ch);
                            glyph
                        })
                        .collect();
                    start += run.len;
                    gpui::ShapedRun {
                        font_id: run.font_id,
                        glyphs,
                    }
                })
                .collect();
            layout.width = x;
            layout
        }
        fn recommended_rendering_mode(
            &self,
            font_id: gpui::FontId,
            font_size: gpui::Pixels,
        ) -> gpui::TextRenderingMode {
            gpui::NoopTextSystem.recommended_rendering_mode(font_id, font_size)
        }
    }

    /// A line of inline code chips and a file chip wraps at what it draws:
    /// the code is measured in its mono face, so the chip after it never
    /// runs past the view's edge. The test
    /// platform shapes every face alike, so `WideCode` widens the code face.
    #[test]
    fn code_before_a_file_chip_wraps_inside_the_column() {
        let source = "Changed `apple` to `banana` and `cherry` so it now reads `banana 1` in [f01.txt](f01.txt) and I started one background subagent to count the `.txt` files.";
        let mut cx = gpui::HeadlessAppContext::new(std::sync::Arc::new(WideCode::default()));
        cx.update(|cx| {
            crate::pane::init_components(cx);
            ferrite_ui::register_fonts(cx);
        });
        let selector = Box::leak(
            format!("file-attachment-{}", std::env::temp_dir().join("f01.txt").display())
                .into_boxed_str(),
        );
        for width in (240..=560).step_by(4) {
            let width = px(width as f32);
            let window = cx
                .open_window(gpui::size(width, px(400.)), |window, cx| {
                    let preview = crate::preview::Preview::new(cx);
                    let view = cx.new(|_| LinkFixture {
                        cache: TextCache::default(),
                        source: source.into(),
                        cwd: std::env::temp_dir(),
                        preview,
                        font_size: theme::T_MD,
                        line_height: None,
                    });
                    cx.new(|cx| gpui::component::Root::new(view, window, cx).bordered(false))
                })
                .unwrap();
            cx.run_until_parked();
            let chip = cx
                .update_window(window.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                    window.debug_bounds(selector)
                })
                .unwrap()
                .expect("the file chip");
            assert!(
                chip.right() <= width,
                "the chip ends inside the view at {width:?}: {chip:?}"
            );
        }
    }

    /// One paragraph in a column, in a window with room past the column's
    /// edge, every word of it marked: each mark is painted where its word is.
    struct MarkedColumn {
        cache: TextCache,
        source: SharedString,
        preview: crate::preview::Preview,
        width: gpui::Pixels,
    }

    impl gpui::Render for MarkedColumn {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            self.cache
                .file_context(Some(&std::env::temp_dir()), &self.preview);
            let words = |text: &str| {
                text.split_whitespace()
                    .map(|word| {
                        let start = word.as_ptr() as usize - text.as_ptr() as usize;
                        start..start + word.len()
                    })
                    .collect()
            };
            gpui::div().size_full().child(
                gpui::div()
                    .ml(px(100.))
                    .w(self.width)
                    .text_size(px(theme::T_MD))
                    .child(
                        Markdown::new("marked-column", self.source.clone(), self.cache.clone())
                            .pretty()
                            .find(Some(gpui::base::text::TextFind {
                                needle: "every word".into(),
                                case_sensitive: true,
                                found: Some(std::rc::Rc::new(words)),
                                active: None,
                                wash: gpui::red(),
                                active_wash: gpui::red(),
                                active_ink: gpui::red(),
                                radius: px(0.),
                                overhang: px(0.),
                                report: Default::default(),
                            })),
                    ),
            )
        }
    }

    /// Every word, code chip and file chip of a wrapped answer is drawn
    /// inside its column and clear of every other, whatever the width it
    /// wrapped at.
    #[test]
    fn a_line_of_chips_is_drawn_inside_its_column() {
        let mut cx = gpui::HeadlessAppContext::new(std::sync::Arc::new(WideCode::default()));
        cx.update(|cx| {
            crate::pane::init_components(cx);
            ferrite_ui::register_fonts(cx);
        });
        let mut out = Vec::new();
        for source in [
            "The change in [crates/ui/src/stamp.rs:191](crates/ui/src/stamp.rs:191) keeps `reconcile` from rebuilding the window; so `rendered_window` in [crates/core/src/activity.rs](crates/core/src/activity.rs) hands `Vec<Block>` over once; and `sync_members` reads [crates/core/src/rendered/window.rs:253](crates/core/src/rendered/window.rs:253) only when the row moved while `notes/plan.md` and `TranscriptBody::blocks` stay as they were; `reconcile` is not to be run on it or on any of its own.",
            "Run `cargo nextest run -p pane` and `cargo check --workspace` before [plan.md](plan.md), then `git push origin HEAD` once more.",
            "The **first place the two widths disagree** is **strong prose** beside [plan.md](plan.md), **which is set in a wider face than the body** it stands in.",
            "A line with [a site](https://example.com/a) and [plan.md](plan.md) on it, then [another site](https://example.com/b), is shaped as [one piece](https://example.com/c).",
            "Beside [plan.md](plan.md) the SAVED and PAVED rows of an AVID reader are each a little wider drawn than their letters add up to, so LAVA, JAVA and GUAVA do not fit where a sum says they do.",
        ] {
            let mut view = None;
            let window = cx
                .open_window(gpui::size(px(900.), px(900.)), |_, cx| {
                    let preview = crate::preview::Preview::new(cx);
                    let column = cx.new(|_| MarkedColumn {
                        cache: TextCache::default(),
                        source: source.into(),
                        preview,
                        width: px(0.),
                    });
                    view = Some(column.clone());
                    column
                })
                .unwrap();
            let view = view.unwrap();
            for quarter in (4 * 200..=4 * 640).step_by(9) {
                let width = px(quarter as f32 / 4.);
                cx.update(|cx| {
                    view.update(cx, |view, cx| {
                        view.width = width;
                        cx.notify();
                    })
                });
                cx.run_until_parked();
                let marks = cx
                    .update_window(window.into(), |_, window, cx| {
                        let _ = window.draw(cx);
                        let scale = window.scale_factor();
                        window
                            .painted_quads()
                            .iter()
                            .filter(|quad| quad.background == gpui::red().into())
                            .map(|quad| quad.bounds.map(|at| at.0 / scale))
                            .collect::<Vec<_>>()
                    })
                    .unwrap();
                assert!(marks.len() >= source.split_whitespace().count() / 2, "the words are marked");
                // A quad's edges lie on whole device pixels.
                let slack = 0.5;
                for (ix, mark) in marks.iter().enumerate() {
                    let (left, right) = (mark.left() - 100., mark.right() - 100.);
                    if left < -slack || right > f32::from(width) + slack {
                        out.push(format!("{source:.20} at {width:?}: drawn {left}..{right}"));
                    }
                    for other in &marks[..ix] {
                        let both = mark.intersect(other);
                        if both.size.width > slack && both.size.height > slack {
                            out.push(format!("{source:.20} at {width:?}: two marks at {both:?}"));
                        }
                    }
                }
            }
        }
        assert!(out.is_empty(), "{} widths:\n{}", out.len(), out.join("\n"));
    }

    /// `source` in a column of each of `widths`, and what is painted there:
    /// the boxes behind its chips and its letters with their ink, the
    /// column's left edge at 0.
    fn painted_chips(
        source: &str,
        widths: impl IntoIterator<Item = f32>,
        mut check: impl FnMut(f32, &[gpui::Bounds<f32>], &[(gpui::Bounds<f32>, gpui::Hsla)]),
    ) {
        let mut cx = gpui::HeadlessAppContext::new(std::sync::Arc::new(WideCode::default()));
        cx.update(|cx| {
            crate::pane::init_components(cx);
            ferrite_ui::register_fonts(cx);
        });
        let mut view = None;
        let window = cx
            .open_window(gpui::size(px(900.), px(900.)), |_, cx| {
                let preview = crate::preview::Preview::new(cx);
                let column = cx.new(|_| MarkedColumn {
                    cache: TextCache::default(),
                    source: source.to_owned().into(),
                    preview,
                    width: px(0.),
                });
                view = Some(column.clone());
                column
            })
            .unwrap();
        let view = view.unwrap();
        for width in widths {
            cx.update(|cx| {
                view.update(cx, |view, cx| {
                    view.width = px(width);
                    cx.notify();
                })
            });
            cx.run_until_parked();
            let (boxes, letters) = cx
                .update_window(window.into(), |_, window, cx| {
                    let _ = window.draw(cx);
                    let scale = window.scale_factor();
                    let in_column = |bounds: gpui::Bounds<gpui::ScaledPixels>| {
                        let mut bounds = bounds.map(|at| at.0 / scale);
                        bounds.origin.x -= 100.;
                        bounds
                    };
                    let boxes = window
                        .painted_quads()
                        .iter()
                        .filter(|quad| quad.background == theme::GLASS.hsla().into())
                        .map(|quad| in_column(quad.bounds))
                        .collect::<Vec<_>>();
                    let letters = window
                        .painted_glyphs()
                        .into_iter()
                        .map(|(bounds, ink)| (in_column(bounds), ink))
                        .collect::<Vec<_>>();
                    (boxes, letters)
                })
                .unwrap();
            check(width, &boxes, &letters);
        }
    }

    /// Two edges painted a device pixel apart or less are one.
    fn meet(one: f32, other: f32) -> bool {
        (one - other).abs() <= 1.
    }

    /// A file chip's `:line` follows its name with no gap, wherever the name
    /// is cut, and the chip ends its room past the last letter.
    #[test]
    fn a_line_number_follows_a_cut_name() {
        let mut out = Vec::new();
        for name in [
            "a.rs",
            "crates/a.rs",
            "crates/core/src/ab.rs",
            "crates/core/src/abc.rs",
            "crates/core/src/abcd.rs",
            "crates/core/src/abcdefghijk.rs",
            "crates/core/src/ab/cd/ef/gh.rs",
        ] {
            let source = format!("[{name}:253]({name}:253)");
            let mut drawn = false;
            painted_chips(&source, [600., 230., 225., 220., 215.], |width, boxes, letters| {
                let [chip] = boxes else { panic!("one chip: {boxes:?}") };
                let number: gpui::Hsla = rgb(theme::TEXT_2).into();
                let (number, name): (Vec<_>, Vec<_>) =
                    letters.iter().partition(|(_, ink)| *ink == number);
                assert_eq!(number.len(), 4, "`:253` is whole");
                let left = number.iter().map(|(at, _)| at.left()).fold(f32::MAX, f32::min);
                let right = number.iter().map(|(at, _)| at.right()).fold(0., f32::max);
                let name = name.iter().map(|(at, _)| at.right()).fold(0., f32::max);
                if !meet(name, left) {
                    out.push(format!("{source} at {width}: {} between", left - name));
                }
                let room = chip.right() - right;
                // The chip's width is rounded up to whole pixels.
                if width == 600. && !(theme::S3 - 1. ..=theme::S3 + 4.).contains(&room) {
                    out.push(format!("{source} at {width}: {room} after"));
                }
                drawn = true;
            });
            assert!(drawn);
        }
        assert!(out.is_empty(), "{}:\n{}", out.len(), out.join("\n"));
    }

    /// A code chip has its room either side of its letters on every line it
    /// is on, whatever the width its paragraph wrapped at. A space the code
    /// broke at is on the chip too.
    #[test]
    fn a_code_chip_has_its_room_on_every_line() {
        let code = 0.6 * 1.5 * theme::T_MD;
        let mut out = Vec::new();
        for source in [
            "Run `cargo nextest run -p pane` and then `cargo check --workspace --all-targets` once; so `rendered_window` hands `Vec<Block>` over once and `sync_members` reads only what moved.",
            "`git push --force-with-lease origin HEAD` starts it, then `crates/pane/src/a_name_with_no_place_to_break_in_it/file` ends it",
        ] {
            painted_chips(source, (200..640).step_by(7).map(|width| width as f32), |width, boxes, letters| {
                let mut fail = |what: String| out.push(format!("{source:.12} at {width}: {what}"));
                let mut held = 0;
                for chip in boxes {
                    let inside = letters
                        .iter()
                        .map(|(at, _)| at)
                        .filter(|at| chip.contains(&at.center()))
                        .collect::<Vec<_>>();
                    held += inside.len();
                    if inside.iter().any(|at| !meet(at.size.width, code)) {
                        fail(format!("prose on {chip:?}"));
                    }
                    let left = inside.iter().map(|at| at.left()).fold(f32::MAX, f32::min);
                    let right = inside.iter().map(|at| at.right()).fold(0., f32::max);
                    for (side, room) in [("before", left - chip.left()), ("after", chip.right() - right)] {
                        if !meet(room, theme::S3) && !meet(room, theme::S3 + code) {
                            fail(format!("{room} {side} the letters"));
                        }
                    }
                    if chip.left() < -1. || chip.right() > width + 1. {
                        fail(format!("{}..{} drawn", chip.left(), chip.right()));
                    }
                }
                let all = letters.iter().filter(|(at, _)| meet(at.size.width, code)).count();
                if held != all {
                    fail(format!("{held} of {all} code letters on a chip"));
                }
            });
        }
        assert!(out.is_empty(), "{}:\n{}", out.len(), out.join("\n"));
    }

    /// A word streamed into a paragraph with a file chip shapes the line it
    /// lands on, once, however long the paragraph is.
    #[test]
    fn a_streamed_word_shapes_its_own_line() {
        const WORDS: usize = 40;
        let shaped_per_word = |held: usize| {
            let font = std::sync::Arc::new(WideCode::default());
            let mut cx = gpui::HeadlessAppContext::new(font.clone());
            cx.update(|cx| {
                crate::pane::init_components(cx);
                ferrite_ui::register_fonts(cx);
            });
            let mut source = String::from("The change in [plan.md](plan.md) moves one row.");
            while source.len() < held {
                source.push_str(" Then `reconcile` hands `Vec<Block>` over once, and **only then** reads it.");
            }
            let mut view = None;
            cx.open_window(gpui::size(px(900.), px(900.)), |_, cx| {
                let preview = crate::preview::Preview::new(cx);
                let column = cx.new(|_| MarkedColumn {
                    cache: TextCache::default(),
                    source: source.clone().into(),
                    preview,
                    width: px(600.),
                });
                view = Some(column.clone());
                column
            })
            .unwrap();
            let view = view.unwrap();
            cx.run_until_parked();
            let mut bytes = 0;
            for word in 0..WORDS {
                source.push_str(&match word % 4 {
                    0 => format!(" `code{word}`"),
                    1 => format!(" [site{word}](https://example.com/{word})"),
                    _ => format!(" word{word}"),
                });
                font.shaped.lock().unwrap().clear();
                cx.update(|cx| {
                    view.update(cx, |view, cx| {
                        view.source = source.clone().into();
                        cx.notify();
                    })
                });
                cx.run_until_parked();
                let mut shaped = font.shaped.lock().unwrap().clone();
                assert!(!shaped.is_empty(), "the word was drawn");
                bytes += shaped.iter().map(String::len).sum::<usize>();
                shaped.sort();
                for pair in shaped.windows(2) {
                    assert_ne!(pair[0], pair[1], "shaped twice for one word");
                }
            }
            bytes / WORDS
        };
        let (short, long) = (shaped_per_word(1_000), shaped_per_word(8_000));
        assert!(
            long < 2 * short,
            "a word shapes {short} bytes in 1 KB and {long} bytes in 8 KB"
        );
    }

    /// `[title](ferrite-thread:12)` draws as a chip standing on its line,
    /// and a path link's chip leads with its icon (wider than the name).
    #[gpui::test]
    fn a_thread_link_is_a_chip_on_the_line(cx: &mut TestAppContext) {
        let (_, cx) = fixture(cx, "See [Fix the build](ferrite-thread:12) for that.");
        cx.simulate_resize(gpui::size(px(720.), px(200.)));
        cx.run_until_parked();
        let chip = cx
            .debug_bounds("thread-link-12")
            .expect("the thread link is a chip");
        let want = cx.update(|window, _| {
            crate::link_chip::Chip {
                icon: ferrite_ui::icons::MESSAGES_SQUARE,
                ink: theme::TEXT,
                name: "Fix the build",
                location: "",
            }
            .width(px(theme::T_MD), window)
        });
        assert_eq!(chip.size.width, want);
    }

    /// A file link to an image opens it in the Pane's lightbox, as every
    /// image does (`Preview::open`), the viewer holding the keyboard;
    /// the OS is never asked.
    #[gpui::test]
    fn an_image_link_opens_in_the_panes_lightbox(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join("ferrite-link-image.svg");
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"/>"#,
        )
        .unwrap();
        let (view, cx) = fixture(cx, "[image](ferrite-link-image.svg)");
        let target = card(cx, "ferrite-link-image.svg").center();
        cx.simulate_click(target, Modifiers::default());
        let lightbox = view
            .read_with(cx, |view, _| view.preview.lightbox())
            .expect("the image opened");
        assert_eq!(lightbox.path(), path);
        assert!(view.read_with(cx, |view, _| view.preview.document().is_none()));
        assert!(cx.update(|window, cx| view.read(cx).preview.held_focus(window, cx).is_some()));
        assert_eq!(cx.opened_url(), None);
    }

    #[gpui::test]
    fn missing_file_does_not_reach_the_os(cx: &mut TestAppContext) {
        let (_, cx) = fixture(cx, "[missing](ferrite-no-such-file-67a12.pdf)");
        let target = card(cx, "ferrite-no-such-file-67a12.pdf").center();
        cx.simulate_click(target, Modifiers::default());
        assert_eq!(cx.opened_url(), None);
        cx.update(|window, cx| {
            use gpui::component::WindowExt;
            assert_eq!(
                window.notifications(cx).len(),
                1,
                "missing file has actionable feedback"
            );
        });
    }
    #[gpui::test]
    fn drag_selection_across_file_card_copies_the_original_sentence(cx: &mut TestAppContext) {
        let (_, cx) = fixture(cx, "Before [report](report.md) after.");
        cx.simulate_resize(gpui::size(px(400.), px(200.)));
        let bounds = card(cx, "report.md");
        let start = gpui::point(px(1.), bounds.center().y);
        let end = gpui::point(px(390.), bounds.center().y);
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(gpui::MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, gpui::MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let state = super::testing::view("file-link-fixture", cx).unwrap();
            assert_eq!(
                state.read(cx).selected_text().trim_end(),
                "Before report after."
            );
        });
    }

    #[gpui::test]
    fn keyboard_can_open_a_file_card(cx: &mut TestAppContext) {
        let path = std::env::temp_dir().join("ferrite-keyboard.txt");
        std::fs::write(&path, "fixture").unwrap();
        let second = std::env::temp_dir().join("ferrite-keyboard-second.txt");
        std::fs::write(&second, "second").unwrap();
        let (view, cx) = fixture(
            cx,
            "[the **report** file](ferrite-keyboard.txt) and [second](ferrite-keyboard-second.txt)",
        );
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert_eq!(cx.opened_url(), None);
        assert_eq!(
            view.read_with(cx, |view, _| view.preview.document().map(|file| file.path)),
            Some(path)
        );
        view.read_with(cx, |view, _| view.preview.close());
        // Closing the preview leaves the keyboard on the card that opened
        // it, so the next Tab stop is the second card.
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert_eq!(cx.opened_url(), None);
        assert_eq!(
            view.read_with(cx, |view, _| view.preview.document().map(|file| file.path)),
            Some(second)
        );
    }
    #[gpui::test]
    fn custom_inline_link_preserves_source_selection(cx: &mut TestAppContext) {
        struct CustomLinkRoot {
            state: Entity<TextViewState>,
        }
        impl Render for CustomLinkRoot {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .w(px(300.))
                    .child(gpui::base::TextSelectionLayer)
                    .child(
                        TextView::new(&self.state)
                            .selection_format(gpui::base::text::SelectionFormat::Source)
                            .link_renderer(|_, label, _, _| {
                                Some((
                                    gpui::size(px(80.), px(24.)),
                                    div().size_full().child(label.clone()).into_any_element(),
                                ))
                            }),
                    )
            }
        }
        cx.update(crate::pane::init_components);
        let (view, cx) = cx.add_window_view(|_, cx| CustomLinkRoot {
            state: cx.new(|cx| TextViewState::markdown("Before [report](report.md) after.", cx)),
        });
        let cx: &mut VisualTestContext = cx;
        cx.simulate_mouse_down(
            gpui::point(px(1.), px(10.)),
            gpui::MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(
            gpui::point(px(299.), px(10.)),
            Some(gpui::MouseButton::Left),
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            gpui::point(px(299.), px(10.)),
            gpui::MouseButton::Left,
            Modifiers::default(),
        );
        assert_eq!(
            view.read_with(cx, |view, cx| view.state.read(cx).selected_text())
                .trim_end(),
            "Before [report](report.md) after."
        );
    }
}

#[cfg(test)]
mod spacing_tests {
    use super::*;
    use gpui::{div, Context, Render, TestAppContext};
    const SELECTORS: [&str; 9] = [
        "spacing-0",
        "spacing-1",
        "spacing-2",
        "spacing-3",
        "spacing-4",
        "spacing-5",
        "spacing-6",
        "spacing-7",
        "spacing-8",
    ];

    struct SpacingRoot {
        samples: Vec<String>,
        gapped: bool,
    }

    impl Render for SpacingRoot {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            window.set_rem_size(px(theme::T_MD));
            // The prose's own size and line, as every host sets them: the
            // window's default line (1.618em) is fractional at 14px.
            div()
                .w(px(360.))
                .text_size(px(theme::T_MD))
                .line_height(px(theme::LH_TX))
                .children(self.samples.iter().enumerate().map(|(ix, source)| {
                    div()
                        .debug_selector(move || format!("spacing-{ix}"))
                        .w_full()
                        .child(
                            TextView::markdown(format!("spacing-{ix}"), source.clone())
                                .max_lines(usize::MAX)
                                .style(if self.gapped {
                                    style(window.rem_size())
                                } else {
                                    style(window.rem_size()).with_paragraph_gap(rems(0.))
                                }),
                        )
                }))
        }
    }

    // Measure the real renderer, including nested blocks. Each pair must add
    // exactly one boundary gap, which depends only on whether a heading is
    // involved, never on nesting.
    #[gpui::test]
    fn markdown_spacing_between_all_block_kinds(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        let blocks = [
            "Paragraph with **bold** and `code`.",
            "## Heading",
            "- First item",
            "1. First item",
            "- [ ] Task",
            "> Quoted paragraph",
            "```text\ncode\n```",
            "| Head |\n| --- |\n| Cell |",
            "---",
        ];
        let (root, cx) = cx.add_window_view(|_, _| SpacingRoot {
            samples: vec![],
            gapped: true,
        });
        for first in blocks {
            for second in blocks {
                // Adjacent list/quote blocks merge in Markdown. Their internal
                // sibling spacing must still be exactly one gap.
                let combined = format!("{first}\n\n{second}");
                root.update(cx, |root, cx| {
                    root.samples = vec![first.into(), second.into(), combined.clone()];
                    cx.notify();
                });
                cx.run_until_parked();
                cx.update(|window, cx| {
                    let _ = window.draw(cx);
                });
                let mut height = |ix| cx.debug_bounds(SELECTORS[ix]).unwrap().size.height;
                let gap = height(2) - height(0) - height(1);
                // Every boundary, a heading's included, is the one
                // paragraph gap.
                let want = theme::S5;
                assert!(
                    (gap - px(want)).abs() < px(0.5),
                    "{combined:?}: gap {gap:?}, want {want}"
                );
            }
        }
    }

    #[gpui::test]
    fn narrow_table_uses_the_native_overflow_track(cx: &mut TestAppContext) {
        struct TableRoot;
        impl Render for TableRoot {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(220.)).debug_selector(|| "table-frame".into()).child(
                    TextView::markdown("overflow-table", "| One | Two | Three | Four | Five | Six |\n| --- | --- | --- | --- | --- | --- |\n| aaaaaaaaaaaaaaaaaaaa | bbbbbbbbbbbbbbbbbbbb | cccccccccccccccccccc | dddddddddddddddddddd | eeeeeeeeeeeeeeeeeeee | ffffffffffffffffffff |")
                    .max_lines(usize::MAX).style(style(window.rem_size())))
            }
        }
        cx.update(gpui::component::init);
        let (_, cx) = cx.add_window_view(|_, _| TableRoot);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let frame = cx.debug_bounds("table-frame").unwrap();
        let track = cx
            .debug_bounds("markdown-table-track")
            .expect("wide table must provide a scrollable track");
        assert!(track.size.width > frame.size.width);
        // Wheel routing belongs to the toolkit's horizontal_scroll_area;
        // its own tests exercise ScrollHandle offsets. Debug bounds are
        // layout coordinates and do not report that paint translation.
    }

    /// An image on its own line under a caption gets the answer's image
    /// frame; one with text beside it (a badge) stays text-sized in the line.
    #[gpui::test]
    fn an_image_on_its_own_line_is_framed_and_a_badge_stays_inline(cx: &mut TestAppContext) {
        struct ImageRoot(&'static str);
        impl Render for ImageRoot {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(800.)).child(
                    TextView::markdown("image-lines", self.0)
                        .max_lines(usize::MAX)
                        .style(style(window.rem_size())),
                )
            }
        }
        let frame_w = px(theme::IMAGE_CELLS * theme::tx_cell(theme::T_MD));
        cx.update(gpui::component::init);
        for (source, framed) in [
            ("**Caption**\n![a](https://example.invalid/a.png)", true),
            ("![a](https://example.invalid/a.png)\nCaption under", true),
            ("Above\n![a](https://example.invalid/a.png)\nBelow", true),
            (
                "A badge ![b](https://example.invalid/b.png) in a line.",
                false,
            ),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| ImageRoot(source));
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            let frame = cx.debug_bounds("markdown-image-frame");
            assert_eq!(frame.is_some(), framed, "{source:?}");
            if let Some(frame) = frame {
                assert!((frame.size.width - frame_w).abs() < px(1.), "{source:?}");
            }
        }
    }

    #[gpui::test]
    fn native_markdown_preserves_literal_bytes_and_link_destinations(cx: &mut TestAppContext) {
        use gpui::base::text::SelectionFormat;
        use std::sync::{Arc, Mutex};
        struct TextRoot {
            state: Entity<TextViewState>,
            clicked: Arc<Mutex<Vec<String>>>,
            format: SelectionFormat,
        }
        impl Render for TextRoot {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicked = self.clicked.clone();
                div().w(px(220.)).child(
                    TextView::new(&self.state)
                        .selection_format(self.format)
                        .max_lines(usize::MAX)
                        .style(style(window.rem_size()))
                        .on_link_click(move |url, _, _, _| {
                            clicked.lock().unwrap().push(url.to_string())
                        }),
                )
            }
        }
        cx.update(gpui::component::init);
        let clicked = Arc::new(Mutex::new(Vec::new()));
        let (root, cx) = cx.add_window_view(|_, cx| TextRoot {
            state: cx.new(|cx| {
                TextViewState::markdown("[label](https://example.com/path?q=a%20b#part)", cx)
                    .selectable(true)
            }),
            clicked: clicked.clone(),
            format: SelectionFormat::Plain,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.simulate_click(gpui::point(px(10.), px(10.)), gpui::Modifiers::none());
        assert_eq!(
            *clicked.lock().unwrap(),
            vec!["https://example.com/path?q=a%20b#part"]
        );
        let state = root.read_with(cx, |root, _| root.state.clone());
        for (source, plain) in [
            (
                "**bold**, *italic*; `one  two` [link](https://example.com).".to_string(),
                "bold, italic; one  two link.\n".to_string(),
            ),
            (
                "```text\n    one  two\n\n\tCJK 漢字 é   \n```".to_string(),
                "    one  two\n\n\tCJK 漢字 é   \n".to_string(),
            ),
            ("W".repeat(124), format!("{}\n", "W".repeat(124))),
        ] {
            root.update(cx, |root, cx| {
                root.format = SelectionFormat::Plain;
                cx.notify();
            });
            state.update(cx, |state, cx| {
                state.set_text(&source, cx);
                state.set_selection_format(SelectionFormat::Plain, cx);
                state.select_all(cx);
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            state.read_with(cx, |state, _| assert_eq!(state.selected_text(), plain));
            if source.len() == 124 {
                state.read_with(cx, |state, _| {
                    assert!(
                        state.bounds().size.height > px(30.),
                        "long token must wrap into visible lines"
                    )
                });
            }
            root.update(cx, |root, cx| {
                root.format = SelectionFormat::Source;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            state.read_with(cx, |state, _| assert_eq!(state.selected_text(), source));
        }
    }

    #[gpui::test]
    fn markdown_spacing_nested_lists_and_zero_gap(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        let samples = vec![
            "- One\n- Two\n- Three".into(),
            "1. One\n2. Two\n3. Three".into(),
            "- [ ] One\n- [x] Two\n- [ ] Three".into(),
            "- One\n  - Two\n  - Three".into(),
            "- One\n\n  Two\n\n  Three".into(),
            "> One\n>\n> Two\n>\n> Three".into(),
            "- One\n\n  ```text\n  Two\n  ```\n\n  Three".into(),
            "- One\n\n- Two\n\n- Three".into(),
            "- One\n\n  - Two\n  - Three".into(),
        ];
        let (root, cx) = cx.add_window_view(|_, _| SpacingRoot {
            samples,
            gapped: false,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let compact: Vec<_> = (0..9)
            .map(|ix| cx.debug_bounds(SELECTORS[ix]).unwrap().size.height)
            .collect();
        root.update(cx, |root, cx| {
            root.gapped = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        // Tight unordered, ordered, task and nested lists keep their item
        // gap either way. Actual paragraphs and loose lists gain two
        // paragraph gaps.
        let g = theme::S5;
        let extra_space = [0., 0., 0., 0., 2. * g, 2. * g, 2. * g, 2. * g, g];
        for (ix, before) in compact.into_iter().enumerate() {
            let after = cx.debug_bounds(SELECTORS[ix]).unwrap().size.height;
            assert!(
                (after - before - px(extra_space[ix])).abs() < px(0.5),
                "nested sample {ix}: {before:?} -> {after:?}"
            );
        }
    }

    #[gpui::test]
    fn ordered_list_start_controls_the_native_marker_width(cx: &mut TestAppContext) {
        struct OrderedLists {
            width: f32,
        }
        impl Render for OrderedLists {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(self.width)).children([
                    div().debug_selector(|| "ordered-nine".into()).child(
                        TextView::markdown("ordered-nine", "9. alpha beta gamma delta")
                            .max_lines(usize::MAX)
                            .style(style(window.rem_size())),
                    ),
                    div().debug_selector(|| "ordered-hundred".into()).child(
                        TextView::markdown("ordered-hundred", "100. alpha beta gamma delta")
                            .max_lines(usize::MAX)
                            .style(style(window.rem_size())),
                    ),
                ])
            }
        }
        cx.update(gpui::component::init);
        let (view, cx) = cx.add_window_view(|_, _| OrderedLists { width: 80. });
        let mut longer_prefix_wraps_earlier = false;
        for width in [60., 70., 80., 90., 100., 110., 120.] {
            view.update(cx, |view, cx| {
                view.width = width;
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
            let nine = cx.debug_bounds("ordered-nine").unwrap().size.height;
            let hundred = cx.debug_bounds("ordered-hundred").unwrap().size.height;
            assert!(
                hundred >= nine,
                "a longer number cannot create more room for item text"
            );
            longer_prefix_wraps_earlier |= hundred > nine;
        }
        assert!(
            longer_prefix_wraps_earlier,
            "native layout must retain source numbering: 100. needs more marker width than 9."
        );
    }

    #[gpui::test]
    fn markdown_spacing_preserves_hard_breaks_and_ignores_definitions(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        let samples = vec![
            "Before  \n**After**".into(),
            "Before\\\n**After**".into(),
            "Before\n\n**After**".into(),
            "Before".into(),
            "Before\n\n[unused]: https://example.com".into(),
            "Before\n\n[unused]: https://example.com\n\n**After**".into(),
        ];
        let (_, cx) = cx.add_window_view(|_, _| SpacingRoot {
            samples,
            gapped: true,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        let mut height = |ix| cx.debug_bounds(SELECTORS[ix]).unwrap().size.height;
        // A hard break is a new line; a paragraph pair is the same two
        // lines with the paragraph gap between them.
        let paragraph_pair = height(2);
        let gap = px(theme::S5);
        assert_eq!(
            height(0),
            paragraph_pair - gap,
            "two-space hard break must start a line"
        );
        assert_eq!(
            height(1),
            paragraph_pair - gap,
            "backslash hard break must start a line"
        );
        assert_eq!(
            height(3),
            height(4),
            "a trailing reference definition adds no blank space"
        );
        assert_eq!(
            height(5),
            paragraph_pair,
            "definitions between paragraphs add no extra gap"
        );
    }
}

/// The Ferrite knobs in `vendor/gpui-base/src/text` (see `vendor/README.md`),
/// measured through the real renderer. The vendor crate is not a workspace
/// member, so its own tests do not run here; these pin the behaviour.
#[cfg(test)]
mod vendor_knob_tests {
    use super::*;
    use gpui::{div, Context, Render, TestAppContext};

    type Knobs = fn(TextViewStyle) -> TextViewStyle;

    struct KnobRoot {
        source: String,
        knobs: Knobs,
        width: f32,
    }

    impl Render for KnobRoot {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            window.set_rem_size(px(theme::T_MD));
            div().w(px(self.width)).child(
                div()
                    .debug_selector(|| "knob-sample".into())
                    .w_full()
                    .child(
                        TextView::markdown("knob-sample", self.source.clone())
                            .max_lines(usize::MAX)
                            // Upstream defaults, so each knob is measured alone.
                            .style((self.knobs)(
                                TextViewStyle::default().with_paragraph_gap(rems(0.)),
                            )),
                    ),
            )
        }
    }

    fn height(cx: &mut TestAppContext, source: &str, width: f32, knobs: Knobs) -> gpui::Pixels {
        let (_, cx) = cx.add_window_view(|_, _| KnobRoot {
            source: source.into(),
            knobs,
            width,
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.debug_bounds("knob-sample").unwrap().size.height
    }

    fn plain(style: TextViewStyle) -> TextViewStyle {
        style
    }

    #[gpui::test]
    fn heading_space_rides_above_a_heading_only_after_a_sibling(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        fn spaced(style: TextViewStyle) -> TextViewStyle {
            style.with_heading_spacing(rems(20. / theme::T_MD), None)
        }
        let after = height(cx, "Para\n\n## Heading", 360., spaced)
            - height(cx, "Para\n\n## Heading", 360., plain);
        assert!((after - px(20.)).abs() < px(0.5), "space above: {after:?}");
        let first = height(cx, "## Heading", 360., spaced) - height(cx, "## Heading", 360., plain);
        assert!(
            first.abs() < px(0.5),
            "a first heading takes none: {first:?}"
        );
    }

    /// The test text system gives every family one advance, so the family
    /// itself is checked in the visual-reference captures. Here: the code
    /// knobs render and paint their wash without moving any layout.
    #[gpui::test]
    fn inline_code_knobs_paint_without_moving_layout(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        fn code(style: TextViewStyle) -> TextViewStyle {
            style
                .with_inline_code_font(Some(theme::FONT_CODE.into()))
                .with_inline_code_wash(Some(gpui::base::text::InlineCodeWash {
                    color: theme::CODE_FILL.into(),
                    radius: px(theme::R_CTL),
                    overhang: px(2.),
                    pad: px(0.),
                    inset_y: px(1.),
                    ring: None,
                }))
        }
        for source in [
            "Run `cargo test` now.".to_string(),
            format!("Wrapped `{}` code.", "long ".repeat(30)),
            "A [link](https://example.com) and `code` in a flow.".to_string(),
        ] {
            let before = height(cx, &source, 220., plain);
            let after = height(cx, &source, 220., code);
            assert_eq!(before, after, "{source:?}");
        }
    }

    /// SPEC §5.4: a padded chip lays its room out either side of the code,
    /// so the text after it moves along and wraps sooner — in a plain
    /// paragraph and in one that flows a link's element.
    #[gpui::test]
    fn an_inline_code_chip_takes_its_padding_as_room(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        fn chip(style: TextViewStyle) -> TextViewStyle {
            style
                .with_inline_code_font(Some(theme::FONT_CODE.into()))
                .with_inline_code_wash(Some(inline_code_wash()))
        }
        let chips = "`a` ".repeat(24);
        for source in [
            format!("{chips}end."),
            format!("A [link](https://example.com) then {chips}end."),
        ] {
            let before = height(cx, &source, 220., plain);
            let after = height(cx, &source, 220., chip);
            assert!(after > before, "{source:?}: {before:?} → {after:?}");
        }
    }

    #[gpui::test]
    fn the_rule_takes_its_refinement(cx: &mut TestAppContext) {
        cx.update(gpui::component::init);
        fn hairline(style: TextViewStyle) -> TextViewStyle {
            style.with_rule(gpui::StyleRefinement::default().h(px(1.)))
        }
        let thinner = height(cx, "---", 360., plain) - height(cx, "---", 360., hairline);
        assert!((thinner - px(1.)).abs() < px(0.25), "{thinner:?}");
    }
}

/// The Markdown look as data: the knobs `style()` turns on (the renderer
/// itself is measured by `spacing_tests` and `vendor_knob_tests`).
#[cfg(test)]
mod style_tests {
    use super::*;
    use ferrite_core::transcript::Class;
    use gpui::{FontStyle, Hsla};

    fn solid(value: u32) -> Hsla {
        rgb(value).into()
    }

    /// Prose `TEXT` at 90% (T3's `text-foreground/90`), strong
    /// `W_STRONG` `TEXT`, links and paths `TEXT` underlined under
    /// the pointer, inline code
    /// a `SEL` chip, a fence in the block box.
    #[test]
    fn prose_is_text_with_semibold_strong_and_text_links() {
        let style = style(px(theme::T_MD));
        assert_eq!(style.foreground(), solid(theme::TEXT));
        assert_eq!(style.strong().font_weight, Some(theme::W_STRONG));
        assert_eq!(style.strong().color, Some(solid(theme::TEXT)));
        assert_eq!(style.link(), solid(theme::TEXT));
        // The underline is the link's own ink, painted under the pointer.
        assert_eq!(style.link_underline(), Some(solid(theme::TEXT)));
        assert!(style.link_underline_on_hover());
        assert_eq!(style.inline_code_font().as_deref(), Some(theme::FONT_CODE));
        assert_eq!(style.inline_code_wash(), Some(inline_code_wash()));
        assert_eq!(
            style.inline_code().color,
            Some(solid(theme::TEXT))
        );
        assert!(
            style.code_background().is_transparent(),
            "a fence's ground is its box's, not its runs'"
        );
        assert_eq!(
            style.code_block().border_color,
            Some(theme::LINE.into()),
            "a fence's box has its ring"
        );
    }

    /// A heading is the body size, set apart by weight and
    /// ink, on the reading size's own line.
    #[test]
    fn a_heading_is_the_body_size_at_every_reading_size() {
        for base in [theme::T_MD, 18.] {
            let h1_line = theme::prose_line_height(base);
            let style = style_at(px(theme::T_MD), px(base));
            assert_eq!(style.heading_font_size(1), Some(px(base)));
            assert_eq!(style.heading_font_size(3), Some(px(base)));
            let h1 = style.heading(1);
            assert_eq!(h1.text.font_weight, Some(theme::W_STRONG));
            assert_eq!(h1.text.color, Some(solid(theme::TEXT)));
            assert_eq!(h1.text.line_height, Some(px(h1_line).into()));
            let h4 = style.heading(4);
            assert_eq!(h4.text.font_weight, Some(theme::W_STRONG));
            assert_eq!(h4.text.color, Some(solid(theme::TEXT)));
            assert_eq!(h4.text.font_style, None, "headings are never italic");
        }
        // Every heading is the body size at every reading size.
        for (base, sizes) in [
            (14., [14., 14., 14.]),
            (16., [16., 16., 16.]),
            (18., [18., 18., 18.]),
        ] {
            let style = style_at(px(theme::T_MD), px(base));
            for level in 1..=6 {
                let size = f32::from(style.heading_font_size(level).unwrap());
                assert_eq!(size.fract(), 0., "H{level} at {base}: {size}");
                assert_eq!(
                    size,
                    sizes[(level as usize - 1).min(2)],
                    "H{level} at {base}"
                );
                assert_eq!(
                    style.heading(level).text.line_height,
                    Some(px(theme::prose_line_height(size)).into()),
                    "H{level} at {base} sits on its rounded size's line"
                );
            }
        }
        // Blocks sit `S5` apart, scaled with the reading size, a heading
        // too.
        let rem = px(theme::T_MD);
        for base in [14., 16., 18.] {
            let gap = theme::tx_scaled(theme::S5, base);
            let style = style_at(rem, px(base));
            let near = |value: gpui::Rems, want: f32| {
                (f32::from(value.to_pixels(rem)) - want).abs() < 0.01
            };
            assert!(near(style.paragraph_gap(), gap), "{base}");
            assert!(near(style.heading_space_above(), 0.), "{base}");
            assert!(style.heading_space_below().is_none(), "{base}");
        }
    }

    /// Inline code is `TEXT` at body weight on the prototype's chip
    /// ground (`GLASS`), `R_CHIP` round.
    #[test]
    fn inline_code_is_a_strong_chip_at_body_weight() {
        use ferrite_core::settings::ReadingSize;
        assert_eq!(theme::TEXT, theme::TEXT);
        let wash = inline_code_wash();
        assert_eq!(wash.color, theme::GLASS.hsla());
        assert_eq!(wash.radius, px(theme::R_CHIP));
        // The same chip at every reading size.
        for size in [
            ReadingSize::STANDARD,
            ReadingSize::nearest(16),
            ReadingSize::nearest(18),
        ] {
            let style = style_at(px(theme::T_MD), px(theme::answer_text_size(size)));
            assert_eq!(style.inline_code_wash(), Some(wash));
        }
        // Code inside `# heading` or `**strong**` shapes at 400: the code
        // highlight is merged over the heading's or the strong run's weight.
        let style = style(px(theme::T_MD));
        assert_eq!(style.inline_code().font_weight, Some(theme::W_BODY));
        for weight in [theme::W_STRONG, style.strong().font_weight.unwrap()] {
            let merged = gpui::HighlightStyle {
                font_weight: Some(weight),
                ..Default::default()
            }
            .highlight(style.inline_code());
            assert_eq!(merged.font_weight, Some(theme::W_BODY));
        }
        let heading = gpui::TextStyle {
            font_weight: theme::W_STRONG,
            ..Default::default()
        }
        .highlight(style.inline_code());
        assert_eq!(heading.font_weight, theme::W_BODY);
    }

    #[test]
    fn markdown_never_tints_inline_code_with_the_accent() {
        let source = include_str!("rich.rs");
        assert!(!source.contains(concat!("ACCENT", "_WASH")));
    }

    #[test]
    fn prose_holds_the_measure_and_code_keeps_the_column() {
        let style = style(px(theme::T_MD));
        // `MEASURE_CH` cells at the Standard reading size.
        assert_eq!(
            style.prose_max_width(),
            Some(px((theme::MEASURE_CH * theme::tx_cell(theme::T_MD)).round()))
        );
        // A fence holds to the measure; a
        // table keeps the column.
        assert_eq!(
            style.code_block().max_size.width,
            Some(px(theme::MEASURE_CH * theme::tx_cell(theme::T_MD)).into())
        );
        assert_eq!(style.table().max_size.width, None);
    }

    /// The prototype's `.tbl`: `T_SM` cells on the prose's line, `S3`
    /// above and below, `S5` after; a `W_LABEL` `TEXT_3` head over a
    /// `LINE_2` rule, rows under `LINE` rules, no box.
    #[test]
    fn tables_are_rows_on_the_grid_under_a_strong_header_rule() {
        let style = style(px(theme::T_MD));
        assert_eq!(style.border(), theme::LINE.into(), "row rules");
        let cell = style.table_cell();
        assert_eq!(cell.padding.top, Some(px(theme::S3).into()));
        assert_eq!(cell.padding.bottom, Some(px(theme::S3).into()));
        assert_eq!(cell.padding.left, Some(px(0.).into()));
        assert_eq!(cell.padding.right, Some(px(theme::S5).into()));
        assert_eq!(cell.text.font_size, Some(px(theme::T_SM).into()));
        assert_eq!(
            cell.text.line_height,
            Some(px(theme::prose_line_height(theme::T_MD)).into())
        );
        assert_eq!(
            cell.text
                .font_features
                .as_ref()
                .map(|features| features.tag_value_list().to_vec()),
            Some(vec![("tnum".to_string(), 1)])
        );
        let head = style.table_head();
        assert_eq!(head.text.font_weight, Some(theme::W_LABEL));
        assert_eq!(head.text.color, Some(solid(theme::TEXT_3)));
        assert_eq!(head.border_color, Some(theme::LINE_2.into()));
    }

    #[test]
    fn quotes_and_breaks_are_hairlines() {
        let style = style(px(theme::T_MD));
        assert_eq!(
            style.blockquote().border_color,
            Some(theme::LINE.into())
        );
        assert_eq!(
            style.rule().background,
            Some(gpui::Fill::from(theme::LINE))
        );
        assert_eq!(
            style.blockquote().padding.left,
            Some(px(list_hang(theme::T_MD) - theme::QUOTE_RULE_W).into()),
            "quoted text starts where list text does"
        );
    }

    #[test]
    fn syntax_classes_paint_their_inks_and_comments_lean() {
        for (class, ink) in [
            (Class::Plain, theme::SYN_PLAIN),
            (Class::Keyword, theme::SYN_KEYWORD),
            (Class::Str, theme::SYN_STRING),
            (Class::Number, theme::SYN_NUMBER),
            (Class::Comment, theme::SYN_COMMENT),
            (Class::Function, theme::SYN_FUNCTION),
            (Class::Type, theme::SYN_TYPE),
            (Class::Punct, theme::SYN_PUNCT),
        ] {
            let style = syntax_style(class);
            assert_eq!(style.color, Some(solid(ink)), "{class:?}");
            assert_eq!(
                style.font_style,
                (class == Class::Comment).then_some(FontStyle::Italic),
                "{class:?}"
            );
            assert_eq!(style.background_color, None);
        }
    }
}

#[cfg(test)]
mod cache_cost_tests {
    use super::*;

    /// A native text holds far more than its source: a 2 KB answer run
    /// freed about 317 KB when dropped (Sep 2026 probe, drawn once).
    const HELD_BY_A_2KB_RUN: usize = 317 * 1024;

    fn draw(cache: &TextCache, id: String, source: &str, cx: &mut gpui::VisualTestContext) {
        cx.update(|window, cx| {
            cache.state(id.into(), source, window, cx);
        });
    }

    /// A long-lived Pane draws one new answer run after another. Charged
    /// only its source bytes, its cache held 256 runs, ~80 MB for runs of
    /// 2 KB; what it holds is now bounded by what its texts really hold.
    #[gpui::test]
    fn a_panes_text_cache_holds_a_bounded_amount_of_native_text(cx: &mut gpui::TestAppContext) {
        cx.update(crate::pane::init_components);
        let cx = cx.add_empty_window();
        let cache = TextCache::default();
        let source = "words ".repeat(2048 / 6);
        for run in 0..256 {
            draw(&cache, format!("markdown-pane-{run}"), &source, cx);
        }
        let ids = cache.cached_ids();
        assert!(
            ids.len() * HELD_BY_A_2KB_RUN <= TEXT_BUDGET,
            "{} runs of 2 KB held, ~{} MB",
            ids.len(),
            ids.len() * HELD_BY_A_2KB_RUN / (1024 * 1024)
        );
        assert!(ids.iter().any(|id| id.as_ref() == "markdown-pane-255"));
    }

    /// Texts drawn together never evict each other, whatever they hold:
    /// a frame showing more than the budget would otherwise rebuild them
    /// all on every frame.
    #[gpui::test]
    fn texts_drawn_together_stay_cached_past_the_budget(cx: &mut gpui::TestAppContext) {
        cx.update(crate::pane::init_components);
        let cx = cx.add_empty_window();
        let cache = TextCache::default();
        let source = "words ".repeat(50_000 / 6);
        for frame in 0..3 {
            for run in 0..12 {
                draw(&cache, format!("markdown-big-{run}"), &source, cx);
            }
            assert_eq!(cache.cached_ids().len(), 12, "frame {frame}");
        }
    }
}

/// A text its cache let go of is gone, whatever was drawn of it.
#[cfg(test)]
#[gpui::test]
fn a_text_goes_with_its_place_in_the_cache(cx: &mut gpui::TestAppContext) {
    struct Reads(TextCache, usize);
    impl gpui::Render for Reads {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let source = "Words, `code`, [a link](https://example.com).\n\n![a picture](gone.png)";
            Markdown::new(format!("markdown-run{}-", self.1), source.to_string(), self.0.clone())
        }
    }
    cx.update(crate::pane::init_components);
    let (view, cx) = cx.add_window_view(|_, _| Reads(TextCache::default(), 0));
    for run in 1..5 {
        view.update(cx, |view, cx| {
            view.0.forget_namespace(&format!("run{}", view.1));
            view.1 = run;
            cx.notify();
        });
        cx.run_until_parked();
    }
    let stand = cx.update(|_, cx| testing::views(cx).len());
    assert!(stand <= 2, "{stand} texts stand: the one drawn, and that of the frame before");
}

#[cfg(test)]
mod stream_fade_tests {
    use super::*;
    use gpui::{div, Context, Render, TestAppContext};

    struct Stream {
        cache: TextCache,
        source: String,
    }

    impl Render for Stream {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(360.)).child(
                Markdown::new("stream", self.source.clone(), self.cache.clone()).streaming(true),
            )
        }
    }

    /// The fade counts a view's text in bytes from one frame to the next,
    /// and Markdown that closes shrinks what the last frame counted: `**a`
    /// is three bytes until its `**` closes. The old end then falls inside
    /// the `→` that follows, which crashed the window (Nov 2026, five
    /// reports in two days).
    #[gpui::test]
    fn a_fade_paints_when_closing_markdown_leaves_its_start_inside_a_character(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::pane::init_components);
        let (stream, cx) = cx.add_window_view(|_, _| Stream {
            cache: TextCache::default(),
            source: "**a".into(),
        });
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        draw(cx);
        stream.update(cx, |stream, cx| {
            stream.source = "**a** →b".into();
            cx.notify();
        });
        draw(cx);
    }
}

#[cfg(test)]
mod inline_image_tests {
    use super::*;
    use gpui::{div, Context, Render, TestAppContext, VisualTestContext};

    struct ImageFixture {
        cache: TextCache,
        source: String,
        cwd: std::path::PathBuf,
        preview: crate::preview::Preview,
    }

    impl Render for ImageFixture {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.cache.file_context(Some(&self.cwd), &self.preview);
            div()
                .w(px(640.))
                .text_size(px(theme::T_MD))
                .line_height(px(theme::LH_TX))
                .child(
                    div()
                        .debug_selector(|| "inline-image-host".into())
                        .w_full()
                        .child(Markdown::new(
                            "inline-image-fixture",
                            self.source.clone(),
                            self.cache.clone(),
                        )),
                )
        }
    }

    fn write_png(path: &std::path::Path, width: u32, height: u32, color: [u8; 4]) {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba(color));
        img.save(path).expect("write test png");
    }

    fn draw_fixture(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    #[gpui::test]
    fn inline_markdown_images_render_with_real_dimensions_and_fallbacks(cx: &mut TestAppContext) {
        cx.update(crate::pane::init_components);
        let dir = std::env::temp_dir().join("ferrite-inline-image-repro");
        std::fs::create_dir_all(&dir).unwrap();
        let light = dir.join("laptop-light.png");
        let dark = dir.join("laptop-dark.png");
        let relative = dir.join("relative.png");
        let file_uri_path = dir.join("file-uri.png");
        write_png(&light, 1440, 900, [240, 240, 240, 255]);
        write_png(&dark, 1440, 900, [30, 30, 30, 255]);
        write_png(&relative, 800, 400, [80, 140, 220, 255]);
        write_png(&file_uri_path, 600, 300, [100, 200, 120, 255]);
        let file_uri = url::Url::from_file_path(&file_uri_path).unwrap().to_string();

        let (view, cx) = cx.add_window_view(|_, cx| ImageFixture {
            cache: TextCache::default(),
            source: String::new(),
            cwd: dir.clone(),
            preview: crate::preview::Preview::new(cx),
        });
        cx.simulate_resize(gpui::size(px(800.), px(1200.)));

        let cases = [
            ("absolute local path", format!("![abs]({})", light.display()), px(150.)),
            ("relative local path", "![rel](relative.png)".to_string(), px(150.)),
            ("file URI", format!("![uri]({file_uri})"), px(150.)),
            (
                "stacked images under bold caption",
                format!(
                    "**Laptop** `By day`\n![light]({})\n![dark]({})",
                    light.display(),
                    dark.display()
                ),
                px(400.),
            ),
            (
                "missing local image",
                "![missing](does-not-exist.png)".to_string(),
                px(theme::BAR_LG),
            ),
        ];

        for (label, source, min_height) in cases {
            view.update(cx, |view, cx| {
                view.source = source;
                cx.notify();
            });
            draw_fixture(cx);
            let host = cx
                .debug_bounds("inline-image-host")
                .expect("host bounds");
            assert!(
                host.size.height >= min_height,
                "{label}: expected height >= {min_height:?}, got {:?} (frame: {:?})",
                host.size.height,
                cx.debug_bounds("markdown-image-frame")
            );
        }
    }

    #[gpui::test]
    fn landscape_portrait_svg_and_small_images_fit_their_natural_proportions(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::pane::init_components);
        let dir = std::env::temp_dir().join("ferrite-inline-image-fit");
        std::fs::create_dir_all(&dir).unwrap();
        let landscape = dir.join("landscape.png");
        let portrait_phone = dir.join("portrait-phone.png");
        let portrait_tablet = dir.join("portrait-tablet.png");
        let small = dir.join("small.png");
        let vector = dir.join("vector.svg");
        write_png(&landscape, 1440, 900, [200, 200, 200, 255]);
        write_png(&portrait_phone, 390, 844, [120, 160, 220, 255]);
        write_png(&portrait_tablet, 820, 1180, [180, 140, 220, 255]);
        write_png(&small, 120, 80, [90, 210, 140, 255]);
        std::fs::write(
            &vector,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect width="200" height="100" fill="red"/></svg>"#,
        )
        .unwrap();

        let (view, cx) = cx.add_window_view(|_, cx| ImageFixture {
            cache: TextCache::default(),
            source: String::new(),
            cwd: dir.clone(),
            preview: crate::preview::Preview::new(cx),
        });
        cx.simulate_resize(gpui::size(px(800.), px(1200.)));

        let frame_w = theme::IMAGE_CELLS * theme::tx_cell(theme::T_MD);
        let border = 2.0 * theme::HAIRLINE_W;
        let inner = frame_w - border;

        let expected = [
            ("landscape", "![l](landscape.png)", frame_w, inner * (900.0 / 1440.0) + border),
            (
                "portrait phone",
                "![p](portrait-phone.png)",
                inner * (390.0 / 844.0) + border,
                frame_w,
            ),
            (
                "portrait tablet",
                "![t](portrait-tablet.png)",
                inner * (820.0 / 1180.0) + border,
                frame_w,
            ),
            ("small", "![s](small.png)", 120.0 + border, 80.0 + border),
        ];

        for (label, source, want_w, want_h) in expected {
            view.update(cx, |view, cx| {
                view.source = source.into();
                cx.notify();
            });
            draw_fixture(cx);
            let frame = cx
                .debug_bounds("markdown-image-frame")
                .expect("fitted image frame");
            assert!(
                (f32::from(frame.size.width) - want_w).abs() <= 1.5,
                "{label}: width {:?}, want ~{want_w}",
                frame.size.width
            );
            assert!(
                (f32::from(frame.size.height) - want_h).abs() <= 1.5,
                "{label}: height {:?}, want ~{want_h}",
                frame.size.height
            );
        }

        view.update(cx, |view, cx| {
            view.source = "![svg](vector.svg)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let svg_frame = cx
            .debug_bounds("markdown-image-frame")
            .expect("svg image frame");
        assert!(
            (f32::from(svg_frame.size.width) - frame_w).abs() <= 1.5,
            "svg width: {:?}",
            svg_frame.size.width
        );
        assert!(
            svg_frame.size.height >= px(150.),
            "svg height preserves aspect ratio: {:?}",
            svg_frame.size.height
        );
    }

    #[gpui::test]
    fn stacked_images_and_caption_keep_s4_gaps_and_space_separated_images_frame(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::pane::init_components);
        let dir = std::env::temp_dir().join("ferrite-inline-image-gaps");
        std::fs::create_dir_all(&dir).unwrap();
        write_png(&dir.join("a.png"), 1440, 900, [210, 210, 210, 255]);
        write_png(&dir.join("b.png"), 1440, 900, [40, 40, 40, 255]);
        write_png(&dir.join("small-a.png"), 120, 80, [100, 180, 240, 255]);
        write_png(&dir.join("small-b.png"), 120, 80, [240, 140, 100, 255]);

        let (view, cx) = cx.add_window_view(|_, cx| ImageFixture {
            cache: TextCache::default(),
            source: "**Caption**".into(),
            cwd: dir.clone(),
            preview: crate::preview::Preview::new(cx),
        });
        cx.simulate_resize(gpui::size(px(800.), px(1200.)));

        draw_fixture(cx);
        let caption_h = cx.debug_bounds("inline-image-host").unwrap().size.height;

        view.update(cx, |view, cx| {
            view.source = "![a](a.png)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let single_img_h = cx.debug_bounds("markdown-image-frame").unwrap().size.height;

        view.update(cx, |view, cx| {
            view.source = "**Caption**\n![a](a.png)\n![b](b.png)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let stacked_h = cx.debug_bounds("inline-image-host").unwrap().size.height;
        let combined_gaps = stacked_h - caption_h - single_img_h * 2.0;
        assert!(
            combined_gaps >= px(2.0 * theme::S4 - 1.0),
            "expected >= 2 * S4 ({}) vertical gap between caption and stacked images, got {combined_gaps:?} (total {stacked_h:?}, caption {caption_h:?}, img {single_img_h:?})",
            2.0 * theme::S4
        );

        view.update(cx, |view, cx| {
            view.source = "![a](small-a.png) ![b](small-b.png)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let row_frame = cx
            .debug_bounds("markdown-image-frame")
            .expect("space-separated images render framed, not inline badges");
        let row_host = cx.debug_bounds("inline-image-host").unwrap();
        assert!(
            row_frame.size.height >= px(80.),
            "framed image height, not 21px badge: {row_frame:?}"
        );
        assert!(
            row_host.size.height < px(120.),
            "two small images sit side by side in wrapping row: {row_host:?}"
        );
        assert!(
            row_frame.left() >= px(120. + theme::S4),
            "second image sits to the right of the first with S4 gap: {row_frame:?}"
        );

        view.update(cx, |view, cx| {
            view.source = "A badge ![b](small-a.png) in a line.".into();
            cx.notify();
        });
        draw_fixture(cx);
        assert!(
            cx.debug_bounds("markdown-image-frame").is_none(),
            "inline badge with surrounding text must stay inline"
        );
    }

    #[gpui::test]
    fn missing_local_and_unreachable_http_images_show_compact_cards(cx: &mut TestAppContext) {
        cx.update(crate::pane::init_components);
        let dir = std::env::temp_dir().join("ferrite-inline-image-fallback");
        std::fs::create_dir_all(&dir).unwrap();

        let (view, cx) = cx.add_window_view(|_, cx| ImageFixture {
            cache: TextCache::default(),
            source: "![missing shot](does-not-exist.png)".into(),
            cwd: dir,
            preview: crate::preview::Preview::new(cx),
        });
        cx.simulate_resize(gpui::size(px(800.), px(600.)));

        draw_fixture(cx);
        let missing = cx
            .debug_bounds("markdown-image-missing")
            .expect("missing local image renders unavailable card");
        assert!(
            missing.size.height >= px(theme::BAR_LG),
            "missing card must be >= BAR_LG tall: {missing:?}"
        );

        view.update(cx, |view, cx| {
            view.source = "![remote](https://example.invalid/unreachable.png)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let http_frame = cx
            .debug_bounds("markdown-image-frame")
            .expect("http image renders framed card");
        assert!(
            http_frame.size.height >= px(theme::BAR_LG),
            "unreachable http image must never collapse to 2px: {http_frame:?}"
        );
    }

    #[gpui::test]
    fn clicking_an_inline_image_opens_lightbox_gallery_and_external_link_routes_outside(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::pane::init_components);
        let dir = std::env::temp_dir().join("ferrite-inline-image-click");
        std::fs::create_dir_all(&dir).unwrap();
        let one = dir.join("one.png");
        let two = dir.join("two.png");
        write_png(&one, 640, 400, [200, 100, 100, 255]);
        write_png(&two, 640, 400, [100, 100, 200, 255]);

        let (view, cx) = cx.add_window_view(|_, cx| ImageFixture {
            cache: TextCache::default(),
            source: "**Gallery**\n![one](one.png)\n![two](two.png)".into(),
            cwd: dir.clone(),
            preview: crate::preview::Preview::new(cx),
        });
        cx.simulate_resize(gpui::size(px(800.), px(1200.)));
        draw_fixture(cx);

        let first = cx
            .debug_bounds("markdown-image-file-one.png")
            .expect("first image button");
        cx.simulate_click(first.center(), gpui::Modifiers::default());
        cx.run_until_parked();

        let lightbox = view
            .read_with(cx, |view, _| view.preview.lightbox())
            .expect("clicking inline local image opens lightbox");
        assert_eq!(lightbox.path(), one);
        assert_eq!(lightbox.gallery.len(), 2);
        assert_eq!(lightbox.gallery[0], one);
        assert_eq!(lightbox.gallery[1], two);

        let stepped = cx.update(|_, cx| {
            let preview = view.read(cx).preview.clone();
            preview.step_image(1, cx)
        });
        assert!(stepped, "step_image advances through the message gallery");
        let next = view
            .read_with(cx, |view, _| view.preview.lightbox())
            .expect("lightbox still open");
        assert_eq!(next.path(), two);

        view.read_with(cx, |view, _| {
            view.preview.close_lightbox(std::time::Instant::now());
        });
        view.update(cx, |view, cx| {
            view.source = "[![one](one.png)](https://example.com/details)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let linked = cx.debug_bounds("markdown-image-frame").unwrap();
        cx.simulate_click(linked.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(
            view.read_with(cx, |view, _| view.preview.lightbox().is_none()),
            "explicit external link on image routes to link handler"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.preview.take_browser_urls()),
            vec!["https://example.com/details".to_string()]
        );

        view.update(cx, |view, cx| {
            view.source = "[![one](one.png)](one.png)".into();
            cx.notify();
        });
        draw_fixture(cx);
        let self_linked = cx.debug_bounds("markdown-image-frame").unwrap();
        cx.simulate_click(self_linked.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let lightbox = view
            .read_with(cx, |view, _| view.preview.lightbox())
            .expect("self-linked image opens lightbox");
        assert_eq!(lightbox.path(), one);
    }

    #[gpui::test]
    fn remote_files_mode_renders_remote_cards_without_reading_local_disk(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::pane::init_components);
        let dir = std::env::temp_dir().join("ferrite-inline-image-remote");
        std::fs::create_dir_all(&dir).unwrap();
        let local_png = dir.join("fetched.png");
        write_png(&local_png, 800, 500, [80, 200, 160, 255]);
        let retained_remote =
            std::path::PathBuf::from("/remote/attachments/0123456789abcdef01234567/shot.png");
        // The same file exists here, to show the card never reads it: in
        // remote mode the path names a file on the other machine.
        let elsewhere = local_png.clone();

        let (view, cx) = cx.add_window_view(|_, cx| {
            let preview = crate::preview::Preview::new(cx);
            preview.set_remote_files(true);
            ImageFixture {
                cache: TextCache::default(),
                source: format!("![local-path]({})", elsewhere.display()),
                cwd: dir.clone(),
                preview,
            }
        });
        cx.simulate_resize(gpui::size(px(800.), px(800.)));

        for remote_path in [elsewhere, retained_remote] {
            view.update(cx, |view, cx| {
                view.source = format!("![shot]({})", remote_path.display());
                cx.notify();
            });
            draw_fixture(cx);
            assert!(cx.debug_bounds("markdown-image-frame").is_none());
            let card = cx
                .debug_bounds("markdown-image-remote")
                .expect("an image not yet fetched draws its card");
            assert!(card.size.height >= px(theme::BAR_LG));
            let requests = view.read_with(cx, |view, _| view.preview.take_attachment_requests());
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].0, remote_path);

            let request_id = requests[0].1;
            view.update(cx, |view, cx| {
                view.preview
                    .finish_attachment(&remote_path, request_id, Ok(local_png.clone()));
                cx.notify();
            });
            draw_fixture(cx);
            let ready = cx
                .debug_bounds("markdown-image-frame")
                .expect("a fetched remote image draws its frame");
            assert!(
                ready.size.height > px(150.),
                "a fetched remote image draws at its fitted height: {ready:?}"
            );
        }
    }
}
