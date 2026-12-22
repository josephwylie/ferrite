//! The lines at the transcript's foot (T3's `ThreadNowLine`, ADR 0038):
//! the last thing in the transcript, directly above the Composer. The
//! background-work line stands there while the Thread has work running in
//! the background; over it, the one that needs you stands while a Delegate
//! waits on the operator (T3's `childInputNowItem`). Each is a line of
//! muted words, not a banner: an icon, the title (`Waiting on 2
//! subagents`), what it reads, and its actions (`Details`, `Stop`). The
//! background-work line's `Details` lists its work under it as a tree.
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ClickEvent, Div, ElementId, ScrollHandle, SharedString, Stateful, Window};
use std::time::Instant;

use ferrite_ui::components::{self, Tip};
use ferrite_ui::theme::{self, TEXT, TEXT_2, TEXT_3};
use ferrite_ui::{icons, motion};

/// What a piece of background work is. Declaration order is display order
/// (T3's `BACKGROUND_WORK_KINDS`): subagents first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkKind {
    Subagent,
    /// A Thread this one started on another machine (ADR 0047).
    Delegate,
    Command,
    /// A watch that goes on of its own, a PR watch (T3's `monitor`).
    Monitor,
}

impl WorkKind {
    /// What names a piece of it that has no name of its own.
    pub fn title(self) -> &'static str {
        match self {
            Self::Subagent => "Subagent",
            Self::Delegate => "Delegate",
            Self::Command => "Command",
            Self::Monitor => "Monitor",
        }
    }

    fn noun(self, count: usize) -> &'static str {
        match (self, count) {
            (Self::Subagent, 1) => "subagent",
            (Self::Subagent, _) => "subagents",
            (Self::Delegate, 1) => "delegate",
            (Self::Delegate, _) => "delegates",
            (Self::Command, 1) => "command",
            (Self::Command, _) => "commands",
            (Self::Monitor, 1) => "monitor",
            (Self::Monitor, _) => "monitors",
        }
    }
}

/// One piece of background work as the line names it: `label` is what the
/// provider called it, or what the call ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundTask {
    pub kind: WorkKind,
    pub label: String,
    /// When it started, where Ferrite knows (the clock counts from it).
    pub launched: Option<Instant>,
    /// What it is doing now, where it says (a subagent's progress).
    pub activity: Option<String>,
}

/// What the line says of `tasks`, before it is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    /// `Terminal` when every task is a command, else `CircleDashed`.
    pub icon: &'static str,
    pub title: String,
    /// What the work is doing (T3's): a lone task's activity; of several,
    /// the first with one as `label: activity`, else their labels.
    pub description: Option<String>,
}

/// T3's `presentPendingBackgroundWork`. `waiting`: the work holds the
/// Thread's turn open (no turn runs of its own), so the line says
/// `Waiting`, not `Running`. None when nothing runs.
pub fn present(tasks: &[BackgroundTask], waiting: bool) -> Option<Presentation> {
    let mut ordered: Vec<&BackgroundTask> = tasks.iter().collect();
    ordered.sort_by_key(|task| task.kind);
    if ordered.is_empty() {
        return None;
    }
    let icon = if ordered.iter().all(|task| task.kind == WorkKind::Command) {
        icons::TERMINAL
    } else {
        icons::CIRCLE_DASHED
    };
    let verb = if waiting { "Waiting" } else { "Running" };
    if let [only] = ordered[..] {
        let label = only.label.trim();
        let title = match (label.is_empty(), waiting) {
            (false, _) => format!("{verb} \u{b7} {label}"),
            (true, true) => format!("Waiting on a {}", only.kind.noun(1)),
            (true, false) => format!("Running a {}", only.kind.noun(1)),
        };
        return Some(Presentation {
            icon,
            title,
            description: activity(only).map(str::to_owned),
        });
    }
    let mut counts: Vec<(WorkKind, usize)> = Vec::new();
    for task in &ordered {
        match counts.last_mut() {
            Some((kind, count)) if *kind == task.kind => *count += 1,
            _ => counts.push((task.kind, 1)),
        }
    }
    let parts: Vec<String> = counts
        .iter()
        .map(|(kind, count)| format!("{count} {}", kind.noun(*count)))
        .collect();
    let joined = match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => parts.join(""),
    };
    let on = if waiting { " on" } else { "" };
    let labels: Vec<&str> = ordered
        .iter()
        .map(|task| task.label.trim())
        .filter(|label| !label.is_empty())
        .collect();
    let busy = ordered
        .iter()
        .find_map(|task| activity(task).map(|doing| format!("{}: {doing}", task.label.trim())));
    Some(Presentation {
        icon,
        title: format!("{verb}{on} {joined}"),
        description: busy.or_else(|| (!labels.is_empty()).then(|| labels.join(", "))),
    })
}

/// What `task` says it is doing, on one line.
fn activity(task: &BackgroundTask) -> Option<&str> {
    task.activity.as_deref().map(str::trim).filter(|doing| !doing.is_empty())
}

/// The background-work line ([`now_line`]), its description in words, over
/// `tree` while it is open.
pub fn background_work_line(
    key: u64,
    presented: Presentation,
    actions: Vec<AnyElement>,
    tree: Option<AnyElement>,
) -> impl IntoElement {
    let Presentation {
        icon,
        title,
        description,
    } = presented;
    now_line(
        "background-work",
        key,
        NowLine {
            icon,
            needs_you: false,
            title,
            description: description.map(|description| {
                div()
                    .debug_selector(|| "background-work-detail".into())
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(description))
                    .into_any_element()
            }),
        },
        actions,
        tree,
    )
}

/// What a press on a branch does.
pub type BranchPress = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One piece of work in the tree under the line.
pub struct Branch {
    /// Names the branch apart from the others.
    pub handle: String,
    pub title: SharedString,
    /// What it is doing now, after its title.
    pub activity: Option<SharedString>,
    /// How it stands: its clock where Ferrite knows when it started.
    pub launched: Option<Instant>,
    pub waiting: bool,
    /// A subagent's: its chat opens.
    pub press: Option<BranchPress>,
    /// What stands under the title.
    pub body: Option<AnyElement>,
}

/// The line's work under it (T3's `BackgroundWorkDetails`): a branch each,
/// joined to the line's icon by a spine and rounded elbows, scrolling in
/// itself past `STEP_LIST_MAX_H`.
pub fn background_tree(
    key: u64,
    scroll: &ScrollHandle,
    branches: Vec<Branch>,
    cx: &App,
) -> AnyElement {
    let last = branches.len().saturating_sub(1);
    let tree = div()
        .id(("background-tree", key))
        .debug_selector(|| "background-tree".into())
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .mb(px(theme::S4))
        .max_h(px(theme::STEP_LIST_MAX_H))
        .overflow_y_scroll()
        .track_scroll(scroll)
        .on_scroll_wheel({
            let scroll = scroll.clone();
            move |_, _, cx| {
                if scroll.max_offset().y > px(0.) {
                    cx.stop_propagation();
                }
            }
        })
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .text_color(rgb(TEXT_2))
        .children(
            branches
                .into_iter()
                .enumerate()
                .map(|(at, branch)| branch_row(branch, at == last, cx)),
        );
    motion::fade_in(("background-tree-in", key), tree, motion::LINE_IN, 1.0).into_any_element()
}

fn branch_row(branch: Branch, last: bool, cx: &App) -> Div {
    let Branch {
        handle,
        title,
        activity,
        launched,
        waiting,
        press,
        body,
    } = branch;
    let elbow_h = theme::CTL_XS / 2.;
    let connector = div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(theme::S2 + theme::ICON / 2.))
        .w(px(theme::S4))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(elbow_h))
                .border_l_1()
                .border_b_1()
                .rounded_bl(px(theme::R_CTL))
                .border_color(theme::LINE_2),
        )
        .children((!last).then(|| {
            // From where the elbow turns off, so the two never overlap.
            div()
                .absolute()
                .top(px(elbow_h - theme::R_CTL))
                .bottom_0()
                .left_0()
                .w(px(theme::HAIRLINE_W))
                .bg(theme::LINE_2)
        }));
    let status = match launched {
        Some(launched) => super::background_clock(launched).text_color(rgb(TEXT_3)),
        None => div()
            .flex_shrink_0()
            .text_color(rgb(TEXT_3))
            .child(if waiting { "Waiting" } else { "Running" }),
    };
    let words = div()
        .flex()
        .w_full()
        .min_w_0()
        .items_baseline()
        .gap(px(theme::S3))
        // Over the button's own size.
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .child(div().min_w_0().truncate().child(title))
        .children(activity.map(|activity| {
            div()
                .min_w_0()
                .truncate()
                .opacity(theme::QUIET_OPACITY)
                .child(activity)
        }))
        .child(status.ml_auto());
    let head = match press {
        Some(press) => {
            let selector = format!("background-tree-open-{handle}");
            components::faded_button(
                SharedString::from(selector.clone()),
                theme::TRANSPARENT.into(),
                theme::HOVER.into(),
                theme::HOVER.into(),
                rgb(TEXT_2).into(),
                cx,
            )
            .debug_selector(move || selector)
            .tip("Open agent")
            .on_click(press)
            .w_full()
            .h(px(theme::CTL_XS))
            .px(px(theme::S3))
            .rounded(px(theme::R_CTL))
            .font_weight(theme::W_BODY)
            .child(words)
            .into_any_element()
        }
        None => div()
            .flex()
            .items_center()
            .h(px(theme::CTL_XS))
            .px(px(theme::S3))
            .child(words)
            .into_any_element(),
    };
    div()
        .debug_selector(move || format!("background-tree-{handle}"))
        .relative()
        .flex_shrink_0()
        .w_full()
        .min_w_0()
        .pl(px(theme::S2 + theme::ICON + theme::S2))
        .child(connector)
        .child(head)
        .children(body.map(|body| {
            div()
                .min_w_0()
                .px(px(theme::S3))
                .pt(px(theme::S1))
                .pb(px(theme::S3))
                .child(body)
        }))
}

/// What one line at the transcript's foot says (T3's `ThreadNowItem`).
pub struct NowLine {
    pub icon: &'static str,
    /// It needs the operator: its icon wears the info ink, as T3 inks the
    /// only line at the timeline's end that needs you.
    pub needs_you: bool,
    pub title: String,
    pub description: Option<AnyElement>,
}

/// One line (T3's `ThreadNowLine`): icon, title and description in 12px
/// muted words that give way to the actions at the right (so `Stop` stays
/// reachable), the title only once the description has, fading in over `motion::LINE_IN`, named `{name}-line`.
/// `actions` are inline buttons or a clock, at the line's end so that they
/// hold still while its words change; `details` stand right under it.
pub fn now_line(
    name: &'static str,
    key: u64,
    line: NowLine,
    actions: Vec<AnyElement>,
    details: Option<AnyElement>,
) -> impl IntoElement {
    let NowLine {
        icon,
        needs_you,
        title,
        description,
    } = line;
    let icon_ink = if needs_you { theme::STEEL } else { TEXT_2 };
    let line = div()
        .debug_selector(move || format!("{name}-line"))
        .flex()
        .flex_shrink_0()
        .items_baseline()
        .gap(px(theme::S3))
        .w_full()
        .min_w_0()
        .px(px(theme::S2))
        .pb(px(if details.is_some() { theme::S1 } else { theme::S4 }))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .whitespace_nowrap()
        .text_color(rgb(TEXT_2))
        .child(
            div()
                .flex_shrink_0()
                .self_center()
                .child(icons::icon(icon, theme::ICON, icon_ink)),
        )
        .child(
            div()
                .flex()
                .min_w_0()
                .gap(px(theme::S2))
                .child(
                    div()
                        .debug_selector(move || format!("{name}-title"))
                        .flex_shrink_0()
                        .max_w_full()
                        .truncate()
                        .child(SharedString::from(title)),
                )
                .children(description.map(|description| {
                    div()
                        .flex()
                        .min_w_0()
                        .overflow_x_hidden()
                        .opacity(theme::QUIET_OPACITY)
                        .child(description)
                })),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_baseline()
                .gap(px(theme::S4))
                .ml_auto()
                .pl(px(theme::S3))
                .children(actions),
        );
    let line = motion::fade_in(
        ElementId::Name(SharedString::from(format!("{name}-line-{key}"))),
        line,
        motion::LINE_IN,
        1.0,
    );
    div().flex().flex_col().w_full().min_w_0().child(line).children(details)
}

/// An inline action through the shared press (ADR 0044, T3's
/// `InlineButton`): `inline_button`'s words in `ink` on a clear ground,
/// underlined under the pointer, one line of the thread-state line tall
/// (a kit button keeps its own height otherwise). The caller wires the
/// press.
pub fn inline_action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    ink: u32,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    let clear: gpui::Hsla = gpui::rgba(0).into();
    ferrite_ui::components::faded_button(id, clear, clear, clear, rgb(ink).into(), cx)
        .h(px(theme::LH_SM))
        .p_0()
        .child(
            div()
                .text_size(px(theme::T_SM))
                .line_height(px(theme::LH_SM))
                .font_weight(theme::W_LABEL)
                .text_color(rgb(ink))
                .hover(|style| style.underline())
                .child(label.into()),
        )
}

/// An inline action on a thread-state line (`Details`, `Stop`): medium
/// weight, foreground, underlined under the pointer. The caller wires the
/// press.
pub fn inline_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .font_weight(theme::W_LABEL)
        .text_color(rgb(TEXT))
        .hover(|style| style.underline())
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(kind: WorkKind, label: &str) -> BackgroundTask {
        BackgroundTask {
            kind,
            label: label.into(),
            launched: None,
            activity: None,
        }
    }

    #[test]
    fn several_tasks_are_counted_by_kind_subagents_first() {
        let tasks = [
            task(WorkKind::Command, "cargo test"),
            task(WorkKind::Subagent, "Review"),
            task(WorkKind::Subagent, "Explore"),
        ];
        let waiting = present(&tasks, true).unwrap();
        assert_eq!(waiting.title, "Waiting on 2 subagents and 1 command");
        assert_eq!(waiting.description.as_deref(), Some("Review, Explore, cargo test"));
        assert_eq!(waiting.icon, icons::CIRCLE_DASHED);
        let commands = [
            task(WorkKind::Command, "a"),
            task(WorkKind::Command, "b"),
        ];
        assert_eq!(present(&commands, false).unwrap().title, "Running 2 commands");
    }

    /// T3's count by kind, a Delegate under Ferrite's noun, after subagents.
    #[test]
    fn delegates_are_counted_as_delegates_beside_subagents() {
        let mixed = [
            task(WorkKind::Delegate, "Ping on pc"),
            task(WorkKind::Subagent, "Review"),
            task(WorkKind::Delegate, "Long ping on pc"),
        ];
        let line = present(&mixed, true).unwrap();
        assert_eq!(line.title, "Waiting on 1 subagent and 2 delegates");
        assert_eq!(line.description.as_deref(), Some("Review, Ping on pc, Long ping on pc"));
        assert_eq!(
            present(&[task(WorkKind::Delegate, " ")], true).unwrap().title,
            "Waiting on a delegate"
        );
    }

    #[test]
    fn one_named_task_reads_waiting_dot_label_and_an_unnamed_one_its_kind() {
        let named = [task(WorkKind::Command, "npm run dev")];
        let presented = present(&named, true).unwrap();
        assert_eq!(presented.title, "Waiting \u{b7} npm run dev");
        assert_eq!(presented.icon, icons::TERMINAL);
        assert_eq!(presented.description, None);
        assert_eq!(
            present(&[task(WorkKind::Subagent, " ")], true).unwrap().title,
            "Waiting on a subagent"
        );
        assert_eq!(
            present(&[task(WorkKind::Subagent, "")], false).unwrap().title,
            "Running a subagent"
        );
        assert_eq!(present(&[], true), None);
    }

    /// T3's description: a lone task's activity (a subagent's progress);
    /// of several, the first with an activity as `label: activity`, else
    /// the labels.
    #[test]
    fn the_description_is_what_the_work_is_doing() {
        let mut agent = task(WorkKind::Subagent, "Run sleep command");
        agent.activity = Some("Running python".into());
        let alone = present(std::slice::from_ref(&agent), true).unwrap();
        assert_eq!(alone.title, "Waiting \u{b7} Run sleep command");
        assert_eq!(alone.description.as_deref(), Some("Running python"));
        let several = present(&[task(WorkKind::Command, "cargo test"), agent], true).unwrap();
        assert_eq!(
            several.description.as_deref(),
            Some("Run sleep command: Running python")
        );
    }

    /// A line whose description is links, as the Delegates one's is.
    struct Line(&'static str);

    impl Render for Line {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let names = div().flex().min_w_0().children((0..3).map(|at| {
                div().flex().whitespace_nowrap().child(inline_action(
                    ("name", at as usize),
                    "A delegate with a long title of its own",
                    TEXT_2,
                    cx,
                ))
            }));
            let action = div().debug_selector(|| "action".into()).child("Open approval");
            let line = NowLine {
                icon: icons::CIRCLE_DASHED,
                needs_you: true,
                title: self.0.into(),
                description: Some(names.into_any_element()),
            };
            now_line("test", 1, line, vec![action.into_any_element()], None)
        }
    }

    /// The description gives way before the title does, and both before the
    /// action.
    #[gpui::test]
    fn the_title_is_cut_only_when_it_alone_does_not_fit(cx: &mut gpui::TestAppContext) {
        cx.update(gpui::component::init);
        for (title, cut) in [
            ("3 delegates need your approval", false),
            ("Many delegates on many machines need your approval before they can go on", true),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| Line(title));
            cx.simulate_resize(gpui::size(px(400.), px(200.)));
            let drawn = cx.update(|window, _| window.debug_text("test-title")).unwrap();
            assert_eq!(drawn[0].ends_with('\u{2026}'), cut, "{drawn:?}");
            let (title, action) = (cx.debug_bounds("test-title").unwrap(), cx.debug_bounds("action").unwrap());
            assert!(title.right() <= action.left() && action.right() <= px(400.));
        }
    }
}
