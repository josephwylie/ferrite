//! A turn's steps: a call's work row, a group of calls and the
//! disclosure that opens either.

use super::*;
use super::block::{content_row, RowCx, ToolCx};
use super::turn_end::separators;

/// Tool rows with something to disclose — output, a structured result, an
/// input, or a diff — in exactly the window the Pane draws. Disclosure cycling,
/// focus validation, and controls all consume this one eligibility rule so
/// an invisible row can never remain keyboard-addressable.
pub fn tool_has_details(tool: &ToolBlock) -> bool {
    tool.output.is_some()
        || tool.structured_preview.is_some()
        || !tool.summary.is_empty()
        || !tool.diffs.is_empty()
}

/// Whether a call's argument is a file path (`Read crates/x.rs`): a path
/// target.
pub(crate) fn argument_is_path(tool: &ToolBlock) -> bool {
    named_file(tool).is_some_and(|(_, more)| more.is_empty())
}

/// The path a call on files names, as either platform spells it, and what
/// follows it: the ` +2` of a patch on more files, else nothing.
pub(crate) fn named_file(tool: &ToolBlock) -> Option<(&str, &str)> {
    use ferrite_core::attachment_transfer::{file_name_any, has_any_root};
    use ferrite_core::transcript::tools::{self, ToolKind};
    let file_tool = matches!(
        tools::policy(&tool.name).kind,
        ToolKind::Read | ToolKind::Edit | ToolKind::Write
    );
    if tool.summary.is_empty()
        || tool.title.is_some()
        || tools::is_command_run(&tool.name)
        || !(file_tool || !tool.diffs.is_empty())
    {
        return None;
    }
    let summary = tool.summary.as_str();
    let (path, more) = match summary.rsplit_once(" +") {
        Some((path, count)) if count.parse::<usize>().is_ok() => summary.split_at(path.len()),
        _ => (summary, ""),
    };
    // Words with a space in them are a path only where they read as one.
    let spaced = |path: &str| {
        !path.contains(['\n', '\r'])
            && (has_any_root(std::path::Path::new(path))
                || file_name_any(std::path::Path::new(path))
                    .and_then(|name| name.rsplit_once('.'))
                    .is_some_and(|(_, extension)| !extension.contains(char::is_whitespace)))
    };
    (!path.contains(char::is_whitespace) || spaced(path)).then_some((path, more))
}

/// An activity row's line (a visual's call, a turn's stamp): plain words a
/// step under the prose (`Grid::activity`) in `TEXT_2` on the row's own
/// line, from the column's edge.
pub(crate) fn activity_line(grid: Grid, words: Div) -> Div {
    let small = grid.activity();
    div()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .h(px(grid.line))
        .relative()
        .text_size(px(small.size))
        .text_color(rgb(TEXT_2))
        .child(words.flex().items_center().min_w_0())
}

/// One line of words cut at its box's edge as CSS's `text-overflow:
/// ellipsis` cuts it: `content` lays out at its own width on a `line`-tall
/// box; wider than the box, it is clipped and `…` (in `ink`) stands at the
/// edge. What the content holds — what a selection copies — is never cut.
pub(crate) fn edge_cut(line: f32, ink: u32, content: impl IntoElement) -> EdgeCut {
    let natural: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>> =
        std::rc::Rc::default();
    let measured = natural.clone();
    let content = components::on_bounds(
        div().relative().flex_shrink_0().child(content),
        move |bounds, _, _| measured.set(Some(bounds)),
    );
    EdgeCut {
        child: Some(
            div()
                .flex()
                .items_center()
                .w_full()
                .min_w_0()
                .h(px(line))
                .overflow_hidden()
                .child(content)
                .into_any_element(),
        ),
        natural,
        ink: rgb(ink).into(),
    }
}

/// See [`edge_cut`].
pub(crate) struct EdgeCut {
    child: Option<AnyElement>,
    natural: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    ink: gpui::Hsla,
}

impl IntoElement for EdgeCut {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for EdgeCut {
    type RequestLayoutState = gpui::LayoutId;
    type PrepaintState = gpui::Bounds<gpui::Pixels>;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, gpui::LayoutId) {
        let child = self.child.get_or_insert_with(|| div().into_any_element());
        let layout_id = child.request_layout(window, cx);
        (layout_id, layout_id)
    }

    /// The box's unrounded bounds: the content's are measured unrounded too.
    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        layout_id: &mut gpui::LayoutId,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> gpui::Bounds<gpui::Pixels> {
        let bounds = window.unsnapped_layout_bounds(*layout_id);
        if let Some(child) = self.child.as_mut() {
            child.prepaint(window, cx);
        }
        bounds
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut gpui::LayoutId,
        bounds: &mut gpui::Bounds<gpui::Pixels>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        let bounds = *bounds;
        let Some(mut child) = self.child.take() else {
            return;
        };
        let wider = self
            .natural
            .get()
            .is_some_and(|natural| natural.size.width > bounds.size.width + px(0.5));
        if !wider {
            child.paint(window, cx);
            return;
        }
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let line_height = style.line_height_in_pixels(window.rem_size());
        let ellipsis = "\u{2026}";
        let run = gpui::TextRun {
            len: ellipsis.len(),
            font: style.font(),
            color: self.ink,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(ellipsis.into(), size, &[run], None);
        let cut = bounds.right() - line.width;
        let shown = gpui::Bounds::from_corners(bounds.origin, gpui::point(cut, bounds.bottom()));
        window.with_content_mask(Some(gpui::ContentMask { bounds: shown }), |window| {
            child.paint(window, cx)
        });
        let top = bounds.top() + (bounds.size.height - line_height) / 2.;
        let _ = line.paint(
            gpui::point(cut, top),
            line_height,
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}

/// A thought's title, and what opens under it. Summarized thinking opens
/// with its title in bold on a line of its own (`**Nine greys is too
/// many**`), as the prototype's thoughts are titled: that titles the row,
/// the rest is its body. A thought without one is all body.
pub(super) fn thought_parts(thought: &str) -> (Option<&str>, &str) {
    let thought = thought.trim();
    let (first, rest) = thought.split_once('\n').unwrap_or((thought, ""));
    match first.trim().strip_prefix("**").and_then(|title| title.strip_suffix("**")) {
        Some(title) if !title.is_empty() && !title.contains("**") => (Some(title), rest.trim()),
        _ => (None, thought),
    }
}

/// A thought's row label: its title, shut or open; untitled, the thought
/// on one line shut and, open, `Thinking` while it is still being thought
/// (`live`), else `Thought` (T3's).
pub(super) fn thought_label(thought: &str, expanded: bool, live: bool) -> SharedString {
    match (thought_parts(thought).0, expanded, live) {
        (Some(title), _, _) => title.to_owned().into(),
        (None, false, _) => ferrite_core::progress::one_line(thought, usize::MAX).into(),
        (None, true, true) => "Thinking".into(),
        (None, true, false) => "Thought".into(),
    }
}

/// A line under an activity row, in its words (a visual's caption, a
/// decision record, why a page is missing): a step under the prose in
/// `TEXT_2`.
pub(crate) fn activity_note(grid: Grid) -> Div {
    content_row()
        .text_size(px(grid.activity().size))
        .text_color(rgb(TEXT_2))
}

/// A tool call as its step row (`work_row`): its kind's icon
/// (`tools::policy`, in `DANGER` when it failed), its label in the app's
/// words (`text::call_pieces`: a command's text, an edit's file name,
/// `Read x.rs`), an edit's `+14 −31`, its time under the pointer, and its
/// chevron when it opens. No `Failed` word: what came of a call is in its
/// open body. Under it while it runs: a suite's bar.
///
/// Open, a call shows its body (`call_body`) under its label
/// (`step_body`): its input, a failed command's `Exit code N`, what it
/// printed as plain mono, then its diffs. Opening and shutting snap. The
/// whole row is its control (`work_row::step_row`).
pub(crate) fn render_tool(
    block: BlockId,
    tool: &ToolBlock,
    row_cx: &RowCx,
    state: ToolCx,
    cx: &gpui::App,
) -> AnyElement {
    let grid = row_cx.grid();
    let selection = row_cx.selection;
    let ToolCx {
        expanded,
        control,
        link,
        at,
    } = state;
    let open = control.press.is_some().then_some(expanded);
    let run = |markdown: String| {
        selection
            .markdown(block, markdown)
            .ink(TEXT_2)
            .activity()
    };
    // One run on one line at its own width, cut with `…` at the row's
    // edge; a call on a file has its path in a run of its own after the
    // verb, which is chrome.
    let cut = |markdown: String| {
        div()
            .debug_selector(|| "tool-call".into())
            .flex_shrink(1.)
            .min_w_0()
            .child(edge_cut(theme::LH_TX, TEXT_2, run(markdown)))
    };
    let label = match text::call_pieces(tool, row_cx.names) {
        text::CallPieces::Whole(call) => div().flex().min_w_0().child(cut(call)),
        text::CallPieces::File { verb, path } => div()
            .flex()
            .items_center()
            .min_w_0()
            .child(div().flex_shrink_0().whitespace_nowrap().child(verb))
            .child(cut(path)),
    };
    let tail = (!tool.diffs.is_empty()).then(|| {
        let (added, removed) = tool
            .diffs
            .iter()
            .fold((0, 0), |(added, removed), diff| (added + diff.added, removed + diff.removed));
        super::trail_diff_stat(added, removed).into_any_element()
    });
    let row = work_row::work_row(work_row::WorkRow {
        key: SharedString::from(format!("tool-row-{}", tool.call)),
        icon: ferrite_core::transcript::tools::policy(&tool.name).icon,
        mark: None,
        failed: text::call_failed(tool),
        error: false,
        label: label.into_any_element(),
        tail,
        at,
        open,
        control,
        link,
    }, cx);
    let mut card = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .child(row);
    if let Some(progress) = tool.progress.filter(|_| tool.state == ToolState::Running) {
        card = card.child(running_tests(&tool.call, progress, grid));
    }
    if let Some(path) = shown_image(tool) {
        // The picture the call read, under its row whether the row is open
        // or shut (Claude's), the prototype's `.thumb.big` card; a click
        // opens it in the lightbox.
        let gallery: std::sync::Arc<[std::path::PathBuf]> = [path.clone()].into();
        let picture = read_image(block, &path, &gallery, row_cx.preview);
        card = card.child(step_body().flex().child(picture));
    }
    if expanded {
        if let Some(body) = call_body(block, tool, grid, selection) {
            card = card.child(step_body().child(body));
        }
        for each in &tool.diffs {
            card = card.child(step_body().child(step_diff(selection, block, each, grid)));
        }
    }
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .child(card)
        .into_any_element()
}

/// Where an open step's body stands (the prototype's `.sbody .out`):
/// under its label, `STEP_BODY_INDENT` in, `S1` above and `S3` below.
pub(crate) fn step_body() -> Div {
    div()
        .min_w_0()
        .mt(px(theme::S1))
        .mb(px(theme::S3))
        .pl(px(theme::STEP_BODY_INDENT))
}

/// The file a call that read a picture shows: the one its summary names,
/// when it names one whole (the provider's own paths are absolute).
fn shown_image(tool: &ToolBlock) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(&tool.summary);
    (tool.image && path.is_absolute()).then(|| path.to_path_buf())
}

/// A group's disclosure state: its summary's control (`work_row::step_row`),
/// how its members draw — every member while open;
/// while shut, the call still working (`text::group_live`) — and, open,
/// the list's scroll (`GroupList`). Members draw after the summary, so
/// their text registers after its own.
pub(crate) struct GroupCx<'a> {
    pub control: work_row::StepControl,
    pub members: Box<dyn FnOnce() -> Vec<AnyElement> + 'a>,
    /// Open: the list's scroll, and whether a member is opened in it.
    pub list: Option<(&'a GroupList, bool)>,
    /// The transcript's height, for the list's cap (half of it at most).
    pub view_h: f32,
}

/// An open group's list scroll, kept by the transcript per group, so its
/// offset holds across re-projection, scrolling away and thread switches.
#[derive(Default)]
pub(crate) struct GroupList {
    handle: gpui::ScrollHandle,
    /// The content height the last frame laid out, and whether this frame
    /// laid out the same: a list still growing under its cap asks for
    /// another frame (`GroupList::settled`).
    seen_h: std::cell::Cell<f32>,
    steady: std::cell::Cell<bool>,
}

impl GroupList {
    /// Whether the last frame measured the list's content as the one before
    /// did, so its cap needs no further frame.
    pub(crate) fn settled(&self) -> bool {
        self.steady.get()
    }
}

/// A run of work under one summary (`text::group_summary`): its summary a
/// step row (the group's icon, the summary, its time under the pointer, its
/// chevron), and, open, its members as step rows touching in a list (the
/// prototype's `.sbody.list`): `S3` in from the column behind a 1px `LINE`
/// hairline, `STEP_LIST_PAD_L` past it, `S1` above and `S3` below, at most
/// `STEP_LIST_MAX_H` or half the transcript tall (while a member is opened
/// in it, that plus the member's body, never past the transcript's height),
/// scrolling in itself, pinned to its end while it is there. Shut, a
/// working call alone stands under it, so a live suite's bar stays in view.
/// Opening and shutting snap. `leader` is the first of `members`.
pub(crate) fn render_tool_group(
    leader: &Block,
    members: &[Block],
    row_cx: &RowCx,
    state: GroupCx,
    cx: &gpui::App,
) -> AnyElement {
    let GroupCx {
        control,
        members: draw_members,
        list,
        view_h,
    } = state;
    let leader_key = text::group_tools(members)
        .next()
        .map_or_else(|| format!("{:?}", leader.id), |tool| tool.call.clone());
    let summary = text::group_summary(members);
    let label = div()
        .debug_selector(|| "tool-group-summary".into())
        .flex_shrink(1.)
        .min_w_0()
        .child(edge_cut(
            theme::LH_TX,
            TEXT_2,
            row_cx
                .selection
                .line(leader.id, summary.clone(), separators(&summary)),
        ));
    let header = work_row::work_row(work_row::WorkRow {
        key: SharedString::from(format!("tool-group-{leader_key}")),
        icon: work_row::group_icon(members),
        mark: None,
        failed: false,
        error: false,
        label: label.into_any_element(),
        tail: None,
        at: leader.at.clone(),
        open: Some(list.is_some()),
        control,
        link: None,
    }, cx);
    let drawn = draw_members();
    let calls = drawn.len();
    let members = (!drawn.is_empty()).then(|| {
        let rows = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .children(drawn);
        match list {
            None => rows.into_any_element(),
            Some((list, opened)) => group_list(&leader_key, list, opened, view_h, calls, rows),
        }
    });
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .text_color(rgb(TEXT_2))
        .child(header)
        .children(members)
        .into_any_element()
}

/// An open group's rows (the prototype's `.sbody.list`): `S3` in from the
/// column behind a 1px `LINE` hairline, `STEP_LIST_PAD_L` past it, `S1`
/// above and `S3` below.
pub(crate) fn step_list() -> Div {
    div()
        .min_w_0()
        .mt(px(theme::S1))
        .mb(px(theme::S3))
        .ml(px(theme::S3))
        .pl(px(theme::STEP_LIST_PAD_L))
        .border_l_1()
        .border_color(theme::LINE)
}

/// An open group's list (T3's `ExpandedWorkGroupEntries`): its rows behind
/// the hairline in a box that scrolls in itself past its cap, following its
/// end while it is there.
fn group_list(
    key: &str,
    list: &GroupList,
    opened: bool,
    view_h: f32,
    calls: usize,
    rows: Div,
) -> AnyElement {
    let handle = &list.handle;
    let scrolled = -f32::from(handle.offset().y);
    let max = f32::from(handle.max_offset().y);
    if max > 0. && scrolled >= max - 1. {
        handle.scroll_to_bottom();
    }
    let content_h = max + f32::from(handle.bounds().size.height);
    list.steady.set((content_h - list.seen_h.get()).abs() < 0.5);
    list.seen_h.set(content_h);
    let half = if view_h > 0. { view_h / 2. } else { f32::MAX };
    let base = theme::STEP_LIST_MAX_H.min(half);
    let cap = if opened {
        let detail = (content_h - calls as f32 * theme::CTL_SM).max(0.);
        let most = if view_h > 0. { view_h } else { f32::MAX };
        (base + detail).min(most)
    } else {
        base
    };
    step_list()
        .id(SharedString::from(format!("tool-group-list-{key}")))
        .debug_selector(|| "tool-group-members".into())
        .on_scroll_wheel({
            let handle = handle.clone();
            move |_, _, cx| {
                if handle.max_offset().y > px(0.) {
                    cx.stop_propagation();
                }
            }
        })
        .max_h(px(cap))
        .overflow_y_scroll()
        .track_scroll(handle)
        .child(rows)
        .into_any_element()
}

/// An image the agent read, under its step: the prototype's `.thumb.big`
/// card (`attachments::thumbnail`), `READ_SHOT` large, the picture
/// covering it. A click opens it in the lightbox, flying out of the card.
fn read_image(
    block: BlockId,
    path: &std::path::Path,
    gallery: &std::sync::Arc<[std::path::PathBuf]>,
    preview: &crate::preview::Preview,
) -> AnyElement {
    let size = theme::READ_SHOT;
    let host = preview.clone();
    let gallery = gallery.clone();
    let open = path.to_path_buf();
    let rect = std::rc::Rc::new(std::cell::Cell::new(None));
    let measured = rect.clone();
    let card = crate::attachments::remote_thumbnail(
        SharedString::from(format!("read-image-card-{block:?}")),
        path,
        preview,
        size,
    );
    let card = ferrite_ui::components::on_bounds(card, move |bounds, _, _| measured.set(Some(bounds)));
    ferrite_ui::components::button(SharedString::from(format!("read-image-{block:?}")))
        .debug_selector(|| "read-image".into())
        .p_0()
        .w(px(size.0))
        .h(px(size.1))
        .child(card)
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            host.open(open.clone(), None, &gallery, rect.get(), window, cx);
        })
        .into_any_element()
}
#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{size, TestAppContext};

    /// A work row's label as `render_tool` cuts it: an activity run in
    /// `edge_cut`, its words' shaped width beside it.
    struct CutLabel {
        rich: crate::rich::TextCache,
        words: &'static str,
        shaped: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    }

    impl Render for CutLabel {
        fn render(&mut self, window: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
            let size = px(theme::T_MD);
            let style = gpui::TextStyle {
                font_family: theme::FONT_UI.into(),
                font_size: size.into(),
                ..window.text_style()
            };
            let run = style.to_run(self.words.len());
            let shaped = window
                .text_system()
                .shape_line(self.words.into(), size, &[run], None)
                .width;
            self.shaped.set(shaped);
            let markdown = crate::rich::Markdown::new(
                "cut-label",
                text::escape_words(self.words),
                self.rich.clone(),
            )
            .activity();
            div().w_full().flex().text_size(size).child(
                div()
                    .debug_selector(|| "cut-label".into())
                    .flex_shrink(1.)
                    .min_w_0()
                    .child(edge_cut(theme::LH_TX, TEXT_2, markdown)),
            )
        }
    }

    /// A thought's row reads its words shut; open, `Thinking` while it is
    /// still being thought, `Thought` once it has settled.
    #[test]
    fn an_open_thoughts_row_reads_thinking_until_it_settles() {
        assert_eq!(thought_label("weighing it up", false, true).as_ref(), "weighing it up");
        assert_eq!(thought_label("weighing it up", true, true).as_ref(), "Thinking");
        assert_eq!(thought_label("weighing it up", true, false).as_ref(), "Thought");
    }

    /// A thought opening with a bold title line is titled by it, open or
    /// shut, and opens to the rest; bold inside a line titles nothing.
    #[test]
    fn a_titled_thought_reads_its_title_and_opens_to_the_rest() {
        let thought = "**Nine greys is too many**\n\nNine surface greys, four distinct values.";
        assert_eq!(thought_parts(thought), (Some("Nine greys is too many"), "Nine surface greys, four distinct values."));
        assert_eq!(thought_label(thought, false, false).as_ref(), "Nine greys is too many");
        assert_eq!(thought_label(thought, true, true).as_ref(), "Nine greys is too many");
        let inline = "**Nine** greys is too many";
        assert_eq!(thought_parts(inline), (None, inline));
    }

    /// A label that fits draws whole: the box `edge_cut` clips to is as
    /// wide as the words the run paints, so `ls -la` never draws `ls -l`.
    #[gpui::test]
    fn a_work_rows_label_that_fits_keeps_its_last_glyph(cx: &mut TestAppContext) {
        let shaped = std::rc::Rc::new(std::cell::Cell::new(px(0.)));
        let (_, cx) = cx.add_window_view({
            let shaped = shaped.clone();
            move |_, cx| {
                gpui::component::init(cx);
                CutLabel {
                    rich: crate::rich::TextCache::default(),
                    words: "ls -la",
                    shaped,
                }
            }
        });
        cx.simulate_resize(size(px(640.), px(400.)));
        cx.run_until_parked();
        let label = cx.debug_bounds("cut-label").expect("the label");
        assert!(
            label.size.width + px(1.) >= shaped.get(),
            "the box ({:?}) holds the words ({:?})",
            label.size.width,
            shaped.get()
        );
    }
}
