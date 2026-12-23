//! Solo's box Composer: its shelf and queue strip, the placeholder, the
//! footer's chips and the send button.

use super::*;
use ferrite_core::prompt_queue::{Delivery, FollowUp, QueueItem};
use ferrite_ui::glass::{self, Glass};

/// The name a model shows under, from any spelling the wire uses:
/// `claude-sonnet-4-5` → `Sonnet 4.5`, `gpt-5.4-mini` → `GPT-5.4 Mini`.
/// Public because every chip and row must spell a model exactly one way —
/// one grooming, never two; the catalog's own display names win where a
/// Session announced them (see `models::label`).
#[cfg(any(test, feature = "test-support"))]
pub fn model_label(model: &str) -> SharedString {
    SharedString::from(ferrite_core::models::display_name(model))
}

/// The model chip's face (T3's model trigger, Claude's `Opus 5.5 Medium`):
/// what serves the Thread and how hard it thinks.
pub struct ModelChip {
    /// Where its model comes from: its Provider's badge leads, or the
    /// server glyph for a self-hosted one (`Origin::badge`).
    pub origin: ferrite_ui::provider::Origin,
    pub model: SharedString,
    /// The effort in force; `None` for a model that takes none.
    pub effort: Option<SharedString>,
    /// The Session is starting: the name is the provider's default until it
    /// says which model serves, and shimmers as the working line does
    /// (Codex's skeleton chip).
    pub loading: bool,
}

/// The model picker's words, the prototype's model `.pick`: the
/// origin's mark, the model in the picker's ink, cut first in a narrow
/// Pane, then the effort in `TEXT_3`, never cut.
pub fn model_effort_chip(chip: ModelChip) -> Div {
    let ModelChip {
        origin,
        model,
        effort,
        loading,
    } = chip;
    let model = if loading {
        components::shimmer(model, TEXT_2)
    } else {
        model.into_any_element()
    };
    div()
        .flex()
        .flex_shrink(1.)
        .min_w_0()
        .items_center()
        .gap(px(theme::S3))
        .child(origin.badge().debug_selector(|| "model-chip-mark".into()))
        .child(div().min_w_0().truncate().child(model))
        .children(effort.map(|effort| {
            div()
                .flex_shrink_0()
                .text_color(rgb(theme::TEXT_3))
                .child(effort)
        }))
}

/// The permission mode's word, in the picker's ink, cut at its end.
pub fn mode_chip(label: SharedString) -> Div {
    div().min_w_0().truncate().child(label)
}

/// A Composer picker (`components::picker`, the prototype's `.pick`):
/// `face` and a chevron, lit while its menu is `open`. It may narrow past
/// its words, which then cut (`composer_card`). The cockpit gives it its
/// menu.
pub fn toolbar_chip(
    id: impl Into<gpui::ElementId>,
    face: impl IntoElement,
    open: bool,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    components::picker(id, face, open, cx)
}

/// The toolbar's `+` (`components::icon_frame`, the prototype's `.ib`):
/// attaches files, pressed while its menu is `open`. Its press reaches the
/// menu's popover.
pub fn attach_button(open: bool, cx: &gpui::App) -> gpui::component::button::Button {
    components::icon_frame(
        "composer-attach",
        components::IconSize::Standard,
        "Attach files",
        components::IconState::Toggle(open),
        cx,
        |ink| icon(icons::PLUS, theme::ICON, TEXT).text_color(ink).into_any_element(),
    )
    .tip_unless_open(open, "Attach files")
}

/// The Composer's one primary button, the prototype's `.send` (Send,
/// steer, Stop: one button): Send at rest, as the prototype's card always
/// shows it; Stop while a turn runs, Esc's act; Steer while it runs with
/// text on the line, or Queue where Enter queues, Esc still stopping it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary {
    Send,
    Steer,
    Queue,
    Stop,
}

impl Primary {
    pub fn of(running: bool, empty: bool, follow_up: FollowUp) -> Self {
        match (running, empty) {
            (false, _) => Self::Send,
            (true, false) if follow_up.is_steer() => Self::Steer,
            (true, false) => Self::Queue,
            (true, true) => Self::Stop,
        }
    }
}

/// The primary button as `primary` stands (`components::send_button`):
/// Send's arrow, morphing into the steer glyph (`send_glyph`), or Stop's
/// square on the interrupt fill. The tooltip names the key.
pub fn primary_button(
    primary: Primary,
    disabled: bool,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    if primary == Primary::Stop {
        return components::send_button(
            "composer-stop",
            icon(icons::STOP, theme::ICON, components::send_ink(true)),
            true,
            false,
            cx,
        )
        .debug_selector(|| "composer-stop".into())
        .tip_with_key("Interrupt", components::bound_chord("cockpit::Interrupt"));
    }
    let steer = primary == Primary::Steer;
    let locked = primary == Primary::Send && disabled;
    components::send_button(
        "composer-send",
        send_glyph(steer, theme::ICON, components::send_ink(false)),
        false,
        locked,
        cx,
    )
    .debug_selector(|| "composer-send".into())
    .tip_with_key(
        match primary {
            Primary::Steer => "Steer",
            Primary::Queue => "Queue",
            Primary::Send | Primary::Stop => "Send",
        },
        Some(components::spell_chord("enter")),
    )
}

/// The send circle's glyph, morphing between `arrow-up` and the steer
/// glyph when a turn starts or ends under it (`motion::settled`,
/// `FADE_QUICK`): the old glyph fades and shrinks to
/// `MOTION_SEND_GLYPH_FROM` as the new one fades and grows into its place,
/// both centred in the square. First paint lands on its state.
fn send_glyph(steer: bool, extent: f32, ink: u32) -> impl IntoElement {
    ferrite_ui::motion::settled(
        "send-glyph",
        steer,
        ferrite_ui::motion::FADE_QUICK,
        move |t| {
            let face =
                |path: &'static str, shown: f32| {
                    let scale = theme::MOTION_SEND_GLYPH_FROM
                        + (1.0 - theme::MOTION_SEND_GLYPH_FROM) * shown;
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(shown)
                        .child(
                            icons::icon(path, extent, ink)
                                .with_transformation(gpui::Transformation::scale(gpui::size(
                                    scale, scale,
                                ))),
                        )
                };
            div()
                .relative()
                .size(px(extent))
                .child(face(icons::ARROW_UP, 1.0 - t))
                .child(face(icons::CORNER_UP_RIGHT, t))
        },
    )
}

/// The Composer's controls, wired in the cockpit, each where the card lays
/// it (`composer_card`): in its foot the `+`, the permission picker, then at
/// the right the plan-usage ring, the model picker and the primary button; on an
/// empty Thread or a draft, where the work runs in its head row (`head`).
/// The queue rows carry `queue`, each queued message's action buttons
/// (`queued_send_now`, `queued_edit`, `queued_close`), in the queue's
/// listing order.
#[derive(Default)]
pub struct ComposerControls {
    pub attach: Option<AnyElement>,
    /// The permission picker, or a draft's mode word.
    pub mode: Option<AnyElement>,
    pub ring: Option<AnyElement>,
    /// The model picker: in a narrow card its words cut first.
    pub model: Option<AnyElement>,
    /// What Enter does with a message while a turn runs.
    pub follow_up: FollowUp,
    /// Send, Steer, Queue or Stop (`Primary`).
    pub primary: Option<AnyElement>,
    /// Where the work runs: a draft's pickers, an empty Thread's words.
    pub head: Vec<AnyElement>,
    pub queue: Vec<Vec<AnyElement>>,
}

/// The card's head row, the prototype's draft `.queued`: `ROW` high over a
/// `LINE`, `S3` in, its pickers `S1` apart from its left, each cut at
/// `TOOLBAR_LEAD_MAX_W` before it would crowd the next.
fn composer_head(chips: Vec<AnyElement>) -> Div {
    div()
        .debug_selector(|| "composer-env".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S1))
        .min_w_0()
        .h(px(theme::ROW))
        .px(px(theme::S3))
        .border_b_1()
        .border_color(theme::LINE)
        .overflow_hidden()
        .children(chips.into_iter().map(|chip| {
            div()
                .flex_shrink(1.)
                .min_w_0()
                .max_w(px(theme::TOOLBAR_LEAD_MAX_W))
                .overflow_hidden()
                .child(chip)
        }))
}

/// A head picker's face: its mark at `ICON_SM` when it has one, then its
/// words in the picker's ink, cut at their end.
pub(crate) fn head_face(mark: Option<ChipMark>, label: SharedString) -> Div {
    let mark = mark.map(|mark| match mark {
        ChipMark::Icon(name) => icon(name, theme::ICON_SM, TEXT_2).into_any_element(),
        ChipMark::Ring(fraction) => {
            ferrite_ui::components::progress_ring(theme::ICON_SM, fraction, rgb(TEXT_2).into())
                .debug_selector(|| "band-chip-ring".into())
                .into_any_element()
        }
    });
    div()
        .flex()
        .flex_shrink(1.)
        .min_w_0()
        .items_center()
        .gap(px(theme::S3))
        .children(mark.map(|mark| div().flex().flex_shrink_0().child(mark)))
        .child(div().min_w_0().truncate().child(label))
}

/// What leads a band chip's words: its mark, or how far something it
/// stands for has come (a draft's Project copied to a Machine).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChipMark {
    Icon(&'static str),
    /// Done out of 1.
    Ring(f32),
}

/// A head word that is not a control (an empty Thread's Project and
/// branch, the one machine a draft can run on): a picker at rest with no
/// chevron, so it lines up with a draft's pickers.
pub fn head_word(mark: Option<&'static str>, label: SharedString) -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .h(px(theme::CTL_SM))
        .px(px(theme::S4))
        .text_size(px(theme::T_SM))
        .font_weight(theme::W_LABEL)
        .text_color(rgb(TEXT_2))
        .child(head_face(mark.map(ChipMark::Icon), label))
}

/// The machine a draft will run on when there is nothing else to choose:
/// a word, whole in its tooltip. With more than one, the environment chip
/// stands there instead.
pub fn head_machine(mark: &'static str, name: SharedString) -> Stateful<Div> {
    head_word(Some(mark), name.clone())
        .id("band-machine")
        .debug_selector(|| "band-machine".into())
        .flex_shrink(1.)
        .tooltip(ferrite_ui::menu::tooltip(name))
}

// --------------------------------------------------------------- Composer

/// The Composer's slice of `PaneState`, bundled so `composer_card` stays
/// readable as the states grow.
pub(super) struct ComposerStack<'a> {
    pub(super) decision: Option<&'a Decision>,
    /// The messages that wait behind the running turn, newest first
    /// (`ThreadView::waiting_turns`).
    pub(super) queued: Vec<&'a QueueItem>,
    pub(super) attachments: Option<AnyElement>,
    pub(super) menu: Option<AnyElement>,
    /// A draft's Composer: nothing exists to steer yet.
    pub(super) draft: bool,
    pub(super) draft_error: Option<SharedString>,
    /// A draft's first send still starting: what it waits on.
    pub(super) draft_start: Option<AnyElement>,
    /// The follow-up predicted for this Thread's last response, if one has
    /// landed. The idle line shows it verbatim and Tab accepts it.
    pub(super) suggestion: Option<&'a str>,
    /// Whether this Pane holds the keyboard: the line's debug name, and on
    /// a board whether its Composer is live.
    pub(super) focused: bool,
    /// Native files hover the Pane: the band's edge is `PRIMARY_RING`,
    /// saying where they will land.
    pub(super) drop_target: bool,
    /// The Composer's controls, wired in the cockpit: the `+`, send and
    /// footer, and the queue strip's actions.
    pub(super) toolbar: Option<ComposerControls>,
    /// What the Thread offers over the Composer (`PaneWiring::resume_offer`).
    pub(super) offer: Option<AnyElement>,
}

/// The Composer, the prototype's `.composer`: a card at most `COMPOSER_W`
/// wide, `FLOAT` at `R_CARD` in a 1px `LINE_2` laid outside it (glass over
/// a draft's art), `S5` above the Pane's foot. Top to bottom it holds where
/// the work runs (`composer_head`), the pending files, the queued
/// messages, the input (`T_LG` on `COMPOSER_ROW_H`, `S5 S5 S2` in) and
/// its foot (`BAR_LG`, `S2 S4 S4` in, its controls `S1` apart): the `+`
/// and the permission picker at the left, the plan-usage ring, the model
/// picker and Send at the right. Files dragged over it light its edge and
/// say `Drop files to attach` over its contents. The Pane lays it out
/// `flex_shrink_0` below the body, so the transcript gives way. The
/// Decision row is not here: it is the transcript's tail. While a Decision
/// pends the input carries the `Decision` key context, so its keys answer
/// with the keyboard in the Composer (#23).
pub(super) fn composer_card(view: &PaneView, transcript: Option<&Transcript>, stack: ComposerStack) -> Div {
    let ComposerStack {
        decision,
        queued,
        attachments,
        menu,
        draft,
        draft_error,
        draft_start,
        suggestion,
        focused,
        drop_target,
        toolbar,
        offer,
    } = stack;
    let geometry = view.geometry.clone();
    let namespace = view.text_namespace();
    // The keys answer a Decision first; a next step only with none.
    let key_context = if decision.is_some() {
        Some("Decision")
    } else {
        transcript
            .and_then(|transcript| ferrite_core::next_steps::offered(transcript.blocks()))
            .map(|_| ferrite_ui::keymap::NEXT_STEPS)
    };
    let ring = |ink: theme::Paint| components::outer_ring(theme::R_CARD, ink);
    let field = div()
        .debug_selector(|| "composer-block".into())
        .when(drop_target, |field| {
            field.debug_selector(|| "composer-drop-target".into())
        })
        .relative()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .min_w_0()
        .rounded(px(theme::R_CARD))
        // A draft's floats over the art, as glass.
        .map(|field| match draft {
            true => field.child(glass::backdrop(Glass::Composer)),
            false => field.bg(rgb(theme::FLOAT)),
        })
        .child(ring(theme::LINE_2))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_LG))
        .text_color(rgb(TEXT))
        .when_some(key_context, |field, context| field.key_context(context))
        .when_some(view.transcript(), |field, transcript| {
            field.on_action(move |_: &crate::composer::SendNextStep, _, cx| {
                transcript.update(cx, |transcript, cx| transcript.press_first_step(cx));
            })
        });
    let mut field = components::on_bounds(field, move |bounds, _, _| {
        geometry.set(PaneGeometry {
            composer: Some(bounds),
            ..geometry.get()
        })
    });
    let controls = toolbar.unwrap_or_default();
    if !controls.head.is_empty() {
        field = field.child(composer_head(controls.head));
    }
    if let Some(error) = draft_error {
        field = field.child(ferrite_ui::motion::fade_in(
            SharedString::from(format!("composer-notice-{namespace}")),
            div()
                .flex_shrink_0()
                .min_w_0()
                .px(px(theme::S5))
                .pt(px(theme::S4))
                .whitespace_normal()
                .text_color(rgb(DANGER))
                .child(error),
            ferrite_ui::motion::FADE_QUICK,
            1.0,
        ));
    }
    // Where a refusal stands, the start under way, as a Thread's tail says
    // it.
    if let Some(start) = draft_start {
        field = field.child(
            div()
                .debug_selector(|| "draft-starting".into())
                .flex_shrink_0()
                .min_w_0()
                .px(px(theme::S5))
                .pt(px(theme::S4))
                .child(start),
        );
    }
    // The pending files ride inside the card, over the text they go with,
    // the prototype's `.tray`: `S4` in at its top and sides.
    if let Some(attachments) = attachments {
        field = field.child(
            div()
                .debug_selector(|| "composer-attachments".into())
                .flex()
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .pt(px(theme::S4))
                .px(px(theme::S4))
                // A row's slot, as the shelf gives them: the chips take the
                // width and cut their names only when it runs out.
                .child(div().flex_1().min_w_0().child(attachments)),
        );
    }
    field = field.children(queue_rows(&queued, &namespace, controls.queue));
    // The one line that grows: `COMPOSER_ROW_H` per visual row. The
    // placeholder overlays its first row while the line is empty.
    let line = div()
        .debug_selector(move || {
            if focused {
                "focused-prompt-editor"
            } else {
                "prompt-editor"
            }
            .into()
        })
        .relative()
        .flex_1()
        .min_w_0()
        .min_h(px(theme::COMPOSER_ROW_H))
        .font_family(theme::FONT_UI)
        .font_weight(theme::W_BODY)
        .text_size(px(theme::T_LG))
        .line_height(px(theme::COMPOSER_ROW_H))
        .text_color(rgb(TEXT))
        .child(view.composer.clone())
        .child(LineGhost {
            composer: view.composer.clone(),
            ghost: placeholder(decision.is_some(), draft, transcript, suggestion, controls.follow_up),
        });
    field = field.child(
        div()
            .debug_selector(|| "composer-row".into())
            .flex()
            .min_w_0()
            .pt(px(theme::S5))
            .px(px(theme::S5))
            .pb(px(theme::S2))
            .child(line),
    );
    // The foot: the model's words give way first in a narrow card; the
    // permission in force, which matters for safety, cuts only once they
    // have gone (it shrinks a hundredth as readily), and a long one cuts
    // at its own `TOOLBAR_LEAD_MAX_W`. Send never gives way.
    let held = |chip: AnyElement| {
        div()
            .min_w_0()
            .flex_shrink(0.01)
            .max_w(px(theme::TOOLBAR_LEAD_MAX_W))
            .overflow_hidden()
            .child(chip)
    };
    let model = controls.model.map(|model| {
        div()
            .min_w_0()
            .flex_shrink(1.)
            .overflow_hidden()
            .child(model)
    });
    let primary = controls
        .primary
        .map(|primary| div().flex().flex_shrink_0().ml(px(theme::S2)).child(primary));
    field = field.child(
        div()
            .debug_selector(|| "composer-toolbar".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(theme::S1))
            .min_w_0()
            .h(px(theme::BAR_LG))
            .pt(px(theme::S2))
            .px(px(theme::S4))
            .pb(px(theme::S4))
            .children(controls.attach)
            .children(controls.mode.map(held))
            .child(div().flex_1().min_w_0())
            .children(controls.ring)
            .children(model)
            .children(primary),
    );
    // Files hovering the Pane: the card's edge in `PRIMARY_RING`, and (last,
    // so it paints over the contents) one line that says what letting go
    // does.
    if drop_target {
        field = field.child(ring(theme::PRIMARY_RING)).child(
            div()
                .debug_selector(|| "composer-drop-hint".into())
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(theme::S4))
                .rounded(px(theme::R_CARD))
                .bg(rgb(theme::FLOAT))
                .text_color(rgb(TEXT))
                .child(icon(icons::PLUS, theme::ICON_LG, TEXT))
                .child("Drop files to attach"),
        );
    }
    // The `/`, `@` or `$` menu stands `S3` over the card, as wide as it,
    // deferred so it escapes the Pane's clip and draws over the transcript
    // (#24) and any toast.
    if let Some(menu) = menu {
        field = field.child(
            deferred(
                div()
                    .debug_selector(|| "composer-menu-drawer".into())
                    .absolute()
                    .bottom(relative(1.))
                    .left_0()
                    .right_0()
                    .pb(px(theme::S3))
                    .child(menu),
            )
            .with_priority(ferrite_ui::layer::MENU),
        );
    }
    let recorded = view.geometry.clone();
    components::on_bounds(
        div().flex().flex_col().flex_shrink_0().min_w_0().pb(px(theme::S5)),
        move |bounds, _, _| {
            recorded.set(PaneGeometry {
                stack: Some(bounds),
                ..recorded.get()
            })
        },
    )
    .children(offer.map(|offer| in_column(offer).pb(px(theme::S4))))
    .child(in_column(field))
}

/// One row of the Composer stack, the prototype's `.composer-wrap`: at
/// most `COMPOSER_W`, `S6` in from the card's sides, centred as the
/// transcript is, so the card frames the messages it follows. The empty
/// board's recent Threads stand in it too.
pub fn in_column(row: impl IntoElement) -> Div {
    div()
        .flex()
        .justify_center()
        .min_w_0()
        .px(px(theme::S6))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(theme::COMPOSER_W))
                .child(row),
        )
}

/// The queued messages, the prototype's busy `.queued` rows, at the card's
/// top: `N messages queued`, then a row per message in the order they go —
/// `queued` lists the latest first, so they read upwards — each `ROW` high
/// over a `LINE`, `S5` in, `T_SM`: its message in `TEXT` on one cut line,
/// then its own `actions` (send now, edit, remove), the cockpit's, aimed at
/// it by its id: `actions[i]` are `queued[i]`'s. Past `QUEUE_ROWS_SHOWN`
/// rows they scroll. None with nothing queued. They snap in and out
/// (motion-measured: Claude's strip leaves in one frame).
pub(super) fn queue_rows(
    queued: &[&QueueItem],
    namespace: &str,
    actions: Vec<Vec<AnyElement>>,
) -> Option<Div> {
    if queued.is_empty() {
        return None;
    }
    let count = queued.len();
    let row = || {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(theme::S4))
            .h(px(theme::ROW))
            .min_w_0()
            .px(px(theme::S5))
            .border_b_1()
            .border_color(theme::LINE)
    };
    let mut actions = actions.into_iter();
    let rows: Vec<_> = queued
        .iter()
        .enumerate()
        .map(|(index, item)| (index, item, actions.next().unwrap_or_default()))
        .collect();
    let rows = rows.into_iter().rev().map(|(index, item, acts)| {
        row()
            .child(
                div()
                    .debug_selector(move || format!("queued-{index}"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .child(SharedString::from(queued_preview(&item.text))),
            )
            .children(acts)
    });
    let selector = format!("composer-queue-{namespace}");
    Some(
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .font_family(theme::FONT_UI)
            .text_size(px(theme::T_SM))
            .line_height(px(theme::LH_SM))
            .text_color(rgb(TEXT_2))
            .whitespace_nowrap()
            .child(row().child(components::tabular(
                div()
                    .debug_selector(move || format!("queued-count-{count}"))
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(queued_count(count)),
            )))
            .child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .max_h(px(queue_rows_shown(count) as f32 * theme::ROW))
                    .overflow_y_scroll()
                    .children(rows),
            ),
    )
}

/// How many of `count` queued rows the strip shows before it scrolls.
fn queue_rows_shown(count: usize) -> usize {
    count.min(theme::QUEUE_ROWS_SHOWN)
}

/// Whether a queued prompt can still be edited or removed: not while the
/// provider has it unacknowledged (core can't cancel it by id yet), nor
/// once Codex is steering it into the running turn.
pub fn queued_takes_back(item: &QueueItem) -> bool {
    !matches!(item.delivery, Delivery::Steering | Delivery::Sending)
}

/// Whether a queued prompt can be sent now: not while the provider has it
/// unacknowledged, nor from a Server too old to say where it stands; one
/// already steering only while its turn runs (stopping that turn sends
/// what it has not yet taken).
pub fn queued_sends_now(item: &QueueItem, running: bool) -> bool {
    match item.delivery {
        Delivery::Holding | Delivery::Queued | Delivery::Folding => true,
        Delivery::Steering => running,
        Delivery::Sending | Delivery::Unknown => false,
    }
}

/// The strip's count: `1 message queued`, `3 messages queued`.
pub fn queued_count(count: usize) -> String {
    format!(
        "{count} message{} queued",
        if count == 1 { "" } else { "s" }
    )
}

/// A row's send now (Send's `arrow-up`): its message goes next
/// (`Cockpit::send_queued_now`). `index` is its place in the queue's
/// listing, as `queue_rows`' `actions` are.
pub fn queued_send_now(index: usize, cx: &gpui::App) -> gpui::component::button::Button {
    queued_action("queued-send-now", index, icons::ARROW_UP, "Send now", cx)
}

/// A row's edit (`pencil`): its message back into the Composer, ahead of
/// any draft — ↑'s act on the latest.
pub fn queued_edit(index: usize, cx: &gpui::App) -> gpui::component::button::Button {
    queued_action("queued-edit", index, icons::PENCIL, "Edit", cx)
}

/// A row's remove (`close`): its message dropped — ⌫'s act on the latest.
pub fn queued_close(index: usize, cx: &gpui::App) -> gpui::component::button::Button {
    queued_action("queued-close", index, icons::CLOSE, "Remove", cx)
}

/// One of a row's actions (`components::icon_button`, the queue row's
/// 20 `.ib`), selected as `{id}-{index}`. The cockpit wires its click.
fn queued_action(
    id: &'static str,
    index: usize,
    path: &'static str,
    tip: &'static str,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    components::icon_button(
        format!("{id}-{index}"),
        path,
        components::IconSize::Inline,
        tip,
        cx,
    )
    .tip(tip)
}

/// The idle line's placeholder: a couple of words in `TEXT_3` after
/// the caret cell and a space, cut at their end only where even they do not
/// fit. The keys live behind `?` (ADR 0014), not on the line.
///
/// A predicted follow-up is already in the operator's voice and already
/// filtered, so it is shown verbatim — a draft of their next prompt, not a
/// description of one — with its `⇥ Tab` key cap, always kept whole: an
/// accept key nobody knows about is the same as no accept key, so the
/// prediction's own words give way to it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Ghost {
    pub(super) head: SharedString,
    /// A verbatim prediction, followed by its accept key.
    pub(super) accept: bool,
}

impl Ghost {
    fn says(head: &'static str) -> Self {
        Self {
            head: head.into(),
            accept: false,
        }
    }

    /// The whole line, as the tests read it.
    #[cfg(test)]
    pub(super) fn text(&self) -> String {
        if self.accept {
            format!("{} {ACCEPT_HINT}", self.head)
        } else {
            self.head.to_string()
        }
    }
}

/// The key cap after a verbatim prediction (T3's outline `Kbd`).
const ACCEPT_HINT: &str = "\u{21e5} Tab";

/// The line's words in every ordinary state (T3's one placeholder): it
/// names the three triggers.
const IDLE_PLACEHOLDER: &str = "Ask anything. @ files, $ skills, / commands";
const STEER_PLACEHOLDER: &str = "\u{21b5} to steer this turn";
const QUEUE_PLACEHOLDER: &str = "\u{21b5} to queue";

/// The placeholder for this line: while a turn runs, what ↵ does with it,
/// a Decision it stopped on included (what is sent waits in the queue
/// for it); else the triggers, a draft's and an empty Thread's alike.
/// A landed prediction shows verbatim instead. A dead Session changes
/// nothing here: the line still takes typing, and sending revives.
pub(super) fn placeholder(
    pending: bool,
    draft: bool,
    transcript: Option<&Transcript>,
    suggestion: Option<&str>,
    follow_up: FollowUp,
) -> Ghost {
    if draft || transcript.is_some_and(|transcript| transcript.blocks().is_empty()) {
        return Ghost::says(IDLE_PLACEHOLDER);
    }
    let busy = transcript.is_some_and(|transcript| transcript.turn_started().is_some());
    match followup::suggest(pending, transcript, suggestion) {
        Followup::Suggested(text) => Ghost {
            head: SharedString::from(text),
            accept: true,
        },
        Followup::Steer | Followup::Decision if busy => Ghost::says(match follow_up {
            FollowUp::Steer => STEER_PLACEHOLDER,
            FollowUp::Queue => QUEUE_PLACEHOLDER,
        }),
        Followup::Steer | Followup::Decision | Followup::Revive => Ghost::says(IDLE_PLACEHOLDER),
    }
}

/// What the line says in grey over its text: the placeholder while it
/// holds no text (files waiting or not).
#[derive(IntoElement)]
struct LineGhost {
    composer: Entity<crate::composer::Composer>,
    ghost: Ghost,
}

impl RenderOnce for LineGhost {
    fn render(self, _: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        match self.composer.read(cx).text().is_empty() {
            true => ghost_row(self.ghost).into_any_element(),
            false => gpui::Empty.into_any_element(),
        }
    }
}

/// The placeholder drawn on a clipped row one line high, where the text
/// starts. A prediction lets its own words truncate before the accept
/// hint, which never goes.
pub(super) fn ghost_row(ghost: Ghost) -> Div {
    div()
        .debug_selector(|| "prompt-placeholder".into())
        .absolute()
        .left_0()
        .right_0()
        .top_0()
        .h(px(theme::COMPOSER_ROW_H))
        .flex()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_color(rgb(theme::TEXT_3))
        .child(
            div()
                .flex_shrink(1.)
                .min_w_0()
                .h(px(theme::COMPOSER_ROW_H))
                .truncate()
                .child(ghost.head),
        )
        .when(ghost.accept, |row| {
            row.child(
                div()
                    .debug_selector(|| "prompt-placeholder-hint".into())
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .h(px(theme::COMPOSER_ROW_H))
                    .pl(px(theme::S4))
                    .child(ferrite_ui::components::key_cap(ACCEPT_HINT)),
            )
        })
}

/// #11: whether this Thread still offers adopting a CLI session — no
/// conversation yet (nothing in the transcript beyond Ferrite's own notices
/// and bookkeeping) and at rest. One predicate for every surface that opens
/// the door — the placeholder hint, the import picker's choice of the
/// Thread's place, and the pick that closes the blank Thread — so no two
/// can disagree.
pub fn offers_import(transcript: Option<&Transcript>) -> bool {
    transcript.is_some_and(Transcript::offers_import)
}

/// The mode chip's and its menu's label (SPEC §5.5): the ask-first default
/// reads `Manual`, as Claude's app says it (the wire keeps `default`); else
/// the Session's own label for `mode` when its list has one
/// (`permission_modes`, already sentence case); else the mode's word
/// (`theme::mode_word`), sentence case. Never a raw id.
pub fn permission_mode_label(
    mode: &str,
    choices: &[ferrite_core::PermissionModeChoice],
) -> SharedString {
    if matches!(mode, "" | "default") {
        return "Manual".into();
    }
    if let Some(choice) = choices.iter().find(|choice| choice.value == mode) {
        return choice.label.clone().into();
    }
    theme::mode_word(mode).map_or_else(|| "Default".into(), |word| sentence_case(&word).into())
}

/// The queue's share of the editor's pane-height budget: its count row
/// and the rows it shows, whenever anything is queued.
pub(crate) fn composer_queue_height(count: usize) -> f32 {
    if count == 0 {
        0.
    } else {
        (1 + queue_rows_shown(count)) as f32 * theme::ROW
    }
}

/// The Composer's height less its editor rows and queue, the same at every
/// level, focused or not: the input's padding round the line, the foot and
/// the air under the card (its ring lies outside it). The working line
/// stands above and is not part of it.
pub(super) fn composer_fixed_height() -> f32 {
    theme::S5 + theme::S2 + theme::BAR_LG + theme::S5
}

/// Leave the majority of a Pane available for its Thread context. Only the
/// viewport changes: the Composer keeps every character and scrolls to its
/// caret, then reveals more rows again when the Pane grows.
pub fn composer_row_limit(height: f32, queued: usize) -> usize {
    let fixed = composer_fixed_height();
    let queue = composer_queue_height(queued);
    ((height * theme::COMPOSER_MAX_PANE_FRACTION - fixed - queue) / theme::COMPOSER_ROW_H)
        .floor()
        .max(1.)
        .min(crate::composer::MAX_ROWS as f32) as usize
}

/// A held prompt as one line: the queue strip is a single line and
/// gpui's truncation still breaks at `\n`, so a multi-line prompt would
/// stack its lines into the row and clip them both. The files it carries
/// follow by name.
pub(super) fn queued_preview(held: &str) -> String {
    let (words, files, _) = ferrite_core::browser_annotations::split(held.to_owned());
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let files = files
        .iter()
        .map(|file| {
            ferrite_core::attachment_transfer::file_name_any(file)
                .map_or_else(|| file.display().to_string(), str::to_owned)
        })
        .collect::<Vec<_>>()
        .join(", ");
    [words, files]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}
