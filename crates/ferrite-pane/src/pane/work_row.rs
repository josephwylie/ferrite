//! The step row (the prototype's `.srow`), the one anatomy every call,
//! thought, notice and group summary in a turn's work is drawn on: its
//! kind's icon, a one-line label, a tail, the time under the pointer, and a
//! chevron when it opens.

use super::*;
use ferrite_core::transcript::tools::ToolIcon;
use gpui::component::button::ButtonVariants as _;

/// The group a step row hovers as: its time shows, and a row that opens
/// goes `TEXT`, while the pointer is on it.
pub(crate) const WORK_ROW: &str = "work-row";

/// A step row's icon for `icon`.
pub(crate) fn glyph(icon: ToolIcon) -> &'static str {
    match icon {
        ToolIcon::Terminal => icons::TERMINAL,
        ToolIcon::SquarePen | ToolIcon::Eye => icons::FILE,
        ToolIcon::Search => icons::SEARCH,
        ToolIcon::Globe => icons::GLOBE,
        ToolIcon::Brain => icons::BRAIN,
        ToolIcon::Hammer => icons::HAMMER,
        ToolIcon::Wrench => icons::WRENCH,
        ToolIcon::Bot => icons::BOT,
        ToolIcon::Zap => icons::ZAP,
        ToolIcon::MessageCircle => icons::MESSAGE_CIRCLE,
        ToolIcon::ListTodo => icons::LIST_TODO,
        ToolIcon::PullRequest => icons::GIT_PULL_REQUEST,
        ToolIcon::App => icons::FERRITE_MONO,
        ToolIcon::Browser => icons::APP_WINDOW,
        ToolIcon::Alert => icons::CIRCLE_ALERT,
        ToolIcon::Check => icons::CHECK,
    }
}

/// The icon a group's summary wears: the kind its summary names first
/// (`text::group_lead`: `Ran 4 commands and changed 9 files` wears the
/// terminal), a brain for thoughts alone.
pub(crate) fn group_icon(members: &[Block]) -> ToolIcon {
    text::group_lead(members).map_or(ToolIcon::Brain, |lead| {
        ferrite_core::transcript::tools::policy(&lead.name).icon
    })
}

/// What a press on a row does, built by the transcript, and the tip the
/// row shows.
pub(crate) struct StepPress {
    act: Box<dyn Fn(&mut gpui::Window, &mut gpui::App)>,
    tip: Option<SharedString>,
    #[cfg(any(test, feature = "test-support"))]
    drawn: Option<Box<dyn Fn(gpui::Bounds<gpui::Pixels>)>>,
}

impl StepPress {
    pub(crate) fn new(act: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static) -> Self {
        Self {
            act: Box::new(act),
            tip: None,
            #[cfg(any(test, feature = "test-support"))]
            drawn: None,
        }
    }

    pub(crate) fn tip(self, tip: impl Into<SharedString>) -> Self {
        Self {
            tip: Some(tip.into()),
            ..self
        }
    }

    /// Told where the row was laid out, for a test to press it.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn drawn(self, drawn: impl Fn(gpui::Bounds<gpui::Pixels>) + 'static) -> Self {
        Self {
            drawn: Some(Box::new(drawn)),
            ..self
        }
    }
}

/// A row's control: its press, and the focus it holds while the keyboard's
/// walk is on it.
#[derive(Default)]
pub(crate) struct StepControl {
    pub press: Option<StepPress>,
    pub targeted: Option<FocusHandle>,
}

/// What stands where a step row's icon would: `mark` centred in a slot
/// `width` wide (`ICON_SM`, the icon's own; `ICON` for an agent's).
pub(crate) fn mark_slot(width: f32, mark: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(width))
        .child(mark)
}

/// What stands where a step row's icon would, drawn over the row rather
/// than held by its press (`step_row`): an agent's standing, the live
/// row's working orbs.
pub(crate) struct StepMark {
    width: f32,
    slot: Div,
}

impl StepMark {
    /// `mark` in its slot (`mark_slot`).
    pub(crate) fn new(width: f32, mark: impl IntoElement) -> Self {
        Self {
            width,
            slot: mark_slot(width, mark),
        }
    }

    pub(crate) fn named(self, selector: &'static str) -> Self {
        Self {
            slot: self.slot.debug_selector(move || selector.into()),
            ..self
        }
    }
}

/// A working step's mark: the app's one running glyph
/// (`components::working_mark`), its orbs `LIVE_MARK` wide in `TEXT`.
pub(crate) fn working_orbs() -> AnyElement {
    components::working_mark(theme::LIVE_MARK, TEXT)
}

/// The selector the face of the row the keyboard's walk is on carries.
pub(crate) const KEYBOARD_TARGET: &str = "tool-disclosure-keyboard-target";

/// A row of the transcript's work (`id`, named `selector`) holding `face`.
/// With a press the row is the shared button, clear at rest and under the
/// pointer and taking no press face, and the whole of it is the press: it
/// clears the window's selection and acts. While the keyboard's walk is on
/// it, its face wears `SEL` and is named `KEYBOARD_TARGET`, and the row
/// holds the walk's focus and its keys (`ToolDisclosure`), shown by that
/// face and no ring. A `mark` stands at the face's start, `S4` before what
/// follows, drawn over the row: the button clips what it holds, and a
/// working mark's halo reaches past its box.
pub(crate) fn step_row<F>(
    id: SharedString,
    selector: SharedString,
    control: StepControl,
    mark: Option<StepMark>,
    face: F,
    cx: &gpui::App,
) -> AnyElement
where
    F: Styled + InteractiveElement + ParentElement + IntoElement + 'static,
{
    let StepControl { press, targeted } = control;
    let face = face
        .when_some(mark.as_ref(), |face, mark| face.pl(px(mark.width + theme::S4)))
        .when(targeted.is_some(), |face| {
            face.bg(theme::SEL)
                .rounded(px(theme::R_CTL))
                .debug_selector(|| KEYBOARD_TARGET.into())
        });
    let row = pressed(id, selector, press, targeted, face, cx);
    let Some(mark) = mark else {
        return row;
    };
    div()
        .relative()
        .flex_shrink_0()
        .min_w_0()
        .max_w_full()
        .child(row)
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .flex()
                .items_center()
                .child(mark.slot),
        )
        .into_any_element()
}

/// `face` held by the row's `press`, or by a plain box with none.
fn pressed<F>(
    id: SharedString,
    selector: SharedString,
    press: Option<StepPress>,
    targeted: Option<FocusHandle>,
    face: F,
    cx: &gpui::App,
) -> AnyElement
where
    F: IntoElement + 'static,
{
    let Some(press) = press else {
        let row = div()
            .id(id)
            .debug_selector(move || selector.to_string())
            .min_w_0()
            .max_w_full();
        return held(row, targeted).child(face).into_any_element();
    };
    let act = press.act;
    let clear = gpui::Hsla::from(theme::TRANSPARENT);
    let row = components::button(id)
        .custom(ferrite_ui::pointer::button_variant(clear, rgb(TEXT_2).into(), clear, cx))
        .focus_visible(|style| style)
        .debug_selector(move || selector.to_string())
        .min_w_0()
        .max_w_full()
        .h_auto()
        .p_0()
        .when_some(press.tip, |row, tip| row.tip(tip))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            gpui::base::TextSelection::clear(window, cx);
            act(window, cx);
        });
    #[cfg(any(test, feature = "test-support"))]
    let row = match press.drawn {
        Some(drawn) => components::on_bounds(row, move |bounds, _, _| drawn(bounds)),
        None => row,
    };
    held(row, targeted).child(face).into_any_element()
}

/// `row` holding the keyboard walk's focus and its keys while it is on it.
fn held<E: InteractiveElement>(row: E, targeted: Option<FocusHandle>) -> E {
    match targeted {
        Some(focus) => row.track_focus(&focus).key_context("ToolDisclosure"),
        None => row,
    }
}

/// One step row's face.
pub(crate) struct WorkRow {
    /// The row's element id and selector.
    pub key: SharedString,
    pub icon: ToolIcon,
    /// Drawn where the icon stands, instead of it (an agent's standing).
    pub mark: Option<StepMark>,
    /// A failed call: its icon in `DANGER`.
    pub failed: bool,
    /// A failure the row reports (an error notice): the alert in
    /// `DANGER`, its words medium, its time always shown.
    pub error: bool,
    pub label: AnyElement,
    /// What follows the label: an edit's `+14 −31`.
    pub tail: Option<AnyElement>,
    /// When the work began (`Block::at`); `None` shows no time.
    pub at: Option<String>,
    /// A row that opens: its chevron, turned a quarter when open.
    pub open: Option<bool>,
    /// The row's press, the whole row, and the keyboard walk's focus.
    pub control: StepControl,
    /// A link of its own after the chevron (a background call's `View live
    /// output`), pressed itself.
    pub link: Option<AnyElement>,
}

/// A step row: `CTL_SM` tall, `S4` between its `ICON_SM` icon, its label
/// (one line cut with `…`) and its tail, in `TEXT_2`; a row that opens goes
/// `TEXT` under the pointer. The whole row is its control (`step_row`).
/// The caller adds its body under it.
pub(crate) fn work_row(row: WorkRow, cx: &gpui::App) -> AnyElement {
    let WorkRow {
        key,
        icon,
        mark,
        failed,
        error,
        label,
        tail,
        at,
        open,
        control,
        link,
    } = row;
    let opens = open.is_some();
    let icon = mark.is_none().then(|| {
        icons::icon(glyph(if error { ToolIcon::Alert } else { icon }), theme::ICON_SM, TEXT_2)
            .debug_selector(|| "work-row-icon".into())
            .flex_shrink_0()
            .when(error || failed, |icon| icon.text_color(rgb(DANGER)))
            .when(opens && !error && !failed, |icon| {
                icon.group_hover(WORK_ROW, |style| style.text_color(rgb(TEXT)))
            })
    });
    let face = div()
        .group(WORK_ROW)
        .flex()
        .items_center()
        .gap(px(theme::S4))
        .w_full()
        .min_w_0()
        .min_h(px(theme::CTL_SM))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_TX))
        .text_color(rgb(TEXT_2))
        .when(opens, |face| face.hover(|style| style.text_color(rgb(TEXT))))
        .when(error, |face| face.font_weight(theme::W_LABEL))
        .children(icon)
        .child(
            div()
                .debug_selector(|| "work-row-label".into())
                .flex()
                .items_center()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(label),
        )
        .children(tail.map(|tail| {
            components::tabular(div().flex_shrink_0().text_size(px(theme::T_SM)).child(tail))
        }))
        .children(at.as_deref().and_then(|at| hover_time(&key, at, error)))
        .children(open.map(|open| chevron(&key, open)))
        .children(link);
    step_row(key.clone(), key, control, mark, face, cx)
}

/// A step row's time (T3's `TimelineRowTimestamp`): `T_SM` tabular in
/// `TEXT_3`, `clock::day_aware_label`, its tooltip the full day. It keeps
/// its room at rest, unseen, so a tail stands clear of it and nothing moves
/// when the pointer shows it (the prototype's `.at`). `always`: it is seen
/// at rest too (an error's).
pub(crate) fn hover_time(key: &SharedString, at: &str, always: bool) -> Option<AnyElement> {
    let at = ferrite_core::clock::parse_local(at)?;
    let label = ferrite_core::clock::day_aware_label(at, ferrite_core::clock::now());
    let tooltip = ferrite_core::clock::day_aware_tooltip(at);
    let time = components::tabular(
        div()
            .id(SharedString::from(format!("{key}-time")))
            .debug_selector(|| "work-row-time".into())
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_size(px(theme::T_SM))
            .text_color(rgb(TEXT_3))
            .tooltip(ferrite_ui::menu::tooltip(tooltip))
            .child(SharedString::from(label)),
    );
    Some(
        time.when(!always, |time| {
            time.invisible().group_hover(WORK_ROW, |style| style.visible())
        })
        .into_any_element(),
    )
}

/// A step row's chevron: `ICON_SM` in `TEXT_3` (`TEXT` under the pointer),
/// turned a quarter over `MOTION_CHEVRON` when open.
fn chevron(key: &SharedString, open: bool) -> AnyElement {
    div()
        .debug_selector(|| "work-row-chevron".into())
        .flex()
        .flex_shrink_0()
        .child(ferrite_ui::motion::settled(
            SharedString::from(format!("{key}-chevron")),
            open,
            ferrite_ui::motion::CHEVRON,
            |turn| {
                components::chevron_at(turn, theme::ICON_SM, TEXT_3)
                    .group_hover(WORK_ROW, |style| style.text_color(rgb(TEXT)))
            },
        ))
        .into_any_element()
}
