use std::{cell::RefCell, collections::HashMap, ops::RangeInclusive, rc::Rc};

use crate::{
    TextSelectionContentKey, TextSelectionCoverage, TextSelectionEndpoint, TextSelectionEvent,
    TextSelectionHandle, TextSelectionRegistration, TextSelectionSnapshot,
    text_selection::TextSelectionDocumentRange,
};
use gpui::{App, Bounds, EntityId, Hitbox, Pixels, Point, WeakEntity, Window};

use super::{TextViewState, inline::InlineSelectionProjection};

#[derive(Clone, Copy, Debug, PartialEq)]
struct CachedBlockEndpoint {
    endpoint: TextSelectionEndpoint,
    block_ix: Option<usize>,
}

#[derive(Default)]
struct VirtualBlockSelection {
    anchor: Option<CachedBlockEndpoint>,
    cursor: Option<CachedBlockEndpoint>,
    coverage: TextSelectionCoverage,
}

impl VirtualBlockSelection {
    fn update(&mut self, snapshot: Option<TextSelectionSnapshot>, entity_id: EntityId) {
        let Some(snapshot) = snapshot else {
            *self = Self::default();
            return;
        };

        self.coverage = snapshot.coverage();

        Self::update_endpoint(&mut self.anchor, snapshot.anchor(), entity_id);
        Self::update_endpoint(&mut self.cursor, snapshot.cursor(), entity_id);
    }

    fn update_endpoint(
        cached: &mut Option<CachedBlockEndpoint>,
        endpoint: TextSelectionEndpoint,
        entity_id: EntityId,
    ) {
        if cached.is_some_and(|cached| cached.endpoint == endpoint) {
            return;
        }
        let block_ix = (endpoint.entity_id() == Some(entity_id))
            .then(|| endpoint.content_key().map(|key| key.value() as usize))
            .flatten();
        *cached = Some(CachedBlockEndpoint { endpoint, block_ix });
    }

    fn block_range(&self, entity_id: EntityId, last: usize) -> Option<RangeInclusive<usize>> {
        let anchor = self.anchor?;
        let cursor = self.cursor?;
        match self.coverage {
            TextSelectionCoverage::Full => Some(0..=last),
            TextSelectionCoverage::FromStart => Some(0..=anchor.block_ix.or(cursor.block_ix)?),
            TextSelectionCoverage::ToEnd => Some(anchor.block_ix.or(cursor.block_ix)?..=last),
            TextSelectionCoverage::Bounded => {
                if anchor.endpoint.entity_id() != Some(entity_id)
                    || cursor.endpoint.entity_id() != Some(entity_id)
                {
                    return None;
                }
                let (anchor, cursor) = (anchor.block_ix?, cursor.block_ix?);
                Some(anchor.min(cursor)..=anchor.max(cursor))
            }
        }
    }
}

/// TextView's renderer-specific bridge to base-owned window selection.
#[derive(Clone)]
pub(super) struct TextViewSelectionAdapter {
    selection: TextSelectionHandle,
    text_bounds: Vec<Bounds<Pixels>>,
    projections: Rc<RefCell<Vec<InlineSelectionProjection>>>,
    source_ordinals: HashMap<usize, usize>,
    next_ordinal: usize,
    layout_revision: Option<usize>,
}

impl TextViewSelectionAdapter {
    pub(super) fn new(view: WeakEntity<TextViewState>, cx: &mut App) -> Self {
        let selection = TextSelectionHandle::new("", cx);
        let selection_id = selection.entity_id();
        let virtual_blocks = Rc::new(RefCell::new(VirtualBlockSelection::default()));
        let projections = Rc::new(RefCell::new(Vec::<InlineSelectionProjection>::new()));

        let view_for_events = view.clone();
        let blocks_for_events = virtual_blocks.clone();
        selection
            .subscribe(
                move |event, cx| match event {
                    TextSelectionEvent::SelectionChanged(snapshot) => {
                        let snapshot = *snapshot;
                        let _ = view_for_events.update(cx, |state, cx| {
                            blocks_for_events
                                .borrow_mut()
                                .update(snapshot, selection_id);
                            state.is_selecting =
                                snapshot.is_some_and(|snapshot| snapshot.is_selecting());
                            cx.notify();
                        });
                    }
                    TextSelectionEvent::AutoScroll(delta) => {
                        let delta = *delta;
                        let _ = view_for_events.update(cx, |state, cx| {
                            if state.scrollable {
                                state.set_auto_scroll(delta, cx);
                            } else if delta.is_none() {
                                state.stop_auto_scroll();
                            }
                        });
                    }
                    TextSelectionEvent::Cleared => {}
                },
                cx,
            )
            .detach();

        let view_for_clear = view.clone();
        let blocks_for_clear = virtual_blocks.clone();
        selection.clear_with(
            move |cx| {
                blocks_for_clear.replace(VirtualBlockSelection::default());
                let _ = view_for_clear.update(cx, |state, cx| {
                    state.reset_selection();
                    cx.notify();
                });
            },
            cx,
        );

        let view_for_copy = view.clone();
        let blocks_for_copy = virtual_blocks.clone();
        selection.copy_with(
            move |cx| {
                let Some(view) = view_for_copy.upgrade() else {
                    return String::new();
                };
                let state = view.read(cx);
                let last = state.parsed_content.document.blocks.len().saturating_sub(1);
                let blocks = blocks_for_copy.borrow().block_range(selection_id, last);
                state.selected_text_in(blocks)
            },
            cx,
        );

        let view_for_document_copy = view.clone();
        let projections_for_document_copy = projections.clone();
        selection.document_copy_with(
            move |coverage, points, document_range, cx| {
                for projection in projections_for_document_copy.borrow().iter() {
                    if let Some(document_range) = document_range {
                        projection
                            .project_document_range(projection.document_ordinal(), document_range);
                    } else {
                        // Generic participants retain their geometry fallback.
                        projection.project(points.anchor(), points.cursor());
                    }
                }
                let Some(view) = view_for_document_copy.upgrade() else {
                    return String::new();
                };
                let state = view.read(cx);
                match coverage {
                    TextSelectionCoverage::Full => state.parsed_content.document.text(),
                    _ => state.selected_text(),
                }
            },
            cx,
        );

        let view_for_content_key = view.clone();
        selection.resolve_content_key_with(
            move |point, cx| {
                let view = view_for_content_key.upgrade()?;
                view.read(cx)
                    .block_ix_at(point.y)
                    .map(|block| TextSelectionContentKey::new(block as u64))
            },
            cx,
        );

        let view_for_document_position = view.clone();
        let projections_for_document_position = projections.clone();
        let anchor_projections = projections.clone();
        selection.anchor_sources_with(move |_| {
            anchor_projections.borrow().iter().map(|projection| {
                (projection.document_ordinal(), projection.source_text())
            }).collect()
        }, cx);

        selection.resolve_document_position_with(
            move |content_point, cx| {
                let view = view_for_document_position.upgrade()?;
                let state = view.read(cx);
                let window_point = content_point + state.scroll_offset() + state.bounds().origin;
                projections_for_document_position
                    .borrow()
                    .iter()
                    .find_map(|projection| {
                        projection.document_position_at(window_point).map(|offset| {
                            TextSelectionContentKey::new(
                                ((projection.document_ordinal() as u64) << 32) | (offset as u64),
                            )
                        })
                    })
            },
            cx,
        );

        selection.focus_with(
            move |window, cx| {
                let Some(view) = view.upgrade() else {
                    return;
                };
                let focus_handle = view.read(cx).focus_handle.clone();
                view.update(cx, |state, _| state.is_selecting = true);
                focus_handle.focus(window, cx);
            },
            cx,
        );

        Self {
            selection,
            text_bounds: Vec::new(),
            projections,
            source_ordinals: HashMap::new(),
            next_ordinal: 0,
            layout_revision: None,
        }
    }

    pub(super) fn update_layout_revision(&mut self, revision: usize, is_selecting: bool) -> bool {
        let changed = self
            .layout_revision
            .is_some_and(|previous| previous != revision);
        if changed && !is_selecting {
            self.layout_revision = Some(revision);
            self.projections.borrow_mut().clear();
        } else if !changed {
            self.layout_revision = Some(revision);
        }
        changed && !is_selecting
    }

    pub(super) fn begin_frame(&mut self, cx: &App) {
        for part in self.selection.retained_ranges(cx) { part.begin_frame(); }
        self.text_bounds.clear();
        // This runs only when this native view paints. An unmounted virtual
        // row does not enter a frame, so its last projections stay available
        // for an offscreen retained document endpoint.
        self.projections.borrow_mut().clear();
        self.source_ordinals.clear();
        self.next_ordinal = 0;
    }

    /// The source runs this frame has passed so far.
    pub(super) fn sources(&self) -> usize {
        self.next_ordinal
    }

    /// Pass `count` source runs that do not paint this frame.
    pub(super) fn skip_sources(&mut self, count: usize) {
        self.next_ordinal += count;
    }

    pub(super) fn register_inline(&mut self, bounds: Vec<Bounds<Pixels>>) {
        self.text_bounds.extend(bounds);
    }

    pub(super) fn register_projection(&mut self, mut projection: InlineSelectionProjection) {
        let ordinal = *self
            .source_ordinals
            .entry(projection.source_root())
            .or_insert_with(|| {
                let ordinal = self.next_ordinal;
                self.next_ordinal += 1;
                ordinal
            });
        projection.set_document_ordinal(ordinal);
        self.projections.borrow_mut().push(projection);
    }

    pub(super) fn register(
        &self,
        hitbox: Hitbox,
        bounds: Bounds<Pixels>,
        scroll_offset: Point<Pixels>,
        document_order: u64,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.selection.register(
            self.registration(hitbox, bounds, scroll_offset, document_order),
            window,
            cx,
        );
    }

    pub(super) fn registration(
        &self,
        hitbox: Hitbox,
        bounds: Bounds<Pixels>,
        scroll_offset: Point<Pixels>,
        document_order: u64,
    ) -> TextSelectionRegistration {
        TextSelectionRegistration::new(hitbox, bounds)
            .with_scroll_offset(scroll_offset)
            .with_document_order(document_order)
            .with_text_bounds(self.text_bounds.clone())
    }

    pub(super) fn handle(&self) -> TextSelectionHandle {
        self.selection.clone()
    }

    pub(super) fn selection_points(&self, cx: &App) -> Option<(Point<Pixels>, Point<Pixels>)> {
        let points = self.selection.snapshot(cx)?.window_points()?;
        Some((points.anchor(), points.cursor()))
    }

    pub(super) fn document_range(&self, cx: &App) -> Option<TextSelectionDocumentRange> {
        self.selection.snapshot(cx)?.document_range()
    }

    pub(super) fn document_ordinal_for_source(&self, source_root: usize) -> usize {
        self.source_ordinals
            .get(&source_root)
            .copied()
            .unwrap_or(self.next_ordinal)
    }

    pub(super) fn set_local_selection(&self, active: bool, cx: &mut App) {
        self.selection.set_local_selection(active, cx);
    }

    pub(super) fn is_part_of_window_selection(&self, cx: &App) -> bool {
        let id = self.selection.entity_id();
        self.selection.snapshot(cx).is_some_and(|snapshot| {
            snapshot.anchor().entity_id() == Some(id) || snapshot.cursor().entity_id() == Some(id)
        })
    }

    pub(super) fn has_selection_snapshot(&self, cx: &App) -> bool {
        self.selection.snapshot(cx).is_some()
    }

    #[cfg(test)]
    pub(super) fn text_bounds(&self) -> Vec<Bounds<Pixels>> {
        self.text_bounds.clone()
    }
}
