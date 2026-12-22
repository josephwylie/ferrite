//! The model picker, the prototype's model float: a popup
//! (`Popup::ModelPicker`) hung from the Composer's foot, its search line
//! over three columns of the shared menu rows: the rail (Favourites, each
//! Provider, and Self-hosted while a server serves a model), the model
//! list and the Reasoning column (the effort ladder). It stands as tall as
//! its tallest column could, so a tab or a search never resizes it. The
//! model chip opens it on the list; `/effort` and the palette's `effort`
//! open it in the Reasoning column. A pick re-aims the Thread (or the
//! draft's band) and leaves it open, the keyboard then in the column: esc
//! or a press outside shuts it.
//!
//! A view of its own (ADR 0041), `ModelPickerView`, which the popup slot
//! holds: its rows (every Provider's models, each carrying its pick), which
//! of them the tab or the search lists, the Reasoning column's rungs, the
//! cursors, the search line and the favourites it ranks by. The root reads
//! what it lists (`model_picker_inputs`) as it opens and again after a pick,
//! an announcement or a turn starting or ending. Its keys answer on its own
//! element, as the palette's do, but for esc, which is the slot's. A pick or
//! a star it says as a `ModelPickerEvent`: re-aiming a Thread is a Server
//! ask, and the favourites are the window's settings. The slot keeps what
//! it re-aims (`Target`): a Pane's, or the Factory's Coordinator's opening
//! box, whose model chip opens the same picker.

use super::*;
use ferrite_core::endpoint::{EndpointName, Served};
use ferrite_core::factory_board::Agent;
use ferrite_core::settings::FavouriteModel;
use ferrite_factory::picker::Trigger;
use ferrite_pane::cell::footer::TUNING_BUSY_HINT;
use ferrite_pane::composer::Role;
use ferrite_ui::components::MenuItem;
use ferrite_ui::provider::Origin;
use ferrite_ui::theme::*;
use gpui::component::notification::Notification;
use gpui::component::WindowExt as _;

/// Tags the toast `step_effort` raises, so a second press replaces it.
struct EffortHeld;

/// A run of effort key presses on one Thread, while its provider answers.
pub(super) struct EffortSteps {
    /// The rung the last press reached.
    wanted: String,
    /// The one asked of the Server.
    asked: String,
    answered: bool,
}

gpui::actions!(
    model_picker,
    [Up, Down, Confirm, Dismiss, Left, Right, Jump1, Jump2, Jump3, Jump4, Jump5, Jump6, Jump7, Jump8, Jump9]
);

/// What the list shows while nothing is searched: the starred models, or
/// those of one origin: a Provider's own, or every self-hosted server's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Favourites,
    Origin(Origin),
}

/// What a Thread runs on, as far as a pick crosses it (ADR 0056): its
/// Provider, and the server its model names when it is a served one. After
/// the first prompt a pick that changes either is a handover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Backend {
    provider: Provider,
    server: Option<EndpointName>,
}

impl Backend {
    fn of(provider: Provider, model: Option<&str>) -> Self {
        let server = Served::of(provider, model).ok().flatten().map(|served| served.endpoint);
        Self { provider, server }
    }
}

/// Where the arrows and ↵ act: the model list, or the Reasoning column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Column {
    List,
    Reasoning,
}

/// What the picker re-aims and hangs from.
#[derive(Clone)]
pub(super) enum Target {
    /// A Pane's Thread, or its draft's band, under its Composer.
    Pane(PaneIdentity),
    /// The shown Factory's Coordinator before it runs, under its opening
    /// box (`card`); `chip` is its model chip, whose press shuts it.
    Coordinator { chip: Trigger, card: Trigger },
}

/// The picker as the popup slot holds it.
pub(super) struct ModelPicker {
    pub(super) target: Target,
    pub(super) view: Entity<ModelPickerView>,
}

impl ModelPicker {
    /// The Pane whose Composer it hangs over, unless it is the
    /// Coordinator's.
    pub(super) fn pane(&self) -> Option<PaneIdentity> {
        match self.target {
            Target::Pane(pane) => Some(pane),
            Target::Coordinator { .. } => None,
        }
    }
}

/// What the root reads for the picker (`model_picker_inputs`).
pub(super) struct ModelPickerInputs {
    /// Every Provider's models, each carrying its pick, held while
    /// `hold` says so.
    rows: Vec<Row>,
    /// The Reasoning column's rungs, each carrying its pick.
    efforts: Vec<Row>,
    /// Where the Pane's model comes from, the tab it opens on with
    /// nothing starred.
    current: Origin,
    /// What the Thread runs on, once its first prompt fixed it: a row on
    /// anything else is a handover.
    fixed: Option<Backend>,
    /// Why every row is dead for now (`tuning_hold`).
    hold: Option<&'static str>,
    /// Providers that cannot serve, and why (their CLI is missing).
    unavailable: Vec<(Provider, SharedString)>,
    favourites: Vec<FavouriteModel>,
}

/// Which row a press or a key picked.
#[derive(Clone, Copy, Debug)]
pub(super) enum Picked {
    /// A model row: an index into the view's rows.
    Model(usize),
    /// A rung of the Reasoning column.
    Rung(usize),
}

/// What the picker leaves to the root.
pub(super) enum ModelPickerEvent {
    /// Re-aim the Thread, or make the draft's band choice, unless a turn
    /// began since the picker drew.
    Pick(Picked),
    /// A row's star: the model joins Favourites, or leaves them.
    Favourite(ProviderChoice),
}

impl EventEmitter<ModelPickerEvent> for ModelPickerView {}

pub(super) struct ModelPickerView {
    pub(super) tab: Tab,
    pub(super) column: Column,
    /// The `Search models...` line. It holds the keyboard while the picker
    /// is open; the picker's keys ride its `ModelPicker` context.
    pub(super) search: Entity<Composer>,
    /// Every Provider's models, as `ModelPickerInputs::rows`.
    pub(super) rows: Vec<Row>,
    /// The list's cursor: an index into `rows`.
    pub(super) selected: usize,
    /// Why every row is dead for now (`tuning_hold`): a picker built while
    /// its Thread's turn runs. The disabled rows say it in their tooltip.
    pub(super) hold: Option<&'static str>,
    /// The rows listed now, in order: indices into `rows`.
    pub(super) shown: Vec<usize>,
    pub(super) efforts: Vec<Row>,
    pub(super) effort_cursor: usize,
    fixed: Option<Backend>,
    pub(super) unavailable: Vec<(Provider, SharedString)>,
    favourites: Vec<FavouriteModel>,
    /// The list's scroll: the arrows keep the cursor in view, and a fresh
    /// list reveals its cursor once (`revealed`).
    scroll: ScrollHandle,
    revealed: std::cell::Cell<bool>,
    _edited: gpui::Subscription,
}

/// What a model row picks.
fn row_choice(row: &Row) -> Option<&ProviderChoice> {
    match &row.consequence {
        Consequence::Provision(choice) | Consequence::Band(BandChoice::Provider(choice)) => {
            Some(choice)
        }
        _ => None,
    }
}

/// The value a favourite records a row's model by: the provider's own
/// default is `default`, as its catalogue spells it.
fn favourite_value(choice: &ProviderChoice) -> &str {
    choice.model.as_deref().unwrap_or("default")
}

/// Where a model row's model comes from, which the tab it is under says:
/// a served model's is self-hosted, though its Provider is Claude.
fn row_origin(row: &Row) -> Option<Origin> {
    row_choice(row).map(|choice| Origin::of(choice.provider, choice.model.as_deref()))
}

/// The server a served model's row runs on.
fn row_server(row: &Row) -> Option<EndpointName> {
    let choice = row_choice(row)?;
    Some(Served::of(choice.provider, choice.model.as_deref()).ok()??.endpoint)
}

/// Every origin, in the rail's order: each Provider, then the servers.
fn origins() -> impl Iterator<Item = Origin> {
    Provider::ALL.into_iter().map(Origin::Provider).chain([Origin::SelfHosted])
}

fn is_favourite(favourites: &[FavouriteModel], row: &Row) -> bool {
    row_choice(row).is_some_and(|choice| {
        favourites.iter().any(|favourite| {
            favourite.provider == choice.provider && favourite.model == favourite_value(choice)
        })
    })
}

/// The rows a tab lists (T3's `sortProviderModelItems`): an origin's tab
/// its models with its favourites first, Self-hosted's server by server in
/// the order they first come; Favourites the starred models in the rail's
/// order.
fn tab_rows(rows: &[Row], tab: Tab, favourites: &[FavouriteModel]) -> Vec<usize> {
    let of = |origin: Origin| {
        (0..rows.len()).filter(move |at| row_origin(&rows[*at]) == Some(origin))
    };
    match tab {
        Tab::Favourites => origins()
            .flat_map(of)
            .filter(|at| is_favourite(favourites, &rows[*at]))
            .collect(),
        Tab::Origin(origin) => {
            let (mut starred, rest): (Vec<usize>, Vec<usize>) =
                of(origin).partition(|at| is_favourite(favourites, &rows[*at]));
            starred.extend(rest);
            if origin == Origin::SelfHosted {
                let mut servers: Vec<Option<EndpointName>> = Vec::new();
                for at in of(origin) {
                    let server = row_server(&rows[at]);
                    if !servers.contains(&server) {
                        servers.push(server);
                    }
                }
                starred.sort_by_key(|at| servers.iter().position(|server| *server == row_server(&rows[*at])));
            }
            starred
        }
    }
}

/// The title rows a list of `shown` rows stands under: in Self-hosted's
/// tab, each server's name over its models, by where in `shown` it goes.
/// Any other list's rows wear their own mark.
fn server_titles(rows: &[Row], shown: &[usize], tab: Tab, searching: bool) -> Vec<(usize, EndpointName)> {
    if searching || tab != Tab::Origin(Origin::SelfHosted) {
        return Vec::new();
    }
    let mut titles: Vec<(usize, EndpointName)> = Vec::new();
    for (place, at) in shown.iter().enumerate() {
        let Some(server) = row_server(&rows[*at]) else {
            continue;
        };
        if titles.last().is_none_or(|(_, last)| *last != server) {
            titles.push((place, server));
        }
    }
    titles
}

/// The search across every Provider (T3's `rankModelPickerSearch`): each
/// word of the query must match the model's name or its Provider's, or a
/// served model's server's (its row's detail), the closest matches first,
/// a favourite a little ahead, an exact name first of all; ties keep the
/// catalogue's order.
fn ranked(rows: &[Row], query: &str, favourites: &[FavouriteModel]) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut scored: Vec<(i64, usize)> = rows
        .iter()
        .enumerate()
        .filter_map(|(at, row)| {
            let origin = row_origin(row)?;
            let name = row.name.to_lowercase();
            if words.join(" ") == name {
                return Some((i64::MAX, at));
            }
            let haystack = match origin {
                Origin::Provider(provider) => format!("{name} {}", ferrite_ui::provider::word(provider)),
                Origin::SelfHosted => format!("{name} {}", row.detail.to_lowercase()),
            };
            let mut score = 0;
            for word in &words {
                score += ferrite_ui::fuzzy::matches(word, &haystack)?.0;
            }
            if is_favourite(favourites, row) {
                score += 24;
            }
            Some((score, at))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, at)| at).collect()
}

/// The rail's buttons from the top: Favourites, each Provider, then
/// Self-hosted while `rows` hold a served model.
fn rail_tabs(rows: &[Row]) -> Vec<Tab> {
    let served = rows.iter().any(|row| row_origin(row) == Some(Origin::SelfHosted));
    std::iter::once(Tab::Favourites)
        .chain(origins().filter(|origin| *origin != Origin::SelfHosted || served).map(Tab::Origin))
        .collect()
}

impl ModelPickerView {
    /// The picker on what the root read: on Favourites when any model is
    /// starred, else on the Pane's Provider (T3's); the cursor on the model
    /// in force, the keyboard in `column`.
    fn new(column: Column, inputs: ModelPickerInputs, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            let mut line = Composer::new(cx);
            line.set_role(Role::Field(Some("ModelPicker")), cx);
            line.set_visible_row_limit(1, cx);
            line
        });
        let edited = cx.subscribe(&search, |picker: &mut Self, _, _: &Edited, cx| {
            picker.searched(cx);
        });
        let tab = if inputs.favourites.is_empty() {
            Tab::Origin(inputs.current)
        } else {
            Tab::Favourites
        };
        let mut picker = Self {
            tab,
            column,
            search,
            rows: Vec::new(),
            selected: 0,
            hold: None,
            shown: Vec::new(),
            efforts: Vec::new(),
            effort_cursor: 0,
            fixed: None,
            unavailable: Vec::new(),
            favourites: Vec::new(),
            scroll: ScrollHandle::new(),
            revealed: Default::default(),
            _edited: edited,
        };
        picker.fill(inputs, cx);
        picker
    }

    pub(super) fn query(&self, cx: &gpui::App) -> String {
        self.search.read(cx).text().trim().to_string()
    }

    /// Take what the root read again, keeping the tab, the search, the
    /// column and each cursor's row.
    fn fill(&mut self, inputs: ModelPickerInputs, cx: &mut Context<Self>) {
        let ModelPickerInputs {
            rows,
            efforts,
            fixed,
            hold,
            unavailable,
            favourites,
            ..
        } = inputs;
        let previous = self.rows.get(self.selected).map(|row| row.consequence.clone());
        let previous_rung = self
            .efforts
            .get(self.effort_cursor)
            .map(|row| row.consequence.clone());
        self.effort_cursor = previous_rung
            .and_then(|rung| efforts.iter().position(|row| row.consequence == rung))
            .or_else(|| efforts.iter().position(|row| row.active))
            .unwrap_or(0);
        self.efforts = efforts;
        self.fixed = fixed;
        self.unavailable = unavailable;
        self.favourites = favourites;
        self.hold = hold;
        self.rows = rows;
        // A tab the rail no longer shows, as Self-hosted with no served
        // row, gives way to Claude's, whose CLI runs a served model.
        if !rail_tabs(&self.rows).contains(&self.tab) {
            self.tab = Tab::Origin(Origin::Provider(Provider::Claude));
        }
        self.selected = previous
            .and_then(|consequence| self.rows.iter().position(|row| row.consequence == consequence))
            .or_else(|| self.rows.iter().position(|row| row.active))
            .unwrap_or(0);
        self.list(cx);
    }

    /// The favourites changed: list again by them.
    fn favourites_changed(&mut self, favourites: Vec<FavouriteModel>, cx: &mut Context<Self>) {
        self.favourites = favourites;
        self.list(cx);
    }

    /// Re-list the rows for the tab or the search, the cursor kept on its
    /// row while it is listed, else on the first.
    fn list(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        self.shown = if query.is_empty() {
            tab_rows(&self.rows, self.tab, &self.favourites)
        } else {
            ranked(&self.rows, &query, &self.favourites)
        };
        if !self.shown.contains(&self.selected) {
            self.selected = self
                .shown
                .iter()
                .copied()
                .find(|at| self.rows[*at].active)
                .or_else(|| self.shown.first().copied())
                .unwrap_or(0);
        }
        self.revealed.set(false);
        cx.notify();
    }

    /// The search line moved: list what matches across every Provider, the
    /// keyboard back on the list.
    fn searched(&mut self, cx: &mut Context<Self>) {
        self.column = Column::List;
        self.list(cx);
    }

    /// Show `tab`'s models.
    pub(super) fn show_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.column = Column::List;
        self.list(cx);
    }

    /// ↑ / ↓: the cursor down the list or the column, held at the ends.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        match self.column {
            Column::List => {
                let Some(last) = self.shown.len().checked_sub(1) else {
                    return;
                };
                let at = self.shown.iter().position(|row| *row == self.selected).unwrap_or(0);
                let next = (at as isize + delta).clamp(0, last as isize) as usize;
                self.selected = self.shown[next];
            }
            Column::Reasoning => {
                let Some(last) = self.efforts.len().checked_sub(1) else {
                    return;
                };
                self.effort_cursor =
                    (self.effort_cursor as isize + delta).clamp(0, last as isize) as usize;
            }
        }
        if let Some(at) = self.shown.iter().position(|row| *row == self.selected) {
            self.scroll.scroll_to_item(self.child_of(at, cx));
        }
        cx.notify();
    }

    /// Which of the list's children the `place`th row shown is: after
    /// every title row over it.
    fn child_of(&self, place: usize, cx: &gpui::App) -> usize {
        let searching = !self.query(cx).is_empty();
        let titles = server_titles(&self.rows, &self.shown, self.tab, searching);
        place + titles.iter().filter(|(over, _)| *over <= place).count()
    }

    /// ↵: pick the cursor's model, or its rung. An empty list has no
    /// cursor, so nothing is picked.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        let picked = match self.column {
            Column::List => self.shown.contains(&self.selected).then_some(Picked::Model(self.selected)),
            Column::Reasoning => Some(Picked::Rung(self.effort_cursor)),
        };
        if let Some(picked) = picked {
            cx.emit(ModelPickerEvent::Pick(picked));
        }
    }

    /// ←: from the column back to the list; on the list with nothing
    /// typed, the rail's tab above. Otherwise the line's caret moves.
    fn left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.column == Column::Reasoning {
            self.column = Column::List;
            cx.notify();
            return;
        }
        if !self.query(cx).is_empty() {
            window.dispatch_action(Box::new(ferrite_pane::composer::Left), cx);
            return;
        }
        let tabs = rail_tabs(&self.rows);
        let at = tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        let tab = tabs[(at + tabs.len() - 1) % tabs.len()];
        self.show_tab(tab, cx);
    }

    /// →: at the line's end, into the Reasoning column — picking the
    /// cursor's model first when it is not the one in force, so the column
    /// shows its rungs (T3's).
    fn right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.column == Column::Reasoning {
            return;
        }
        let search = self.search.read(cx);
        if search.cursor() < search.text().len() {
            window.dispatch_action(Box::new(ferrite_pane::composer::Right), cx);
            return;
        }
        let row = self.selected;
        if self.rows.get(row).is_some_and(|row| !row.active && !row.inert) {
            cx.emit(ModelPickerEvent::Pick(Picked::Model(row)));
        } else {
            self.column = Column::Reasoning;
            cx.notify();
        }
    }

    /// The primary chord with N: pick the Nth listed model (T3's `modelPicker.jump.N`).
    fn jump(&mut self, nth: usize, cx: &mut Context<Self>) {
        let Some(row) = self.shown.iter().copied().filter(|at| !self.rows[*at].inert).nth(nth)
        else {
            return;
        };
        cx.emit(ModelPickerEvent::Pick(Picked::Model(row)));
    }

    /// The root made `picked`: the cursor goes to it and the keyboard into
    /// the column. What it picks, unless it picks nothing.
    fn take(&mut self, picked: Picked, cx: &mut Context<Self>) -> Option<Consequence> {
        let consequence = match picked {
            Picked::Model(row) => {
                let consequence = self.rows.get(row).filter(|row| !row.inert)?.consequence.clone();
                self.selected = row;
                consequence
            }
            Picked::Rung(at) => {
                let consequence = self.efforts.get(at).filter(|row| !row.inert)?.consequence.clone();
                self.effort_cursor = at;
                consequence
            }
        };
        self.column = Column::Reasoning;
        cx.notify();
        Some(consequence)
    }

    /// The rail, the prototype's: a row per tab, the shown one lit; a
    /// Provider that cannot serve stands dim, its reason its tooltip, as
    /// does Self-hosted with Claude's, whose CLI runs a served model.
    fn rail(&self, cx: &mut Context<Self>) -> Div {
        let mut rail = div()
            .debug_selector(|| "model-picker-rail".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(MODEL_PICKER_RAIL_W))
            .mr(px(S2))
            .pr(px(S2))
            .border_r_1()
            .border_color(LINE);
        for tab in rail_tabs(&self.rows) {
            let (word, item) = match tab {
                Tab::Favourites => ("favourites", MenuItem::new("Favourites")),
                Tab::Origin(origin) => {
                    let runs = match origin {
                        Origin::Provider(provider) => provider,
                        Origin::SelfHosted => Provider::Claude,
                    };
                    let item = MenuItem::new(origin.title());
                    let item = match self.unavailable.iter().find(|(p, _)| *p == runs) {
                        Some((_, why)) => item.disabled_because(why.clone()),
                        None => item,
                    };
                    (origin.word(), item)
                }
            };
            let selector = format!("model-picker-rail-{word}");
            let live = !item.disabled;
            rail = rail.child(
                ferrite_ui::menu::item_row(SharedString::from(selector.clone()), &item, self.tab == tab, false)
                    .debug_selector(move || selector.clone())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |picker, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if live {
                                picker.show_tab(tab, cx);
                            }
                        }),
                    ),
            );
        }
        rail
    }

    /// The prototype's `.msearch`: `ROW + S1` high across the picker, the
    /// search mark and the line `S4` apart over a `LINE` rule.
    fn search_line(&self, searching: bool) -> Div {
        div()
            .debug_selector(|| "model-picker-search".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S4))
            .h(px(ROW + S1))
            .px(px(S4))
            .mb(px(S2))
            .border_b_1()
            .border_color(LINE)
            .child(ferrite_ui::icons::icon(ferrite_ui::icons::SEARCH, ICON_SM, TEXT))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .text_size(px(T_SM))
                    .when(!searching, |line| {
                        line.child(
                            div()
                                .absolute()
                                .left_0()
                                .text_color(rgb(TEXT_3))
                                .child("Search models..."),
                        )
                    })
                    .child(div().w_full().child(self.search.clone())),
            )
    }

    /// Whether picking `row` hands the Thread over: it runs on something
    /// other than what the first prompt fixed.
    pub(super) fn hands_over(&self, row: &Row) -> bool {
        row_choice(row).zip(self.fixed.as_ref()).is_some_and(|(choice, fixed)| {
            Backend::of(choice.provider, choice.model.as_deref()) != *fixed
        })
    }

    fn list_column(&self, searching: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut rows = div()
            .id("model-picker-rows")
            .debug_selector(|| "model-picker-list".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        if !self.revealed.replace(true) {
            if let Some(at) = self.shown.iter().position(|row| *row == self.selected) {
                self.scroll.scroll_to_item(self.child_of(at, cx));
            }
        }
        let favourites_tab = self.tab == Tab::Favourites && !searching;
        let mut titles = server_titles(&self.rows, &self.shown, self.tab, searching).into_iter().peekable();
        for (place, at) in self.shown.iter().copied().enumerate() {
            if let Some((_, server)) = titles.next_if(|(over, _)| *over == place) {
                let selector = format!("model-picker-server-{server}");
                rows = rows.child(
                    ferrite_ui::menu::section(server.to_string(), None, None).debug_selector(move || selector.clone()),
                );
            }
            let row = &self.rows[at];
            let origin = row_origin(row);
            let favourite = is_favourite(&self.favourites, row);
            rows = rows.child(model_row(
                place,
                at,
                row,
                ModelRowFace {
                    origin,
                    cursor: self.selected == at,
                    favourite,
                    star_shown: favourite && !favourites_tab,
                    note: self.hands_over(row).then_some("handover"),
                    // A served model's detail is its server: the id keeps
                    // the row's width, which a long one needs.
                    why: self.hold.map(SharedString::from).or_else(|| {
                        (!row.detail.is_empty()).then(|| row.detail.clone())
                    }),
                },
                cx,
            ));
        }
        if self.shown.is_empty() {
            rows = rows.child(ferrite_ui::menu::note(if favourites_tab {
                "No favourites yet"
            } else {
                "No models found"
            }));
        }
        rows
    }

    /// The effort ladder, the prototype's last column: the rung in force
    /// lit, or the cursor's while the keyboard is here.
    fn reasoning(&self, cx: &mut Context<Self>) -> Div {
        let mut column = div()
            .debug_selector(|| "model-picker-reasoning".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(REASONING_W))
            .ml(px(S2))
            .pl(px(S2))
            .border_l_1()
            .border_color(LINE);
        if self.efforts.is_empty() {
            column = column.child(ferrite_ui::menu::note("No effort levels"));
        }
        for (at, rung) in self.efforts.iter().enumerate() {
            let selector = format!("model-picker-effort-{at}");
            let lit = match self.column {
                Column::Reasoning => self.effort_cursor == at,
                Column::List => rung.active,
            };
            let item = MenuItem::new(rung.name.clone()).disabled(rung.inert);
            let why = (!rung.detail.is_empty()).then(|| rung.detail.clone());
            column = column.child(
                ferrite_ui::menu::item_row(SharedString::from(selector.clone()), &item, lit, false)
                    .debug_selector(move || selector.clone())
                    .when_some(why, |row, why| row.tooltip(ferrite_ui::menu::tooltip(why)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ModelPickerEvent::Pick(Picked::Rung(at)));
                        }),
                    ),
            );
        }
        column
    }

    /// How tall the columns stand: the rail, the ladder or the longest
    /// tab, whichever lists most, so neither a tab nor a search resizes
    /// the picker. A longer search scrolls, as does anything past
    /// `MENU_MAX_H`.
    fn columns_h(&self) -> f32 {
        let tabs = rail_tabs(&self.rows);
        let tab_h = |tab: Tab| {
            let shown = tab_rows(&self.rows, tab, &self.favourites);
            let titles = server_titles(&self.rows, &shown, tab, false).len();
            shown.len() as f32 * ROW + titles as f32 * ferrite_ui::menu::SECTION_H
        };
        let tallest = tabs
            .iter()
            .map(|tab| tab_h(*tab))
            .chain([tabs.len() as f32 * ROW, self.efforts.len() as f32 * ROW, ROW])
            .fold(0., f32::max);
        tallest.min(MENU_MAX_H)
    }
}

/// The picker's body: the search line over the rail (unless a search lists
/// every Provider), the list and the Reasoning column. Its keys answer
/// here, where the search line holds the keyboard; esc goes on to the slot.
impl Render for ModelPickerView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = !self.query(cx).is_empty();
        div()
            .debug_selector(|| "model-picker-body".into())
            .flex()
            .flex_col()
            .on_action(cx.listener(|picker, _: &Up, _, cx| picker.step(-1, cx)))
            .on_action(cx.listener(|picker, _: &Down, _, cx| picker.step(1, cx)))
            .on_action(cx.listener(|picker, _: &Confirm, _, cx| picker.confirm(cx)))
            .on_action(cx.listener(|picker, _: &Left, window, cx| picker.left(window, cx)))
            .on_action(cx.listener(|picker, _: &Right, window, cx| picker.right(window, cx)))
            .on_action(cx.listener(|picker, _: &Jump1, _, cx| picker.jump(0, cx)))
            .on_action(cx.listener(|picker, _: &Jump2, _, cx| picker.jump(1, cx)))
            .on_action(cx.listener(|picker, _: &Jump3, _, cx| picker.jump(2, cx)))
            .on_action(cx.listener(|picker, _: &Jump4, _, cx| picker.jump(3, cx)))
            .on_action(cx.listener(|picker, _: &Jump5, _, cx| picker.jump(4, cx)))
            .on_action(cx.listener(|picker, _: &Jump6, _, cx| picker.jump(5, cx)))
            .on_action(cx.listener(|picker, _: &Jump7, _, cx| picker.jump(6, cx)))
            .on_action(cx.listener(|picker, _: &Jump8, _, cx| picker.jump(7, cx)))
            .on_action(cx.listener(|picker, _: &Jump9, _, cx| picker.jump(8, cx)))
            .child(self.search_line(searching))
            .child(
                div()
                    .flex()
                    .h(px(self.columns_h()))
                    .when(!searching, |columns| columns.child(self.rail(cx)))
                    .child(self.list_column(searching, cx))
                    .child(self.reasoning(cx)),
            )
    }
}

/// How one model row reads, beyond the row itself.
struct ModelRowFace {
    /// Whose mark leads it: its Provider's badge, or the server glyph.
    origin: Option<Origin>,
    cursor: bool,
    favourite: bool,
    /// A favourite's star stands at rest, but in Favourites, where every
    /// row is one; any other shows under the pointer.
    star_shown: bool,
    /// The muted word after the name (`handover`).
    note: Option<&'static str>,
    /// The tooltip: why the row is dead for now, else what the model is.
    why: Option<SharedString>,
}

/// A model row, the prototype's: the Provider's badge or the server glyph,
/// the name, the tick on the model in force; the star at its right.
fn model_row(
    place: usize,
    at: usize,
    row: &Row,
    face: ModelRowFace,
    cx: &mut Context<ModelPickerView>,
) -> AnyElement {
    let id = SharedString::from(format!("model-picker-row-{place}"));
    let selector = id.to_string();
    let star_selector = format!("model-picker-star-{place}");
    let starred = row_choice(row).cloned();
    let live = !row.inert;
    let ink = match (live, face.cursor) {
        (false, _) => TEXT_3,
        (true, true) => TEXT,
        (true, false) => TEXT_2,
    };
    let star = div()
        .id(SharedString::from(star_selector.clone()))
        .debug_selector(move || star_selector.clone())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(MARK))
        .rounded(px(R_CTL))
        .when(!face.star_shown, |star| {
            star.opacity(0.).group_hover(id.clone(), |style| style.opacity(1.))
        })
        .hover_control(format!("model-picker-star-{place}"))
        .tooltip(ferrite_ui::menu::tooltip(if face.favourite {
            "Remove from favourites"
        } else {
            "Add to favourites"
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(choice) = starred.clone() {
                    cx.emit(ModelPickerEvent::Favourite(choice));
                }
            }),
        )
        .child(ferrite_ui::icons::icon(
            ferrite_ui::icons::STAR,
            ICON_SM,
            if face.favourite { WARN } else { ink },
        ));
    let face_row = ferrite_ui::menu::row_frame(face.cursor && live)
        .group(id.clone())
        .debug_selector(move || selector.clone())
        .text_color(rgb(ink))
        .children(face.origin.map(Origin::badge))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(S4))
                .child(div().min_w_0().truncate().child(row.name.clone()))
                .children(face.note.map(|note| {
                    div().flex_shrink_0().text_size(px(T_SM)).text_color(rgb(TEXT_3)).child(note)
                })),
        )
        .child(star)
        .when(row.active, |row| {
            row.child(ferrite_ui::icons::icon(ferrite_ui::icons::TICK, ICON_SM, ink))
        });
    ferrite_ui::menu::with_role(id, face_row, face.cursor, live)
        .when_some(face.why, |row, why| row.tooltip(ferrite_ui::menu::tooltip(why)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(ModelPickerEvent::Pick(Picked::Model(at)));
            }),
        )
        .into_any_element()
}

impl CockpitView {
    /// The model chip's door: the picker on its model list.
    pub(super) fn open_provider_picker(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.open_model_picker(Target::Pane(PaneIdentity::Thread(thread)), Column::List, cx);
    }

    /// `/effort`'s and the palette's door: the same picker, the keyboard in
    /// its Reasoning column.
    pub(super) fn open_effort_picker(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.open_model_picker(Target::Pane(PaneIdentity::Thread(thread)), Column::Reasoning, cx);
    }

    pub(super) fn model_picker_open(&self, pane: PaneIdentity) -> bool {
        self.model_picker().is_some_and(|open| open.pane() == Some(pane))
    }

    /// The Coordinator's model chip's door: the picker opens, or shuts.
    pub(super) fn toggle_coordinator_picker(&mut self, chip: Trigger, card: Trigger, cx: &mut Context<Self>) {
        if self.coordinator_picker_open() {
            self.close_popup(cx);
        } else {
            self.open_model_picker(Target::Coordinator { chip, card }, Column::List, cx);
        }
    }

    pub(super) fn coordinator_picker_open(&self) -> bool {
        self.model_picker()
            .is_some_and(|open| matches!(open.target, Target::Coordinator { .. }))
    }

    /// The open picker's view, for a test to read.
    #[cfg(test)]
    pub(super) fn model_picker_view<'a>(&self, cx: &'a gpui::App) -> Option<&'a ModelPickerView> {
        self.model_picker().map(|open| open.view.read(cx))
    }

    /// Open the picker for `target` (a Thread's, a draft's band, or the
    /// Coordinator's), the keyboard in `column`.
    pub(super) fn open_model_picker(&mut self, target: Target, column: Column, cx: &mut Context<Self>) {
        let Some(inputs) = self.model_picker_inputs(&target, cx) else {
            return;
        };
        let view = cx.new(|cx| ModelPickerView::new(column, inputs, cx));
        cx.subscribe(&view, Self::on_model_picker_event).detach();
        self.show_popup(Popup::ModelPicker(ModelPicker { target, view }), cx);
    }

    /// Derive the open picker again from what stands now — after a pick,
    /// an announcement, a turn starting or ending — keeping its tab, its
    /// search, its column and its cursor's row.
    pub(super) fn rebuild_model_picker(&mut self, cx: &mut Context<Self>) {
        let Some((target, view)) = self.model_picker().map(|open| (open.target.clone(), open.view.clone())) else {
            return;
        };
        match self.model_picker_inputs(&target, cx) {
            Some(inputs) => view.update(cx, |picker, cx| picker.fill(inputs, cx)),
            None => {
                self.close_popup(cx);
            }
        }
    }

    /// What the picker lists for `target`: every Provider's models and the
    /// Reasoning column's rungs for the Thread, the draft's binding or the
    /// Coordinator, held while a Thread's turn runs (`tuning_hold`), the
    /// Providers whose CLI is missing, and the favourites.
    fn model_picker_inputs(&self, target: &Target, cx: &gpui::App) -> Option<ModelPickerInputs> {
        let (mut rows, mut efforts, current, fixed, hold) = match *target {
            Target::Pane(PaneIdentity::Thread(thread)) => {
                let open = self.cockpit.read(cx).thread(thread)?;
                let current = open.provider();
                let chosen = open.model().map(str::to_string);
                let serving = open.transcript().model().map(str::to_string);
                let locked = open.first_prompt_sent();
                let (rows, _) = self.provider_rows(
                    thread.machine(),
                    current,
                    chosen.as_deref(),
                    serving.as_deref(),
                    locked,
                    Consequence::Provision,
                    cx,
                );
                let efforts = self
                    .effort_ladder(thread, cx)
                    .map(|(steps, _, chosen)| {
                        effort_rows(steps, chosen, |level| Consequence::Effort(Some(level)))
                    })
                    .unwrap_or_default();
                (
                    self.listable(thread.machine(), rows, current, serving.as_deref(), cx),
                    efforts,
                    Origin::of(current, chosen.as_deref()),
                    locked.then(|| Backend::of(current, chosen.as_deref())),
                    tuning_hold(&open),
                )
            }
            Target::Pane(pane @ PaneIdentity::Draft(_)) => {
                let index = self.index_of(pane)?;
                let draft = self.panes[index].read(cx).draft()?;
                let choice = draft.binding.provider();
                let current = choice.provider;
                let model = choice.model.clone();
                let machine = draft.binding.project().machine();
                let (rows, _) = self.provider_rows(machine, current, model.as_deref(), None, false, |choice| {
                    Consequence::Band(BandChoice::Provider(choice))
                }, cx);
                let efforts = self
                    .draft_effort_ladder(index, cx)
                    .map(|(steps, _, chosen)| {
                        effort_rows(steps, chosen, |level| {
                            Consequence::Band(BandChoice::Effort(Some(level)))
                        })
                    })
                    .unwrap_or_default();
                let opens = Origin::of(current, model.as_deref());
                (self.listable(machine, rows, current, None, cx), efforts, opens, None, None)
            }
            // A pick re-aims it as a Thread's does (`Provision`, `Effort`):
            // it runs on nothing yet, so nothing holds or hands over.
            Target::Coordinator { .. } => {
                let machine = self.factory_project()?.machine();
                let Agent { provider, model, effort } = self.coordinator_agent(cx);
                let (rows, _) = self.provider_rows(
                    machine,
                    provider,
                    model.as_deref(),
                    None,
                    false,
                    Consequence::Provision,
                    cx,
                );
                let announced = self.cockpit.read(cx).model_catalog(machine, provider);
                let efforts = effort_ladder_of(effort.as_deref(), None, provider, model.as_deref(), &announced)
                    .map(|(steps, _, chosen)| {
                        effort_rows(steps, chosen, |level| Consequence::Effort(Some(level)))
                    })
                    .unwrap_or_default();
                let opens = Origin::of(provider, model.as_deref());
                (self.listable(machine, rows, provider, None, cx), efforts, opens, None, None)
            }
        };
        Self::hold_tuning_rows(&mut rows, hold);
        Self::hold_tuning_rows(&mut efforts, hold);
        let unavailable = Provider::ALL
            .into_iter()
            .filter_map(|provider| {
                matches!(
                    self.cli_updates.state(provider),
                    crate::cli_updates::State::Current(ferrite_core::cli_update::Status::Missing)
                )
                .then(|| {
                    (
                        provider,
                        format!("{} is not installed", crate::cli_updates::name(provider)).into(),
                    )
                })
            })
            .collect();
        Some(ModelPickerInputs {
            rows,
            efforts,
            current,
            fixed,
            hold,
            unavailable,
            favourites: self.prefs.settings.favourite_models.clone(),
        })
    }

    /// `provider_rows` as the list shows them: no section titles (the rail
    /// and each row's mark name the Provider), and the CLI's own `Default`
    /// only while nothing else can carry the ✓ — a known serving model
    /// takes it instead (Claude's model menu).
    fn listable(
        &self,
        machine: ferrite_core::MachineId,
        rows: Vec<Row>,
        current: Provider,
        serving: Option<&str>,
        cx: &gpui::App,
    ) -> Vec<Row> {
        let mut rows: Vec<Row> = rows
            .into_iter()
            .filter(|row| row_choice(row).is_some())
            .collect();
        let of_current = |row: &Row| row_choice(row).is_some_and(|choice| choice.provider == current);
        let Some(default) = rows
            .iter()
            .position(|row| of_current(row) && row_choice(row).is_some_and(|c| c.model.is_none()))
        else {
            return rows;
        };
        let serving_row = serving
            .and_then(|serving| {
                self.cockpit
                    .read(cx)
                    .model_catalog(machine, current)
                    .into_iter()
                    .find(|model| model.value != "default" && model.is(serving))
            })
            .and_then(|model| {
                rows.iter().position(|row| {
                    of_current(row)
                        && row_choice(row).and_then(|c| c.model.as_deref()) == Some(model.value.as_str())
                })
            });
        let active = rows[default].active;
        if !active || serving_row.is_some() {
            if let Some(serving_row) = serving_row.filter(|_| active) {
                rows[serving_row].active = true;
            }
            rows.remove(default);
        }
        rows
    }

    /// What the picker up said. One fading out says nothing.
    fn on_model_picker_event(
        &mut self,
        view: Entity<ModelPickerView>,
        event: &ModelPickerEvent,
        cx: &mut Context<Self>,
    ) {
        if self.model_picker().is_none_or(|open| open.view != view) {
            return;
        }
        match event {
            ModelPickerEvent::Pick(picked) => self.pick_in_model_picker(*picked, cx),
            ModelPickerEvent::Favourite(choice) => self.toggle_favourite(choice, cx),
        }
    }

    /// Make `picked` (a model row, or a rung of the Reasoning column): the
    /// Thread re-aimed — or the draft's band choice made — and the picker
    /// kept open on it, the keyboard in its column. A turn that began since
    /// the picker drew holds every row instead.
    pub(super) fn pick_in_model_picker(&mut self, picked: Picked, cx: &mut Context<Self>) {
        let Some((target, view)) = self.model_picker().map(|open| (open.target.clone(), open.view.clone())) else {
            return;
        };
        if self.picker_held(&target, cx) {
            self.rebuild_model_picker(cx);
            return;
        }
        let Some(consequence) = view.update(cx, |picker, cx| picker.take(picked, cx)) else {
            return;
        };
        self.apply_picker_choice(&target, consequence, cx);
        self.rebuild_model_picker(cx);
    }

    /// A turn started, or a change still waits on the provider: a visible
    /// choice must not become a certain refusal in the transcript.
    fn picker_held(&self, target: &Target, cx: &gpui::App) -> bool {
        let Target::Pane(pane) = target else {
            return false;
        };
        pane.thread().is_some_and(|thread| {
            self.cockpit
                .read(cx)
                .thread(thread)
                .and_then(|thread| tuning_hold(&thread))
                .is_some()
        })
    }

    fn apply_picker_choice(&mut self, target: &Target, choice: Consequence, cx: &mut Context<Self>) {
        let pane = match target {
            Target::Pane(pane) => *pane,
            Target::Coordinator { .. } => {
                let mut agent = self.coordinator_agent(cx);
                match choice {
                    Consequence::Provision(choice) => {
                        if choice.provider != agent.provider {
                            agent.effort = None;
                        }
                        agent.provider = choice.provider;
                        agent.model = choice.model;
                    }
                    Consequence::Effort(effort) => agent.effort = effort,
                    _ => return,
                }
                self.aim_coordinator(agent, cx);
                return;
            }
        };
        match (choice, pane.thread()) {
            (Consequence::Provision(choice), Some(thread)) => self.pick_provider(thread, choice, cx),
            (Consequence::Effort(effort), Some(thread)) => self.pick_effort(thread, effort, cx),
            (Consequence::Band(choice), None) => {
                let Some(index) = self.index_of(pane) else {
                    return;
                };
                self.focus_pane(index, cx);
                let composer = self.panes[index].read(cx).composer.clone();
                self.pick_band(&choice, &composer, cx);
            }
            _ => {}
        }
    }

    /// A row's star: the model joins Favourites, or leaves them, saved at
    /// once.
    fn toggle_favourite(&mut self, choice: &ProviderChoice, cx: &mut Context<Self>) {
        self.change_settings(
            |settings| settings.toggle_favourite(choice.provider, favourite_value(choice)),
            cx,
        );
        let favourites = self.prefs.settings.favourite_models.clone();
        if let Some(open) = self.model_picker() {
            open.view
                .clone()
                .update(cx, |picker, cx| picker.favourites_changed(favourites, cx));
        }
    }

    /// Esc on the picker's search line: the slot's.
    pub(super) fn register_model_picker_actions(&self, root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|view, _: &Dismiss, _, cx| {
            view.close_popup(cx);
        }))
    }

    /// The picker, hung from its Pane's Composer (or the Coordinator's
    /// opening box) as the prototype hangs it from the foot: its right edge
    /// the send button and `S4` in from the box's, its foot `S2` into the
    /// foot's top; kept inside the window. It waits a frame for the box to
    /// be laid out.
    pub(super) fn model_picker_element(
        &self,
        open: &ModelPicker,
        face: popups::Face,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let card = match &open.target {
            Target::Pane(pane) => {
                let index = self.index_of(*pane)?;
                self.panes[index].read(cx).geometry.get().composer
            }
            Target::Coordinator { card, .. } => card.bounds(),
        };
        let Some(card) = card else {
            ferrite_ui::motion::request_frame(window);
            return None;
        };
        let viewport = f32::from(window.viewport_size().width);
        let surface = ferrite_ui::components::floating_surface()
            .debug_selector(|| "model-picker".into())
            .w(px(MODEL_PICKER_W.min(viewport - 2. * WINDOW_PAD)))
            .overflow_hidden()
            .child(ferrite_ui::art::wash(ferrite_ui::theme::ART.pop))
            .child(open.view.clone());
        let corner = gpui::point(
            card.right() - px(S4 + CTL + S4),
            card.bottom() - px(BAR_LG - S2),
        );
        Some(
            anchored()
                .anchor(gpui::Anchor::BottomRight)
                .position(corner)
                .snap_to_window_with_margin(px(WINDOW_PAD))
                .child(self.popup_face(
                    face,
                    "model-picker-in",
                    surface,
                    ferrite_ui::motion::Opens::Up,
                    cx,
                ))
                .into_any_element(),
        )
    }
}

/// The Reasoning column's rungs: the model's ladder in title case, the
/// level in force `active`, each rung's line its tooltip.
fn effort_rows(
    steps: Vec<String>,
    chosen: Option<usize>,
    pick: impl Fn(String) -> Consequence,
) -> Vec<Row> {
    steps
        .into_iter()
        .enumerate()
        .map(|(at, step)| {
            Row {
                row: pane::MenuRow {
                    insert: SharedString::default(),
                    name: effort_title(&step).into(),
                    detail: effort_detail(&step).into(),
                    prose_detail: true,
                    inert: false,
                },
                active: chosen == Some(at),
                consequence: pick(step),
            }
        })
        .collect()
}

/// What a typed `/effort` or `/model` line asked for.
pub(super) enum Tuning {
    Effort(Option<String>),
    Model(Option<String>),
}

/// A model's effort ladder: its wire values, the words the chip prints,
/// and the step in force (`effort_in_force`). `None` for a model that
/// takes no effort.
pub(super) fn effort_ladder_of(
    chosen: Option<&str>,
    saved: Option<&str>,
    provider: Provider,
    model: Option<&str>,
    announced: &[ferrite_core::ModelInfo],
) -> Option<(Vec<String>, Vec<SharedString>, Option<usize>)> {
    let steps = ferrite_core::models::efforts_for(provider, model, announced);
    if steps.is_empty() {
        return None;
    }
    let labels: Vec<SharedString> = steps.iter().map(|step| effort_chip_label(step)).collect();
    let current = effort_in_force(chosen, saved, provider, model, announced);
    let chosen = current.and_then(|current| labels.iter().position(|label| *label == current));
    Some((steps, labels, chosen))
}

pub(super) fn effort_detail(effort: &str) -> &'static str {
    match effort {
        "minimal" => "the least reasoning the model allows",
        "low" => "fast responses, lighter reasoning",
        "medium" => "balances speed and depth for everyday tasks",
        "high" => "greater depth for complex problems",
        "xhigh" => "extra depth for the hardest problems",
        "max" => "maximum depth, slowest",
        "ultra" => "maximum reasoning with automatic delegation",
        _ => "",
    }
}

impl CockpitView {
    /// Keep the current checkmark and catalog inspectable while choices
    /// cannot be applied: every row disabled, the reason (`Popover::hold`)
    /// in their tooltips (SPEC §5.5).
    pub(super) fn hold_tuning_rows(rows: &mut [Row], hold: Option<&'static str>) {
        if hold.is_some() {
            for row in rows.iter_mut() {
                row.row.inert = true;
            }
        }
    }

    /// The sectioned rows every model picker shows — the Composer's and
    /// the draft band's alike. `chosen` is the standing choice (None = the
    /// Provider's default), `serving` what the Session's Init named. The
    /// ✓ lands on the chosen row, else on the row serving; the arrows
    /// start there, so a bare ↵ keeps everything as it is.
    pub(super) fn provider_rows(
        &self,
        machine: ferrite_core::MachineId,
        current: Provider,
        chosen: Option<&str>,
        serving: Option<&str>,
        locked: bool,
        consequence: impl Fn(ProviderChoice) -> Consequence,
        cx: &gpui::App,
    ) -> (Vec<Row>, usize) {
        let mut rows: Vec<Row> = Vec::new();
        let mut selected = None;
        for provider in Provider::ALL {
            // After the first prompt the other Provider is a handover, not
            // a swap: its rows stay live and its section says what a pick
            // does — a fresh conversation there, the earlier one carried
            // over as context.
            let handover = locked && provider != current;
            let fixed = false;
            rows.push(Row {
                row: pane::MenuRow {
                    insert: SharedString::default(),
                    name: SharedString::from(ferrite_ui::provider::title(provider)),
                    detail: SharedString::from(if handover { "handover" } else { "" }),
                    prose_detail: true,
                    inert: true,
                },
                active: false,
                consequence: Consequence::Inert,
            });
            let mut catalog = ferrite_core::models::menu(
                self.cockpit.read(cx).model_catalog(machine, provider),
                chosen.filter(|_| provider == current),
            );
            if provider == current {
                if let Some(chosen) = chosen {
                    if !catalog.iter().any(|row| row.is(chosen)) {
                        catalog.push(ferrite_core::ModelInfo::bare(chosen));
                    }
                }
            }
            for model in catalog {
                let active = provider == current
                    && match chosen {
                        Some(chosen) => model.value == chosen,
                        None => {
                            model.value == "default"
                                || (serving.is_some_and(|serving| model.is(serving))
                                    && !self
                                        .cockpit
                                        .read(cx)
                                        .model_catalog(machine, provider)
                                        .iter()
                                        .any(|row| row.value == "default"))
                        }
                    };
                if active {
                    selected = Some(rows.len());
                }
                // The picker's voice (the prototype's `#picker`): the CLI's
                // own default reads `Default`; every other model is named
                // as the footer names it (`Opus 5.5`, no `(1M)`: one name
                // for one model), the context left to its description;
                // every description lowercase-first.
                let name = if model.value == "default" {
                    "Default".to_string()
                } else {
                    ferrite_core::models::footer_name(
                        provider,
                        Some(&model.value),
                        std::slice::from_ref(&model),
                    )
                };
                rows.push(Row {
                    row: pane::MenuRow {
                        insert: SharedString::default(),
                        name: SharedString::from(name),
                        // A served model's line is its server's name.
                        detail: SharedString::from(match &model.endpoint {
                            Some(server) => server.clone(),
                            None => ferrite_core::models::groom_detail(&model.detail),
                        }),
                        prose_detail: true,
                        inert: fixed,
                    },
                    active,
                    consequence: if fixed {
                        Consequence::Inert
                    } else {
                        consequence(ProviderChoice {
                            provider,
                            // The Provider's own default is the absence of
                            // a choice, never the word on the wire.
                            model: Some(model.value.clone()).filter(|value| value != "default"),
                        })
                    },
                });
            }
        }
        let selected =
            selected.unwrap_or_else(|| rows.iter().position(|row| !row.inert).unwrap_or(0));
        (rows, selected)
    }

    /// A model-row pick uses the current Provider's live model control;
    /// another Provider is `set_provider`'s pre-prompt swap or handover.
    /// A refusal changed nothing, and the core's own words land in this
    /// Thread's transcript.
    pub(super) fn pick_provider(&mut self, thread: ThreadKey, choice: ProviderChoice, cx: &mut Context<Self>) {
        let same_provider = self
            .cockpit
            .read(cx)
            .thread(thread)
            .is_some_and(|open| open.provider() == choice.provider);
        let asked = if same_provider {
            self.cockpit.update(cx, |cockpit, _| cockpit.set_model(thread, choice.model))
        } else {
            self.cockpit.update(cx, |cockpit, _| cockpit.set_provider(thread, choice))
        };
        self.when_tuned(thread, asked, "model", cx);
    }

    /// What follows a model or effort pick's answer: a refusal changed
    /// nothing, and says so in the Thread.
    pub(super) fn when_tuned(
        &mut self,
        thread: ThreadKey,
        asked: ferrite_client::cockpit::Ask<()>,
        what: &'static str,
        cx: &mut Context<Self>,
    ) {
        self.when_answered(
            asked,
            move |view, answered, cx| {
                if let Err(error) = answered {
                    view.cockpit
                        .update(cx, |cockpit, _| cockpit.say(thread, format!("{what} unchanged: {error}")));
                }
                view.facts.acted(view.cockpit.read(cx), thread);
                cx.notify();
            },
            cx,
        );
    }

    /// Discovery can finish while a picker is open. Rebuild its rows and
    /// preserve the highlighted choice by value, even if row order changes.
    pub(super) fn refresh_model_picker(&mut self, cx: &mut Context<Self>) {
        self.rebuild_model_picker(cx);
    }

    /// A typed `/effort <level>` or `/model <name>` the cockpit itself can
    /// honour: the level is on the model's ladder (or `default`), the name
    /// matches a catalog row by value or display name. Anything else is
    /// None and goes to the provider as text.
    pub(super) fn typed_tuning(&self, thread: ThreadKey, text: &str, cx: &gpui::App) -> Option<Tuning> {
        let open = self.cockpit.read(cx).thread(thread)?;
        let mut words = text.split_whitespace();
        let command = words.next()?;
        let argument = words.next()?;
        if words.next().is_some() {
            return None;
        }
        let argument = argument.to_ascii_lowercase();
        match command {
            "/effort" => {
                if argument == "default" {
                    return Some(Tuning::Effort(None));
                }
                let ladder = ferrite_core::models::efforts_for(
                    open.provider(),
                    open.model(),
                    open.models(),
                );
                ladder
                    .into_iter()
                    .find(|level| level.eq_ignore_ascii_case(&argument))
                    .map(|level| Tuning::Effort(Some(level)))
            }
            "/model" => {
                if argument == "default" {
                    return Some(Tuning::Model(None));
                }
                self.cockpit
                    .read(cx)
                    .model_catalog(thread.machine(), open.provider())
                    .into_iter()
                    .find(|row| {
                        row.value.eq_ignore_ascii_case(&argument)
                            || row.display.eq_ignore_ascii_case(&argument)
                            || row.is(&argument)
                    })
                    .map(|row| Tuning::Model(Some(row.value).filter(|value| value != "default")))
            }
            _ => None,
        }
    }

    /// The model's effort ladder for `thread` (`effort_ladder_of`).
    pub(super) fn effort_ladder(
        &self,
        thread: ThreadKey,
        cx: &gpui::App,
    ) -> Option<(Vec<String>, Vec<SharedString>, Option<usize>)> {
        let open = self.cockpit.read(cx).thread(thread)?;
        let provider = open.provider();
        effort_ladder_of(
            open.effort(),
            self.prefs.settings.effort_for(provider),
            provider,
            open.model(),
            open.models(),
        )
    }

    /// The effort ladder of the model the draft in Pane `index` would
    /// start on (`effort_ladder_of`).
    pub(super) fn draft_effort_ladder(
        &self,
        index: usize,
        cx: &gpui::App,
    ) -> Option<(Vec<String>, Vec<SharedString>, Option<usize>)> {
        let draft = self.panes.get(index)?.read(cx).draft()?;
        let provider = draft.binding.provider().provider;
        effort_ladder_of(
            draft.binding.effort(),
            self.prefs.settings.effort_for(provider),
            provider,
            draft.binding.provider().model.as_deref(),
            &self
                .cockpit
                .read(cx)
                .announced_models(draft.binding.project().machine(), provider),
        )
    }

    /// An effort-row pick: the core re-aims the Thread (eagerly before the
    /// first prompt, by resuming after it, refused mid-turn — its own
    /// words land in the transcript either way).
    pub(super) fn pick_effort(&mut self, thread: ThreadKey, effort: Option<String>, cx: &mut Context<Self>) {
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.set_effort(thread, effort));
        self.when_tuned(thread, asked, "effort", cx);
    }

    /// ⌃< and ⌃>: the focused Thread's or draft's effort, `step` rungs along
    /// its model's ladder from the last rung asked for. Nothing past an end,
    /// or with something over the board; a running turn holds it, and a
    /// toast says so.
    pub(super) fn step_effort(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet_up(cx) || self.sheet_float_open() || self.destination_shown() {
            return;
        }
        let index = self.focused(cx);
        let Some(pane) = self.panes.get(index).map(|pane| pane.identity) else {
            return;
        };
        let ladder = match pane {
            PaneIdentity::Thread(thread) => self.effort_ladder(thread, cx),
            PaneIdentity::Draft(_) => self.draft_effort_ladder(index, cx),
        };
        let asked = self.panes[index].effort_steps.as_ref().map(|steps| steps.wanted.clone());
        let Some(level) = ladder.and_then(|(steps, _, chosen)| {
            let from = asked.and_then(|asked| steps.iter().position(|rung| *rung == asked)).or(chosen);
            steps.into_iter().nth(from?.checked_add_signed(step)?)
        }) else {
            return;
        };
        let Some(thread) = pane.thread() else {
            let composer = self.panes[index].read(cx).composer.clone();
            self.pick_band(&BandChoice::Effort(Some(level)), &composer, cx);
            return;
        };
        if self.cockpit.read(cx).thread(thread).is_some_and(|open| open.busy()) {
            window.push_notification(
                Notification::new()
                    .id::<EffortHeld>()
                    .title("Effort")
                    .message(TUNING_BUSY_HINT),
                cx,
            );
            return;
        }
        match self.panes[index].effort_steps.as_mut() {
            Some(steps) => steps.wanted = level,
            None => self.ask_effort_step(index, thread, level, cx),
        }
    }

    /// Ask for `level`, stepped to in Pane `index`: further presses count
    /// from it until the provider takes it (`settle_effort_steps`).
    fn ask_effort_step(&mut self, index: usize, thread: ThreadKey, level: String, cx: &mut Context<Self>) {
        self.panes[index].effort_steps = Some(EffortSteps {
            wanted: level.clone(),
            asked: level.clone(),
            answered: false,
        });
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.set_effort(thread, Some(level)));
        self.when_answered(
            asked,
            move |view, answered, cx| {
                let steps = view.pane_for(thread).and_then(|index| view.panes[index].effort_steps.as_mut());
                if let Some(steps) = steps {
                    steps.answered = true;
                }
                if let Err(error) = answered {
                    view.cockpit
                        .update(cx, |cockpit, _| cockpit.say(thread, format!("effort unchanged: {error}")));
                }
                view.facts.acted(view.cockpit.read(cx), thread);
                view.settle_effort_steps(cx);
                cx.notify();
            },
            cx,
        );
    }

    /// Once a stepped change is taken, ask for the rung the keys have
    /// reached since. One the provider refused ends the run there.
    fn settle_effort_steps(&mut self, cx: &mut Context<Self>) {
        for index in 0..self.panes.len() {
            let Some(thread) = self.panes[index].thread() else {
                continue;
            };
            let (tuning, busy, effort) = match self.cockpit.read(cx).thread(thread) {
                Some(open) => (open.tuning(), open.busy(), open.effort().map(str::to_string)),
                None => (false, true, None),
            };
            let settled = self.panes[index].effort_steps.take_if(|steps| steps.answered && !tuning);
            if let Some(steps) = settled {
                if steps.wanted != steps.asked && effort.as_ref() == Some(&steps.asked) && !busy {
                    self.ask_effort_step(index, thread, steps.wanted, cx);
                }
            }
        }
    }

    /// The Threads' models or their changes moved: what the picker shows
    /// and what the effort keys wait on follow.
    pub(super) fn follow_tuning(&mut self, models_changed: bool, cx: &mut Context<Self>) {
        self.settle_effort_steps(cx);
        let hold_changed = self.model_picker().is_some_and(|open| {
            open.pane().and_then(PaneIdentity::thread).is_some_and(|thread| {
                self.cockpit
                    .read(cx)
                    .thread(thread)
                    .and_then(|thread| tuning_hold(&thread))
                    != open.view.read(cx).hold
            })
        });
        if models_changed || hold_changed {
            self.refresh_model_picker(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(provider: Provider, model: &str, name: &str) -> Row {
        Row {
            row: pane::MenuRow {
                insert: SharedString::default(),
                name: name.to_string().into(),
                detail: SharedString::default(),
                prose_detail: true,
                inert: false,
            },
            active: false,
            consequence: Consequence::Provision(ProviderChoice {
                provider,
                model: Some(model.into()),
            }),
        }
    }

    /// A search reaches every Provider, the exact name first, then the
    /// closest match.
    #[test]
    fn a_search_ranks_across_providers() {
        let rows = vec![
            row(Provider::Claude, "opus", "Opus 5.5"),
            row(Provider::Claude, "sonnet", "Sonnet 5"),
            row(Provider::Codex, "gpt-5.6", "GPT-5.6"),
            row(Provider::Codex, "gpt-5.6-sol", "GPT-5.6 Sol"),
        ];
        let settings = ferrite_core::settings::Settings::default();
        let favourites = &settings.favourite_models;
        assert_eq!(ranked(&rows, "gpt-5.6", favourites), [2, 3]);
        assert_eq!(ranked(&rows, "codex", favourites), [2, 3]);
        assert_eq!(ranked(&rows, "so", favourites)[0], 1, "Sonnet's run beats Sol's");
        assert!(ranked(&rows, "zzz", favourites).is_empty());
    }

    /// Favourites lists the starred models in Provider order; a Provider's
    /// tab lists its own with its starred ones first.
    #[test]
    fn favourites_lead_their_tabs() {
        let rows = vec![
            row(Provider::Claude, "opus", "Opus 5.5"),
            row(Provider::Claude, "sonnet", "Sonnet 5"),
            row(Provider::Codex, "gpt-5.6", "GPT-5.6"),
        ];
        let mut settings = ferrite_core::settings::Settings::default();
        settings.toggle_favourite(Provider::Codex, "gpt-5.6");
        settings.toggle_favourite(Provider::Claude, "sonnet");
        let favourites = &settings.favourite_models;
        assert_eq!(tab_rows(&rows, Tab::Favourites, favourites), [1, 2]);
        assert_eq!(tab_rows(&rows, Tab::Origin(Origin::Provider(Provider::Claude)), favourites), [1, 0]);
        assert_eq!(tab_rows(&rows, Tab::Origin(Origin::Provider(Provider::Codex)), favourites), [2]);
    }

    /// `model` on `server`, as `provider_rows` lists it: by the id the
    /// server knows it by, the server's name its detail.
    fn served(server: &str, model: &str) -> Row {
        let value = EndpointName::parse(server).unwrap().model(model);
        let mut row = row(Provider::Claude, &value, model);
        row.row.detail = server.to_string().into();
        row
    }

    fn inputs(rows: Vec<Row>, current: Origin) -> ModelPickerInputs {
        ModelPickerInputs {
            rows,
            efforts: Vec::new(),
            current,
            fixed: None,
            hold: None,
            unavailable: Vec::new(),
            favourites: Vec::new(),
        }
    }

    /// The names the picker lists now, in order.
    fn listed(picker: &ModelPickerView) -> Vec<String> {
        picker.shown.iter().map(|at| picker.rows[*at].name.to_string()).collect()
    }

    fn claude() -> Vec<Row> {
        vec![row(Provider::Claude, "sonnet", "Sonnet 5"), row(Provider::Claude, "opus", "Opus 5.5")]
    }

    /// Self-hosted stands on the rail only once a server serves a model:
    /// its tab lists every server's models, each server's name over its
    /// own; Claude's tab keeps Claude's own; a search, which has no title
    /// rows, finds a served model by its server's name too.
    #[gpui::test]
    fn served_models_have_a_tab_of_their_own(cx: &mut gpui::TestAppContext) {
        let claude_tab = Origin::Provider(Provider::Claude);
        let (picker, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            ModelPickerView::new(Column::List, inputs(claude(), claude_tab), cx)
        });
        cx.simulate_resize(gpui::size(px(1200.), px(800.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("model-picker-rail-self-hosted").is_none(), "no server serves yet");

        let mut rows = claude();
        rows.extend([served("gpu", "qwen3-coder-30b"), served("gpu", "llama-4-scout"), served("studio", "deepseek-v4")]);
        picker.update(cx, |picker, cx| picker.fill(inputs(rows, claude_tab), cx));
        cx.run_until_parked();
        picker.read_with(cx, |picker, _| {
            assert_eq!(listed(picker), ["Sonnet 5", "Opus 5.5"], "Claude's tab, Claude's own")
        });
        let tab = cx.debug_bounds("model-picker-rail-self-hosted").expect("the servers' tab");
        cx.simulate_click(tab.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.tab, Tab::Origin(Origin::SelfHosted));
            assert_eq!(listed(picker), ["qwen3-coder-30b", "llama-4-scout", "deepseek-v4"]);
        });
        let top = |cx: &mut gpui::VisualTestContext, selector: &'static str| cx.debug_bounds(selector).expect(selector).top();
        let order = [
            top(cx, "model-picker-server-gpu"),
            top(cx, "model-picker-row-0"),
            top(cx, "model-picker-row-1"),
            top(cx, "model-picker-server-studio"),
            top(cx, "model-picker-row-2"),
        ];
        assert!(order.is_sorted(), "each server over its models: {order:?}");

        let search = picker.read_with(cx, |picker, _| picker.search.clone());
        search.update(cx, |line, cx| line.set("studio".into(), cx));
        cx.run_until_parked();
        picker.read_with(cx, |picker, _| assert_eq!(listed(picker), ["deepseek-v4"], "found by its server"));
        assert!(cx.debug_bounds("model-picker-server-studio").is_none(), "a search has no title rows");
    }

    /// A server's models stand together under its title, whatever order
    /// the catalogue lists them in; a starred one first among its own.
    #[test]
    fn a_servers_models_stand_together_under_its_title() {
        let rows = vec![served("gpu", "qwen3-coder-30b"), served("studio", "deepseek-v4"), served("gpu", "llama-4-scout")];
        let mut settings = ferrite_core::settings::Settings::default();
        settings.toggle_favourite(Provider::Claude, "@gpu/llama-4-scout");
        let tab = Tab::Origin(Origin::SelfHosted);
        let shown = tab_rows(&rows, tab, &settings.favourite_models);
        assert_eq!(shown, [2, 0, 1], "llama-4-scout, qwen3-coder-30b, deepseek-v4");
        let titles: Vec<(usize, String)> = server_titles(&rows, &shown, tab, false)
            .into_iter()
            .map(|(place, server)| (place, server.to_string()))
            .collect();
        assert_eq!(titles, [(0, "gpu".to_string()), (2, "studio".to_string())]);
    }

    /// The picker open on Self-hosted, its one row the Thread's served
    /// model: once the Thread leaves that server, the tab the rail no
    /// longer shows gives way to Claude's, the cursor on a row in view;
    /// and ↵ over a list with nothing in it picks nothing.
    #[gpui::test]
    fn a_tab_off_the_rail_gives_way_to_claude_and_an_empty_list_picks_nothing(cx: &mut gpui::TestAppContext) {
        // A model the catalogue does not list is listed by its value.
        let mut rows = claude();
        rows.push(Row {
            active: true,
            ..row(Provider::Claude, "@gpu/qwen4", "@gpu/qwen4")
        });
        let picker = cx.new(|cx| ModelPickerView::new(Column::List, inputs(rows, Origin::SelfHosted), cx));
        let picks = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = picks.clone();
        cx.update(|cx| {
            cx.subscribe(&picker, move |_, event: &ModelPickerEvent, _| {
                if matches!(event, ModelPickerEvent::Pick(_)) {
                    counted.set(counted.get() + 1);
                }
            })
            .detach()
        });
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.tab, Tab::Origin(Origin::SelfHosted), "it opens where its model is");
            assert_eq!(listed(picker), ["@gpu/qwen4"], "its one row, the model it is on");
        });

        let mut rows = claude();
        rows[1].active = true;
        picker.update(cx, |picker, cx| picker.fill(inputs(rows, Origin::Provider(Provider::Claude)), cx));
        picker.read_with(cx, |picker, _| {
            assert_eq!(picker.tab, Tab::Origin(Origin::Provider(Provider::Claude)), "a tab the rail shows");
            assert!(picker.shown.contains(&picker.selected), "the cursor is on a row in view");
        });

        picker.update(cx, |picker, cx| picker.show_tab(Tab::Favourites, cx));
        picker.read_with(cx, |picker, _| assert!(picker.shown.is_empty(), "nothing is starred"));
        picker.update(cx, |picker, cx| picker.confirm(cx));
        assert_eq!(picks.get(), 0, "nothing was picked");
    }
}
