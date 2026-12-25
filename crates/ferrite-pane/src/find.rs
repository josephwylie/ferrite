//! Find (⌘F): a query over the text a surface shows — the focused Pane's
//! transcript, or its preview in the Panel. Every occurrence is washed
//! (`FIND_MARK`); in a transcript the one the find is on is filled `TEXT`
//! with its glyphs in `SURFACE` (the prototype's `mark.cur`), in a preview
//! washed more strongly (`FIND_ACTIVE_WASH`); it is brought into view; ⏎ / ⇧⏎ (⌘G / ⌘⇧G) step through them, wrapping,
//! and esc closes the bar — while its line holds the keyboard; elsewhere
//! esc keeps its own meaning (in the Composer it interrupts), and ⌘F takes
//! the keyboard back to the bar. Smart case: a query with a capital letter
//! matches case, one without ignores it.
//!
//! The bar is a one-row float hung at the top right of the text
//! ([`Find::bar`]). Its host owns
//! what is searched: it hands the bar its text as units, in reading order,
//! and maps the hit the bar is on back to where that text is drawn.

use std::ops::Range;
use std::rc::Rc;

use gpui::base::text::{FindReport, TextFind};
use gpui::prelude::*;
use gpui::{div, px, rgb, App, Context, Div, Entity, HighlightStyle, SharedString, Window};

use crate::composer::{Composer, Edited, Role};
use ferrite_ui::theme::*;

// ⌘F opens the bar (or takes the keyboard back to it); the others are its
// own keys, in the `Find` context.
gpui::actions!(find, [Open, Next, Previous, Close]);

/// The bar's key context: its line's, where ⏎, ⇧⏎, ⌘G, ⌘⇧G and esc step
/// and close instead of sending or interrupting.
pub(crate) const KEY_CONTEXT: &str = "Find";
/// Around the bar, its buttons too: esc closes it from there.
const BAR_CONTEXT: &str = "FindBar";

/// Frames a host waits for the active occurrence to paint (and report
/// where) before it gives up bringing it into view: a hit in text that is
/// not drawn.
pub const REVEAL_FRAMES: u8 = 4;

/// How far down its host the bar's foot stands: hung at its top, `BAR`
/// tall.
pub const BAR_FOOT: f32 = BAR;

/// What the line asks for: its first line (the text a find counts in puts
/// every run on a line of its own, so a query must not cross one). Smart
/// case: a capital letter anywhere makes the whole query match case.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub needle: SharedString,
    pub case_sensitive: bool,
    /// The words of a search across past Threads, in place of `needle`.
    pub said: Option<Said>,
}

/// Words to mark in a message a search found (ADR 0060): together, or each
/// on its own in a message that holds them apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub words: Rc<ferrite_core::search::Query>,
    pub together: bool,
}

impl Query {
    pub(crate) fn new(text: &str) -> Self {
        let text = text.lines().next().unwrap_or_default();
        Self {
            needle: text.to_string().into(),
            case_sensitive: text.chars().any(char::is_uppercase),
            said: None,
        }
    }

    /// Nothing to look for.
    pub(crate) fn is_empty(&self) -> bool {
        self.needle.is_empty() && self.said.is_none()
    }

    /// Every occurrence in `text`, as byte ranges of it.
    pub fn matches(&self, text: &str) -> Vec<Range<usize>> {
        match &self.said {
            Some(said) if said.together => said.words.phrases(text),
            Some(said) => said.words.words(text),
            None => gpui::base::text::find_matches(text, &self.needle, self.case_sensitive),
        }
    }
}

/// The marks a native text paints for `query`, the prototype's `mark`:
/// every occurrence washed `FIND_MARK` as tall as its glyphs, `R_MARK`
/// round and a hairline past them, its `active`th (counted in the text)
/// filled `TEXT` with its glyphs in `SURFACE`, reporting where it painted
/// into `report`. None before a query.
pub(crate) fn marks(
    query: &Query,
    active: Option<usize>,
    report: &Rc<FindReport>,
) -> Option<TextFind> {
    if query.is_empty() {
        return None;
    }
    let said = query.said.is_some().then(|| {
        let query = query.clone();
        Rc::new(move |source: &str| query.matches(source)) as Rc<dyn Fn(&str) -> Vec<Range<usize>>>
    });
    Some(TextFind {
        needle: query.needle.clone(),
        case_sensitive: query.case_sensitive,
        found: said,
        active,
        wash: FIND_MARK.into(),
        active_wash: rgb(TEXT).into(),
        active_ink: rgb(SURFACE).into(),
        radius: px(R_MARK),
        overhang: px(HAIRLINE_W),
        report: report.clone(),
    })
}

/// `runs` (ordered, non-overlapping highlights of one line) with each of
/// `washes` laid under its range as a background: a run a wash crosses is
/// split at its edges. Unhighlighted text a wash covers gets the wash alone.
/// A comment's grey cannot be read on a wash: there it takes the code's own
/// ink, still italic.
pub fn washed(
    runs: Vec<(Range<usize>, HighlightStyle)>,
    washes: &[(Range<usize>, Paint)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    if washes.is_empty() {
        return runs;
    }
    let mut edges: Vec<usize> = runs
        .iter()
        .map(|(range, _)| range)
        .chain(washes.iter().map(|(range, _)| range))
        .flat_map(|range| [range.start, range.end])
        .collect();
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .filter_map(|edge| {
            let span = edge[0]..edge[1];
            let inside = |range: &Range<usize>| range.start <= span.start && span.end <= range.end;
            let run = runs.iter().find(|(range, _)| inside(range));
            let wash = washes.iter().find(|(range, _)| inside(range));
            if run.is_none() && wash.is_none() {
                return None;
            }
            let mut style = run.map(|(_, style)| *style).unwrap_or_default();
            if let Some((_, ink)) = wash {
                style.background_color = Some((*ink).into());
                if style.color == Some(rgb(SYN_COMMENT).into()) {
                    style.color = Some(rgb(SYN_PLAIN).into());
                }
            }
            Some((span, style))
        })
        .collect()
}

/// `runs` inked as [`washed`] inks them, for a highlight under `range` that
/// is painted apart from the text: a selection's.
pub fn over_highlight(
    runs: Vec<(Range<usize>, HighlightStyle)>,
    range: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    washed(runs, &[(range, TRANSPARENT)])
}

/// One occurrence: the host's unit it lies in, and its ordinal among that
/// unit's occurrences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hit {
    pub unit: usize,
    pub ordinal: usize,
}

/// The bar: its line, the query last searched, what it found, the hit it
/// is on, and what the text it marks reports back.
pub struct Find {
    field: Entity<Composer>,
    query: Query,
    hits: Vec<Hit>,
    active: Option<usize>,
    /// The text its host has not here.
    pub rest: Rest,
    report: Rc<FindReport>,
    _edited: gpui::Subscription,
}

/// How a search stands of the text that is not where the bar is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rest {
    /// There is none, or it was searched.
    #[default]
    None,
    Coming,
    /// It could not be searched.
    Unread,
    /// More was said since, not all of which was here.
    More,
}

impl Find {
    /// A bar whose line calls `edited` on its host at every keystroke.
    pub fn new<T: 'static>(
        cx: &mut Context<T>,
        edited: impl Fn(&mut T, &mut Context<T>) + 'static,
    ) -> Self {
        let field = cx.new(|cx| {
            let mut line = Composer::new(cx);
            line.set_role(Role::Field(Some(KEY_CONTEXT)), cx);
            line.set_visible_row_limit(1, cx);
            line
        });
        let subscription = cx.subscribe(&field, move |host, _, _: &Edited, cx| edited(host, cx));
        Self {
            field,
            query: Query::default(),
            hits: Vec::new(),
            active: None,
            rest: Rest::None,
            report: Rc::default(),
            _edited: subscription,
        }
    }

    /// Take the keyboard, the query selected so typing replaces it.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let focus = self.field.read(cx).focus_target(window, cx);
        window.focus(&focus, cx);
        self.field.update(cx, |line, cx| {
            line.select_all(&crate::composer::SelectAll, window, cx)
        });
    }

    /// Whether the line holds the keyboard.
    pub fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        self.field
            .read(cx)
            .focus_target(window, cx)
            .contains_focused(window, cx)
    }

    pub fn query(&self) -> &Query {
        &self.query
    }

    pub fn active(&self) -> Option<&Hit> {
        self.hits.get(self.active?)
    }

    pub fn report(&self) -> &Rc<FindReport> {
        &self.report
    }

    /// Put the bar on hit `at`, when there is one.
    pub fn go_to(&mut self, at: usize) {
        if at < self.hits.len() {
            self.active = Some(at);
        }
    }

    /// Put the bar on the last hit.
    pub fn go_to_last(&mut self) {
        self.active = self.hits.len().checked_sub(1);
    }

    /// Search `units` (in reading order) for what the line holds. A new
    /// query starts on its first hit in unit `from` or after (the first in
    /// view), wrapping to the first; the same query keeps its index as the
    /// text changes under it (a host that can say which hit that was puts
    /// the bar back on it, `keep`). Whether the query changed.
    pub fn search<'a>(
        &mut self,
        units: impl IntoIterator<Item = &'a str>,
        from: usize,
        cx: &App,
    ) -> bool {
        let query = self.asked(cx);
        let counts: Vec<_> = units.into_iter().map(|text| query.matches(text).len()).collect();
        self.take(query, counts, from)
    }

    /// The same where the host counted how often each unit holds `query`.
    pub fn take(&mut self, query: Query, counts: impl IntoIterator<Item = usize>, from: usize) -> bool {
        let changed = query != self.query;
        self.query = query;
        let hits = counts.into_iter().enumerate();
        self.hits = hits.flat_map(|(unit, count)| (0..count).map(move |ordinal| Hit { unit, ordinal })).collect();
        self.active = if self.hits.is_empty() {
            None
        } else if changed || self.active.is_none() {
            Some(
                self.hits
                    .iter()
                    .position(|hit| hit.unit >= from)
                    .unwrap_or(0),
            )
        } else {
            self.active.map(|at| at.min(self.hits.len() - 1))
        };
        changed
    }

    /// What the line holds now, for a host that has something else search.
    pub fn asked(&self, cx: &App) -> Query {
        Query::new(self.field.read(cx).text())
    }

    /// What was found of the line by something else than `search` (a web
    /// page's own find): `count` of it, on the `active`th, from 1.
    pub fn tell(&mut self, count: usize, active: usize, cx: &App) {
        self.query = self.asked(cx);
        self.hits = (0..count).map(|ordinal| Hit { unit: 0, ordinal }).collect();
        self.active = active.checked_sub(1).filter(|at| *at < count);
    }

    /// Stay on `hit`, the text having moved under the same query; with it
    /// gone, go on to the next one after.
    pub fn keep(&mut self, hit: Hit) {
        if let Some(at) = self.hits.iter().position(|found| *found >= hit) {
            self.active = Some(at);
        }
    }

    /// Step to the next hit (or the previous), wrapping.
    pub fn step(&mut self, forward: bool) -> Option<&Hit> {
        let count = self.hits.len();
        let at = self.active?;
        self.active = Some(if forward {
            (at + 1) % count
        } else {
            (at + count - 1) % count
        });
        self.active()
    }

    /// The marks the native text holding `unit`'s text paints.
    pub fn marks(&self, unit: usize) -> Option<TextFind> {
        let active = self.active().filter(|hit| hit.unit == unit);
        marks(&self.query, active.map(|hit| hit.ordinal), &self.report)
    }

    /// What the count reads: `3 of 17` (the prototype's `.find`), `no
    /// matches`, or nothing before a query. `3 of 17…` while the rest of the
    /// text is searched, `3 of 17 here` where it could not be, and `3 of 17+`
    /// where more may have been said since.
    pub fn count(&self) -> Option<SharedString> {
        if self.query.needle.is_empty() {
            return None;
        }
        let rest = match self.rest {
            Rest::None => "",
            Rest::Coming => "\u{2026}",
            Rest::Unread => " here",
            Rest::More => "+",
        };
        Some(match self.active {
            Some(at) => format!("{} of {}{rest}", at + 1, self.hits.len()).into(),
            None if self.rest == Rest::Coming => "searching\u{2026}".into(),
            None if self.rest == Rest::More => "no matches yet".into(),
            None => format!("no matches{rest}").into(),
        })
    }

    /// The bar, the prototype's `.find`: a `BAR`-high glass float `FIND_W`
    /// wide, hung right under the head at the top right of its host (the
    /// text it searches, `relative`), `S4` in from its edge. In it the
    /// `search` icon, the query in `TEXT`, the count in `TEXT_3`, then
    /// Previous (the prototype's `up` arrow), Next (its `down` chevron) and
    /// Close, each pressing the bar's own action. A host
    /// narrower than the bar narrows the query, never the count. It opens
    /// like every float (`float_in`).
    pub fn bar(&self, cx: &App) -> Div {
        self.bar_pressed(|_, _, _| {}, cx)
    }

    /// `bar`, telling a host with several of a press on it before the press
    /// lands: the bar hides the mouse from whatever is under it.
    pub fn bar_pressed(
        &self,
        pressed: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
        cx: &App,
    ) -> Div {
        use ferrite_ui::components::{self, icon_button, IconSize};
        use ferrite_ui::glass::{glass, Glass};
        use ferrite_ui::icons;
        let press = |name: &'static str, glyph, label: &'static str, action: Box<dyn gpui::Action>| {
            // Two bars can be up at once, and their buttons must not share
            // a hover.
            let id = format!("{name}-{}", self.field.entity_id());
            icon_button(id, glyph, IconSize::Bar, label, cx)
                .debug_selector(move || name.into())
                .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
        };
        let line = self.field.clone();
        let bar = glass(Glass::Menu)
            .debug_selector(|| "find-bar".into())
            .occlude()
            .cursor_default()
            .flex()
            .items_center()
            .gap(px(S3))
            .w(px(FIND_W))
            .h(px(BAR))
            .min_w_0()
            .pl(px(WELL_PAD_X))
            .pr(px(S2))
            .text_size(px(T_SM))
            .line_height(px(LH_SM))
            // Its buttons act from where the keyboard is, so a press brings it.
            .capture_any_mouse_down(move |event, window, cx| {
                pressed(event, window, cx);
                let focus = line.read(cx).focus_target(window, cx);
                window.focus(&focus, cx);
            })
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(icons::icon(icons::SEARCH, ICON_SM, TEXT))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(FONT_UI)
                    .text_color(rgb(TEXT))
                    .child(self.field.clone()),
            )
            .children(self.count().map(|count| {
                components::tabular(
                    div()
                        .debug_selector(|| "find-count".into())
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(rgb(TEXT_3))
                        .child(count),
                )
            }))
            .child(press("find-previous", icons::ARROW_UP, "Previous", Box::new(Previous)))
            .child(press("find-next", icons::CHEVRON_DOWN, "Next", Box::new(Next)))
            .child(press("find-close", icons::CLOSE, "Close", Box::new(Close)));
        div()
            .key_context(BAR_CONTEXT)
            .absolute()
            .top_0()
            .left(px(S4))
            .right(px(S4))
            .flex()
            .justify_end()
            // It fades in (T3's 150ms), and goes at once.
            .child(ferrite_ui::motion::fade_in(
                ("find-bar-in", self.field.entity_id()),
                bar,
                ferrite_ui::motion::FADE_QUICK,
                1.0,
            ))
    }

    /// Put `text` on the line (what a test, or a reference scene, types).
    #[cfg(any(test, feature = "visual-reference"))]
    pub(crate) fn type_query(&self, text: &str, cx: &mut App) {
        self.field
            .update(cx, |line, cx| line.set(text.to_string(), cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capital_makes_the_query_match_case() {
        assert!(!Query::new("needle").case_sensitive);
        assert!(Query::new("Needle").case_sensitive);
        assert_eq!(Query::new("cargo").matches("Cargo cargo CARGO").len(), 3);
        assert_eq!(Query::new("Cargo").matches("Cargo cargo CARGO"), vec![0..5]);
        // Caseless ranges index the text as written, never overlapping.
        assert_eq!(Query::new("café").matches("café CAFÉ"), vec![0..5, 6..11]);
        assert_eq!(Query::new("aa").matches("aaaa"), vec![0..2, 2..4]);
    }

    #[test]
    fn a_wash_splits_the_runs_it_crosses() {
        let bold = HighlightStyle {
            font_weight: Some(gpui::FontWeight::BOLD),
            ..Default::default()
        };
        let washes = [(2..6, FIND_MARK)];
        let lines = washed(
            vec![(0..4, bold), (4..8, HighlightStyle::default())],
            &washes,
        );
        let spans: Vec<_> = lines.iter().map(|(range, _)| range.clone()).collect();
        assert_eq!(spans, vec![0..2, 2..4, 4..6, 6..8]);
        assert_eq!(lines[0].1.background_color, None);
        assert_eq!(lines[1].1.font_weight, Some(gpui::FontWeight::BOLD));
        assert!(lines[1].1.background_color.is_some());
        assert!(lines[2].1.background_color.is_some());
        assert_eq!(lines[3].1.background_color, None);
        // Text no run styles still takes the wash.
        let bare = washed(Vec::new(), &washes);
        assert_eq!(bare.len(), 1);
        assert_eq!(bare[0].0, 2..6);
    }

    #[test]
    fn a_comment_can_be_read_where_it_is_highlighted() {
        use crate::rich::syntax_style;
        use ferrite_core::transcript::Class;
        let runs = vec![(0..4, syntax_style(Class::Keyword)), (4..12, syntax_style(Class::Comment))];
        let ink = |lines: &[(Range<usize>, HighlightStyle)], at: usize| {
            lines.iter().find(|(range, _)| range.contains(&at)).unwrap().1.color
        };
        for lines in [washed(runs.clone(), &[(2..8, FIND_MARK)]), over_highlight(runs.clone(), 2..8)] {
            assert_eq!(ink(&lines, 5), Some(rgb(SYN_PLAIN).into()));
            assert_eq!(ink(&lines, 9), Some(rgb(SYN_COMMENT).into()), "off the highlight it is as it was");
            assert_eq!(ink(&lines, 3), runs[0].1.color, "code keeps its hue");
            assert!(lines.iter().all(|(range, run)| range.start < 4 || run.font_style == Some(gpui::FontStyle::Italic)));
        }
    }

    #[gpui::test]
    fn the_bar_starts_in_view_steps_wrapping_and_keeps_its_place(cx: &mut gpui::TestAppContext) {
        struct Host(Option<Find>);
        let host = cx.new(|cx| {
            let find = Find::new(cx, |_: &mut Host, _| {});
            Host(Some(find))
        });
        let units = ["alpha beta", "gamma", "beta beta", "delta beta"];
        host.update(cx, |host, cx| {
            let find = host.0.as_mut().unwrap();
            find.type_query("beta", cx);
            assert!(find.search(units, 2, cx), "a new query");
            assert_eq!(
                find.active(),
                Some(&Hit {
                    unit: 2,
                    ordinal: 0
                }),
                "the first hit in view"
            );
            assert_eq!(find.count().as_deref(), Some("2 of 4"));
            assert_eq!(find.step(true).map(|hit| hit.ordinal), Some(1));
            assert_eq!(find.step(true).map(|hit| hit.unit), Some(3));
            assert_eq!(find.step(true).map(|hit| hit.unit), Some(0), "wraps");
            assert_eq!(find.step(false).map(|hit| hit.unit), Some(3), "and back");
            assert!(!find.search(units, 0, cx), "the same query");
            assert_eq!(find.count().as_deref(), Some("4 of 4"), "keeps its place");
            // The first unit trimmed away: its index now names another
            // occurrence until the host puts the bar back on its own.
            find.go_to(1);
            find.search(units[1..].iter().copied(), 0, cx);
            assert_eq!(find.count().as_deref(), Some("2 of 3"));
            find.keep(Hit {
                unit: 1,
                ordinal: 0,
            });
            assert_eq!(find.count().as_deref(), Some("1 of 3"), "the same occurrence");
            find.type_query("BETA", cx);
            find.search(units, 0, cx);
            assert_eq!(find.count().as_deref(), Some("no matches"));
            assert!(find.marks(0).is_some(), "still washes");
            find.type_query("", cx);
            find.search(units, 0, cx);
            assert_eq!(find.count(), None);
            assert!(find.marks(0).is_none());
        });
    }
}
