use crate::{
    AnyElement, AnyEntity, AnyWeakEntity, App, AvailableSpace, Bounds, ContentMask, Context, Element, ElementId,
    Entity, EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, PaintIndex,
    Pixels, Point, PrepaintStateIndex, Render, RenderOnce, Size, Style, StyleRefinement, TextStyle,
    WeakEntity,
};
use crate::{Empty, Window};
use anyhow::Result;
use collections::FxHashSet;
use refineable::Refineable;

use std::{any::TypeId, fmt, ops::Range};

/// A dynamically-typed view handle that can be downcast to a specific `Entity<V>`.
///
/// This is the type-erased counterpart to [`ViewElement`]: it holds an entity plus
/// a function pointer to its render, and is itself a [`View`], so embedding it as an
/// element goes through the same [`ViewElement`] machinery as any other view.
#[derive(Clone, Debug)]
pub struct AnyView {
    entity: AnyEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
}

impl<V: Render> From<Entity<V>> for AnyView {
    fn from(value: Entity<V>) -> Self {
        AnyView {
            entity: value.into_any(),
            render: any_view::render::<V>,
        }
    }
}

impl AnyView {
    /// Embed this view as a cached [`ViewElement`] laid out at `style`.
    ///
    /// The rendered subtree is recycled from the previous frame unless
    /// [Context::notify] was called on the backing entity since it was rendered
    /// (or [Window::refresh] is called, which ignores caching).
    pub fn cached(self, style: StyleRefinement) -> ViewElement<AnyView> {
        ViewElement::new(self).cached(style)
    }

    /// Convert this to a weak handle.
    pub fn downgrade(&self) -> AnyWeakView {
        AnyWeakView {
            entity: self.entity.downgrade(),
            render: self.render,
        }
    }

    /// Convert this to a [Entity] of a specific type.
    /// If this handle does not contain a view of the specified type, returns itself in an `Err` variant.
    pub fn downcast<T: 'static>(self) -> Result<Entity<T>, Self> {
        match self.entity.downcast() {
            Ok(entity) => Ok(entity),
            Err(entity) => Err(Self {
                entity,
                render: self.render,
            }),
        }
    }

    /// Gets the [TypeId] of the underlying view.
    pub fn entity_type(&self) -> TypeId {
        self.entity.entity_type
    }

    /// The [`EntityId`] of this view.
    pub fn entity_id(&self) -> EntityId {
        self.entity.entity_id()
    }
}

impl PartialEq for AnyView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl Eq for AnyView {}

/// `AnyView` is the type-erased [`View`]: its `render` is a function pointer rather
/// than a concrete type, but it participates in the reactive graph exactly like any
/// other view via [`ViewElement`].
impl View for AnyView {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.entity.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        (self.render)(&self, window, cx)
    }
}

impl<V: 'static + Render> IntoElement for Entity<V> {
    type Element = ViewElement<Entity<V>>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

impl IntoElement for AnyView {
    type Element = ViewElement<AnyView>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

/// A weak, dynamically-typed view handle.
pub struct AnyWeakView {
    entity: AnyWeakEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
}

impl AnyWeakView {
    /// Upgrade to a strong `AnyView` handle, if the view is still alive.
    pub fn upgrade(&self) -> Option<AnyView> {
        let entity = self.entity.upgrade()?;
        Some(AnyView {
            entity,
            render: self.render,
        })
    }
}

impl<V: 'static + Render> From<WeakEntity<V>> for AnyWeakView {
    fn from(view: WeakEntity<V>) -> Self {
        AnyWeakView {
            entity: view.into(),
            render: any_view::render::<V>,
        }
    }
}

impl PartialEq for AnyWeakView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl std::fmt::Debug for AnyWeakView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnyWeakView")
            .field("entity_id", &self.entity.entity_id)
            .finish_non_exhaustive()
    }
}

mod any_view {
    use crate::{AnyElement, AnyView, App, IntoElement, Render, Window};

    pub(crate) fn render<V: 'static + Render>(
        view: &AnyView,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let view = view.clone().downcast::<V>().unwrap();
        // Record the view's Render type name so the accessibility debug dump can
        // attribute nodes to the view that produced them.
        #[cfg(debug_assertions)]
        window
            .a11y
            .view_type_names
            .insert(view.entity_id(), std::any::type_name::<V>());
        view.update(cx, |view, cx| view.render(window, cx).into_any_element())
    }
}

/// A renderable that participates in GPUI's reactive graph — the unifying model
/// behind [`Render`] and [`RenderOnce`].
///
/// When `entity_id()` returns `Some`, that id becomes the view's identity: it gets
/// a unique element-id space (so internal `use_state` / `.id(..)` never collide
/// across siblings) and `cx.notify()` on that entity re-renders only this view's
/// subtree. `None` behaves like a stateless component.
///
/// You rarely implement `View` directly. `Entity<T: Render>` and any `T: RenderOnce`
/// get a blanket impl below; implement it by hand only when a component needs both
/// parent-supplied props *and* a backing entity for identity.
pub trait View: 'static + Sized {
    /// This view's identity, if it has one. A view typically holds the backing
    /// entity as a field and returns its [`EntityId`] here.
    ///
    /// The id becomes this view's [`ElementId`], so two views keyed on the same
    /// entity must not be rendered at the same position in the element tree
    /// (e.g. as siblings under the same parent): their internal element state
    /// (`use_state`, scroll offsets, etc.) would silently collide. Nesting is
    /// fine — the id is scoped by the parent path.
    fn entity_id(&self) -> Option<EntityId>;

    /// Render this view into an element tree, consuming `self`.
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement;
}

/// A stateless component (`RenderOnce`) is a `View` with no identity.
impl<T: RenderOnce> View for T {
    fn entity_id(&self) -> Option<EntityId> {
        None
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        RenderOnce::render(self, window, cx)
    }
}

/// An entity that renders itself (`Render`) is a `View` keyed on its own id.
impl<T: Render> View for Entity<T> {
    fn entity_id(&self) -> Option<EntityId> {
        Some(Entity::entity_id(self))
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.update(cx, |this, cx| {
            Render::render(this, window, cx).into_any_element()
        })
    }
}

impl<T: Render> Entity<T> {
    /// Embed this entity as a cached [`ViewElement`] laid out at `style`.
    ///
    /// The rendered subtree is reused until the entity is notified (or the
    /// cached bounds / text style change). Caching requires a definite size:
    /// a cached view is laid out from `style` and is *not* measured from its
    /// contents. Use [`ViewElement::new`] (or `.child(entity)`) for the
    /// uncached case.
    #[track_caller]
    pub fn cached(self, style: StyleRefinement) -> ViewElement<Entity<T>> {
        ViewElement::new(self).cached(style)
    }
}

/// The element type for [`View`] implementations. Wraps a `View` and hooks it
/// into layout, prepaint, and paint. Constructed via [`ViewElement::new`].
#[doc(hidden)]
pub struct ViewElement<V: View> {
    view: Option<V>,
    entity_id: Option<EntityId>,
    cached_style: Option<StyleRefinement>,
    /// Ferrite's patch: the cached subtree is also redrawn when an entity it
    /// read while rendering was notified (`tracking_reads`).
    tracks_reads: bool,
    /// Ferrite's patch: the cached view stands at its content's size
    /// (`cached_at_content_size`).
    content_sized: bool,
    #[cfg(debug_assertions)]
    source: &'static core::panic::Location<'static>,
}

impl<V: View> ViewElement<V> {
    /// Wrap a [`View`] as an element.
    #[track_caller]
    pub fn new(view: V) -> Self {
        let entity_id = view.entity_id();
        ViewElement {
            entity_id,
            cached_style: None,
            tracks_reads: false,
            content_sized: false,
            view: Some(view),
            #[cfg(debug_assertions)]
            source: core::panic::Location::caller(),
        }
    }

    /// Enable caching of this view's rendered subtree, laid out at `style`.
    /// The composer supplies the layout style because caching skips rendering
    /// the contents to measure them.
    ///
    /// Crate-private on purpose: caching is only sound for entity-backed views,
    /// where [`Context::notify`] is the contract that busts the cache. A stateless
    /// view has no such contract, so a frozen subtree could never be invalidated.
    /// Reach this through [`Entity::cached`] or [`AnyView::cached`], which are
    /// entity-backed by construction.
    pub(crate) fn cached(mut self, style: StyleRefinement) -> Self {
        self.cached_style = Some(style);
        self
    }

    /// Ferrite's patch: cache this view the way redrawing it with its parent
    /// behaved before it was cached. It is also redrawn when any entity it
    /// read while it last rendered (a model, another view's state, the kit
    /// Root's layers) has been notified since; without this, only a notify
    /// on the view itself or a descendant busts the cache. And when it is
    /// redrawn, the cached views inside it keep their own caches, rather
    /// than being redrawn with it.
    pub fn tracking_reads(mut self) -> Self {
        self.tracks_reads = true;
        self
    }

    /// Ferrite's patch: cache this view `tracking_reads`, at the size its
    /// content last laid out at rather than one its composer names. The
    /// frame that changes the view draws it in place and records that size;
    /// the next one draws it into the cache.
    pub fn cached_at_content_size(mut self) -> Self {
        self.content_sized = true;
        self.cached(StyleRefinement::default()).tracking_reads()
    }

    /// Lay the view out as its parent's own element, which this frame draws.
    fn lay_out_in_place(&mut self, window: &mut Window, cx: &mut App) -> (LayoutId, AnyElement) {
        let view = self.view.take().unwrap();
        let mut element = view.render(window, cx).into_any_element();
        (element.request_layout(window, cx), element)
    }

    /// Lay the view out at the size its content last stood at, or in place
    /// when that size no longer holds.
    fn lay_out_at_content_size(
        &mut self,
        entity_id: EntityId,
        id: &GlobalElementId,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ViewDrawing) {
        let space = window.root_available_space();
        let text_style = window.text_style();
        let size = window.with_element_state::<Option<ContentLayout>, _>(id, |layout, window| {
            let layout = layout.flatten().filter(|layout| {
                layout.space == space
                    && layout.text_style == text_style
                    && !window.view_changed(entity_id, &layout.reads)
            });
            (layout.as_ref().and_then(|layout| layout.size), layout)
        });
        if let Some(size) = size {
            let style = Style {
                size: size.map(|side| side.into()),
                ..Style::default()
            };
            return (window.request_layout(style, None, cx), ViewDrawing::Cached(Some(space)));
        }
        let ((layout_id, element), reads) =
            cx.detect_accessed_entities(|cx| self.lay_out_in_place(window, cx));
        window.with_element_state::<Option<ContentLayout>, _>(id, |_, _| {
            let layout = ContentLayout {
                space,
                text_style,
                reads,
                size: None,
            };
            ((), Some(layout))
        });
        (layout_id, ViewDrawing::InPlace(Some(element)))
    }
}

/// How the content of a view cached at its size last laid out.
struct ContentLayout {
    space: Size<AvailableSpace>,
    text_style: TextStyle,
    reads: FxHashSet<EntityId>,
    /// `None` until the view is placed: a list measures items it never places.
    size: Option<Size<Pixels>>,
}

/// How this frame draws a view, decided as it is laid out.
#[doc(hidden)]
pub enum ViewDrawing {
    /// As its parent's own element.
    InPlace(Option<AnyElement>),
    /// From its cache, or into it: laid out in this space, or at its bounds.
    Cached(Option<Size<AvailableSpace>>),
}

impl<V: View> IntoElement for ViewElement<V> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

pub(crate) struct ViewElementState {
    prepaint_range: Range<PrepaintStateIndex>,
    paint_range: Range<PaintIndex>,
    cache_key: ViewElementCacheKey,
    /// The entities the view accessed while it was last drawn, in any phase,
    /// restored when its prepaint is reused so the window stays subscribed
    /// (upstream zed#65952).
    accessed_entities: FxHashSet<EntityId>,
}

impl ViewElementState {
    /// Ferrite's patch: the subtree holding this view was reused, its
    /// prepaint copied from `from` to `to`.
    pub(crate) fn move_prepaint(&mut self, from: &PrepaintStateIndex, to: &PrepaintStateIndex) {
        self.prepaint_range =
            self.prepaint_range.start.moved(from, to)..self.prepaint_range.end.moved(from, to);
    }

    /// Ferrite's patch: as `move_prepaint`, for its paint.
    pub(crate) fn move_paint(&mut self, from: &PaintIndex, to: &PaintIndex) {
        self.paint_range =
            self.paint_range.start.moved(from, to)..self.paint_range.end.moved(from, to);
    }
}

struct ViewElementCacheKey {
    bounds: Bounds<Pixels>,
    content_mask: ContentMask<Pixels>,
    text_style: TextStyle,
    opacity: f32,
    scale: Option<(f32, Point<Pixels>)>,
}

impl<V: View> Element for ViewElement<V> {
    type RequestLayoutState = (LayoutId, ViewDrawing);
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        self.entity_id.map(ElementId::View)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        #[cfg(debug_assertions)]
        return Some(self.source);

        #[cfg(not(debug_assertions))]
        return None;
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (layout_id, drawing) = if let Some(entity_id) = self.entity_id {
            // Stateful path: create a reactive boundary.
            window.with_rendered_view(entity_id, |window| {
                let caching_disabled = window.is_inspector_picking(cx);
                match self.cached_style.as_ref() {
                    Some(_) if self.content_sized && !caching_disabled => {
                        self.lay_out_at_content_size(entity_id, id.unwrap(), window, cx)
                    }
                    Some(style) if !caching_disabled => {
                        let mut root_style = Style::default();
                        root_style.refine(style);
                        let layout_id = window.request_layout(root_style, None, cx);
                        (layout_id, ViewDrawing::Cached(None))
                    }
                    _ => {
                        let (layout_id, element) = self.lay_out_in_place(window, cx);
                        (layout_id, ViewDrawing::InPlace(Some(element)))
                    }
                }
            })
        } else {
            // Stateless path: isolate subtree via type name (no entity identity).
            window.with_id(
                ElementId::Name(std::any::type_name::<V>().into()),
                |window| {
                    let (layout_id, element) = self.lay_out_in_place(window, cx);
                    (layout_id, ViewDrawing::InPlace(Some(element)))
                },
            )
        };
        (layout_id, (layout_id, drawing))
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (layout_id, drawing): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        // A cached view lays its element out at the node's unrounded size
        // and places it at the unrounded origin (Ferrite's patch).
        let bounds = {
            let _ = bounds;
            window.unsnapped_layout_bounds(*layout_id)
        };
        if let Some(entity_id) = self.entity_id {
            // Stateful path.
            window.set_view_id(entity_id);
            window.with_rendered_view(entity_id, |window| {
                let space = match drawing {
                    ViewDrawing::Cached(space) => space.unwrap_or_else(|| bounds.size.into()),
                    ViewDrawing::InPlace(element) => {
                        let mut element = element.take()?;
                        element.prepaint(window, cx);
                        if self.content_sized {
                            window.with_element_state::<Option<ContentLayout>, _>(
                                global_id.unwrap(),
                                |layout, _| {
                                    let layout = layout.flatten().map(|layout| ContentLayout {
                                        size: Some(bounds.size),
                                        ..layout
                                    });
                                    ((), layout)
                                },
                            );
                        }
                        return Some(element);
                    }
                };

                window.with_element_state::<ViewElementState, _>(
                    global_id.unwrap(),
                    |element_state, window| {
                        let content_mask = window.content_mask();
                        let text_style = window.text_style();
                        let opacity = window.element_opacity();
                        let scale = window.element_scale();

                        // Opacity is compared by bits so that a NaN opacity still matches itself
                        // and the view keeps using its cache.
                        let unread = FxHashSet::default();
                        if let Some(mut element_state) = element_state
                            && element_state.cache_key.bounds == bounds
                            && element_state.cache_key.content_mask == content_mask
                            && element_state.cache_key.text_style == text_style
                            && element_state.cache_key.opacity.to_bits() == opacity.to_bits()
                            && element_state.cache_key.scale == scale
                            && !window.view_changed(
                                entity_id,
                                if self.tracks_reads {
                                    &element_state.accessed_entities
                                } else {
                                    &unread
                                },
                            )
                            && !window.focus_moved_through(&element_state.prepaint_range)
                        {
                            let prepaint_start = window.prepaint_index();
                            window.reuse_prepaint(element_state.prepaint_range.clone());
                            cx.entities
                                .extend_accessed(element_state.accessed_entities.iter().copied());
                            let prepaint_end = window.prepaint_index();
                            element_state.prepaint_range = prepaint_start..prepaint_end;

                            return (None, element_state);
                        }

                        let refreshing = window.refreshing;
                        if !self.tracks_reads {
                            window.refreshing = true;
                        }
                        let prepaint_start = window.prepaint_index();
                        let (mut element, accessed_entities) = cx.detect_accessed_entities(|cx| {
                            let mut element = self
                                .view
                                .take()
                                .unwrap()
                                .render(window, cx)
                                .into_any_element();
                            element.layout_as_root(space, window, cx);
                            element.prepaint_at(bounds.origin, window, cx);
                            element
                        });

                        let prepaint_end = window.prepaint_index();
                        window.refreshing = refreshing;

                        (
                            Some(element),
                            ViewElementState {
                                accessed_entities,
                                prepaint_range: prepaint_start..prepaint_end,
                                paint_range: PaintIndex::default()..PaintIndex::default(),
                                cache_key: ViewElementCacheKey {
                                    bounds,
                                    content_mask,
                                    text_style,
                                    opacity,
                                    scale,
                                },
                            },
                        )
                    },
                )
            })
        } else {
            // Stateless path: just prepaint the element.
            let ViewDrawing::InPlace(element) = drawing else {
                unreachable!("only an entity's view is cached");
            };
            window.with_id(
                ElementId::Name(std::any::type_name::<V>().into()),
                |window| {
                    element.as_mut().unwrap().prepaint(window, cx);
                },
            );
            element.take()
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        (_, drawing): &mut Self::RequestLayoutState,
        element: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(entity_id) = self.entity_id {
            // Stateful path.
            window.with_rendered_view(entity_id, |window| {
                if matches!(drawing, ViewDrawing::Cached(_)) {
                    window.with_element_state::<ViewElementState, _>(
                        global_id.unwrap(),
                        |element_state, window| {
                            let mut element_state = element_state.unwrap();

                            let paint_start = window.paint_index();
                            let opacity = window.element_opacity();

                            // Prepaint can only predict the opacity paint applies: an
                            // ancestor's hover or drag-over style depends on this frame's
                            // hit test, which isn't known until prepaint finishes. The key
                            // records what was actually painted, and output replayed under
                            // a different opacity is redrawn on the next frame.
                            if let Some(element) = element {
                                let refreshing = window.refreshing;
                                if !self.tracks_reads {
                                    window.refreshing = true;
                                }
                                // Upstream zed#65952: what paint reads (a
                                // `canvas` callback) is the view's too.
                                let ((), accessed_entities) =
                                    cx.detect_accessed_entities(|cx| element.paint(window, cx));
                                element_state.accessed_entities.extend(accessed_entities);
                                window.refreshing = refreshing;
                                element_state.cache_key.opacity = opacity;
                            } else {
                                window.reuse_paint(element_state.paint_range.clone());
                                if element_state.cache_key.opacity.to_bits() != opacity.to_bits() {
                                    window.request_animation_frame();
                                }
                            }

                            let paint_end = window.paint_index();
                            element_state.paint_range = paint_start..paint_end;

                            ((), element_state)
                        },
                    )
                } else {
                    element.as_mut().unwrap().paint(window, cx);
                }
            });
        } else {
            // Stateless path: just paint the element.
            window.with_id(
                ElementId::Name(std::any::type_name::<V>().into()),
                |window| {
                    element.as_mut().unwrap().paint(window, cx);
                },
            );
        }
    }
}

/// A view that renders nothing
pub struct EmptyView;

impl Render for EmptyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
