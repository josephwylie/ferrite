//! What the Browser shows where no page does (ADR 0041): the recent pages,
//! and the servers the Thread's agent runs, as the Overview draws them.
use super::recent::{Recent, Visit};
use super::*;
use ferrite_ui::components::{icon_button, IconSize, Tip as _};
use ferrite_ui::group::{group, group_row, groups};
use ferrite_ui::icons;
use ferrite_ui::status_mark::Mark;
use ferrite_ui::theme::*;

const SHOWN: usize = 8;

pub(in crate::cockpit) struct BrowserStartView {
    recent: Recent,
}

/// A recent page's row: open it on the Thread's Browser.
pub(in crate::cockpit) struct OpenRecent(pub(super) ThreadKey, pub(super) String);

impl EventEmitter<OpenRecent> for BrowserStartView {}

impl BrowserStartView {
    pub(super) fn new(dir: &std::path::Path) -> Self {
        Self {
            recent: Recent::load(dir),
        }
    }

    pub(super) fn visit(&mut self, url: &str, title: &str, cx: &mut Context<Self>) {
        self.recent.visit(url, title, cx);
    }

    /// `servers` is the Servers group, when there are any.
    pub(super) fn body(
        &self,
        thread: ThreadKey,
        servers: Option<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pages = self.recent.pages();
        let empty = pages.is_empty() && servers.is_none();
        let rows = pages
            .iter()
            .take(SHOWN)
            .enumerate()
            .map(|(at, page)| recent_row(thread, at, page, cx));
        let recent =
            (!pages.is_empty()).then(|| group("browser-recent", "Recent", None).children(rows));
        div()
            .id("browser-start")
            .debug_selector(|| "browser-start".into())
            .size_full()
            .overflow_y_scroll()
            .pt(px(S2))
            .child(
                groups()
                    .children(recent)
                    .children(servers)
                    .children(empty.then(|| {
                        div()
                            .p(px(S4))
                            .text_size(px(T_MD))
                            .text_color(rgb(TEXT_3))
                            .child("No recent pages")
                    })),
            )
            .into_any_element()
    }
}

/// A recent page: its title over its address, and a cross at its end under
/// the pointer that forgets it.
fn recent_row(
    thread: ThreadKey,
    at: usize,
    page: &Visit,
    cx: &mut Context<BrowserStartView>,
) -> Div {
    let id = SharedString::from(format!("browser-recent-{at}"));
    let hover = SharedString::from(format!("{id}-hover"));
    let address = page
        .url
        .split_once("://")
        .map_or(page.url.as_str(), |(_, address)| address);
    let address = address.trim_end_matches('/').to_owned();
    let (title, address) = match page.title.as_str() {
        "" => (address, String::new()),
        title => (title.to_owned(), address),
    };
    let (open, forget) = (page.url.clone(), page.url.clone());
    let row =
        group_row(
            id.clone(),
            Some(Mark::Icon(icons::GLOBE, TEXT_3)),
            title,
            address,
            cx,
        )
        .on_click(cx.listener(move |_, _: &gpui::ClickEvent, _, cx| {
            cx.emit(OpenRecent(thread, open.clone()))
        }));
    let forget = icon_button(
        format!("{id}-forget"),
        icons::CLOSE,
        IconSize::Inline,
        "Remove",
        cx,
    )
    .tip("Remove")
    .on_click(cx.listener(move |this, _, _, cx| {
        this.recent.forget(&forget, cx);
        cx.notify();
    }));
    div().relative().group(hover.clone()).child(row).child(
        div()
            .absolute()
            .top(px(S3))
            .right(px(S3))
            .invisible()
            .group_hover(hover, |style| style.visible())
            .child(forget),
    )
}
