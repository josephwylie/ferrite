use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use gpui::component::button::ButtonVariants as _;
use gpui::{
    base::text::{ImageNode, LinkMark, TextViewState},
    div, prelude::*, px, relative, rgb, AnyElement, App, ClickEvent, Div, ObjectFit,
    SharedString, WeakEntity, Window,
};

use crate::file_links::{reading, FileLink};
use crate::pane::prompt::{image_caption, image_facts, ImageFacts};
use crate::preview::Preview;
use ferrite_ui::{components, icons, menu, pointer, theme};

pub(crate) type LinkActivateFn =
    Arc<dyn Fn(&LinkMark, &ClickEvent, &mut Window, &mut App) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct ImageContext {
    pub(crate) id_salt: SharedString,
    /// The text the images are in, which holds this: weak, or neither goes.
    pub(crate) text: WeakEntity<TextViewState>,
    pub(crate) cwd: Option<PathBuf>,
    pub(crate) preview: Option<Preview>,
    pub(crate) frame_w: f32,
    pub(crate) on_link_click: LinkActivateFn,
}

struct FileCard<'a> {
    ix: usize,
    raw_url: &'a str,
    display_path: PathBuf,
    open_path: PathBuf,
    facts: ImageFacts,
    label: String,
    tooltip: String,
    external_link: Option<LinkMark>,
}

pub(crate) fn fitted_size((nw, nh): (u32, u32), max_w: f32, max_h: f32) -> (f32, f32) {
    let (nw, nh) = (nw as f32, nh as f32);
    if nw <= 0.0 || nh <= 0.0 {
        return (max_w, max_h);
    }
    let scale = (max_w / nw).min(max_h / nh).min(1.0);
    ((nw * scale).max(1.0), (nh * scale).max(1.0))
}

fn images(text: &WeakEntity<TextViewState>, cx: &App) -> Vec<ImageNode> {
    text.upgrade().map_or(Vec::new(), |text| text.read(cx).images())
}

fn image_file(image: &ImageNode, cwd: Option<&Path>, remote: bool) -> Option<FileLink> {
    let address = reading(&image.url, image.written.as_deref(), cwd, remote);
    FileLink::resolve_on(address, cwd, remote)
}

pub(crate) fn resolve_gallery(
    images: &[ImageNode],
    cwd: Option<&Path>,
    remote: bool,
) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for image in images {
        if let Some(file) = image_file(image, cwd, remote) {
            if !paths.contains(&file.path) {
                paths.push(file.path);
            }
        }
    }
    paths
}

pub(crate) fn render_image(
    ix: usize,
    image: &ImageNode,
    ctx: &ImageContext,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let is_remote = ctx.preview.as_ref().is_some_and(Preview::remote_files);
    let file = image_file(image, ctx.cwd.as_deref(), is_remote);

    match file {
        Some(file) if is_remote => render_remote_image(ix, image, file.path, ctx, cx),
        Some(file) => render_local_image(ix, image, file.path, ctx, cx),
        None => render_url_image(ix, image, ctx, cx),
    }
}

fn render_local_image(
    ix: usize,
    image: &ImageNode,
    path: PathBuf,
    ctx: &ImageContext,
    cx: &App,
) -> AnyElement {
    let name = file_name(&path);
    let label = image_label(image, Some(&name));
    let Some(facts) = image_facts(&path) else {
        return missing_card(
            SharedString::from(format!("md-img-missing-{}-{ix}-{}", ctx.id_salt, image.url)),
            &label,
            path.display().to_string(),
            ctx.frame_w,
        );
    };
    let tooltip = image_caption(&name, Some(facts));
    let external_link = non_self_link(image, &path, ctx.cwd.as_deref(), false);
    render_loaded_file_card(
        FileCard {
            ix,
            raw_url: &image.url,
            display_path: path.clone(),
            open_path: path,
            facts,
            label,
            tooltip,
            external_link,
        },
        ctx,
        cx,
    )
}

fn render_remote_image(
    ix: usize,
    image: &ImageNode,
    remote_path: PathBuf,
    ctx: &ImageContext,
    cx: &App,
) -> AnyElement {
    let preview = ctx
        .preview
        .as_ref()
        .expect("remote_files requires a preview");
    let name = file_name(&remote_path);
    let label = image_label(image, Some(&name));
    let external_link = non_self_link(image, &remote_path, ctx.cwd.as_deref(), true);

    if let Some(local) = preview.attachment_local(&remote_path) {
        if let Some(facts) = image_facts(&local) {
            let tooltip = image_caption(&name, Some(facts));
            return render_loaded_file_card(
                FileCard {
                    ix,
                    raw_url: &image.url,
                    display_path: local,
                    open_path: remote_path,
                    facts,
                    label,
                    tooltip,
                    external_link,
                },
                ctx,
                cx,
            );
        }
    }

    let status = if preview.attachment_failed(&remote_path) {
        "Preview unavailable"
    } else if Preview::fetches(&remote_path) {
        "Loading preview"
    } else {
        "Remote image"
    };
    let rect = Rc::new(Cell::new(None));
    let measured = rect.clone();
    let frame = components::on_bounds(
        card_shell()
            .debug_selector(|| "markdown-image-remote".into())
            .h(px(theme::BAR_LG))
            .max_w(px(ctx.frame_w))
            .hover(|style| style.border_color(theme::LINE_2))
            .child(compact_row(&label, status)),
        move |bounds, _, _| measured.set(Some(bounds)),
    );

    let host = ctx.preview.clone();
    let text = ctx.text.clone();
    let cwd = ctx.cwd.clone();
    let on_link_click = ctx.on_link_click.clone();
    let tooltip = remote_path.display().to_string();
    let selector: SharedString = format!("markdown-image-file-{name}").into();
    image_button(
        SharedString::from(format!("md-img-remote-{}-{ix}-{}", ctx.id_salt, image.url)),
        selector,
        label,
        cx,
    )
    .h(px(theme::BAR_LG))
    .max_w(px(ctx.frame_w))
    .tooltip_builder(menu::tooltip(tooltip))
    .child(frame)
    .on_click(move |event, window, cx| {
        gpui::base::TextSelection::end(window, cx);
        cx.stop_propagation();
        if let Some(link_url) = &external_link {
            on_link_click(link_url, event, window, cx);
        } else if let Some(preview) = &host {
            let gallery = resolve_gallery(&images(&text, cx), cwd.as_deref(), true);
            preview.open(remote_path.clone(), None, &gallery, rect.get(), window, cx);
        }
    })
    .into_any_element()
}

fn render_loaded_file_card(card: FileCard<'_>, ctx: &ImageContext, cx: &App) -> AnyElement {
    let border_total = theme::HAIRLINE_W + theme::HAIRLINE_W;
    let inner_max = (ctx.frame_w - border_total).max(theme::HAIRLINE_W);
    let error_label = card.label.clone();
    let img_id = SharedString::from(format!("md-img-{}-{}-{}", ctx.id_salt, card.ix, card.raw_url));
    let inner_radius = px(theme::R_CARD - theme::HAIRLINE_W);
    let fitted = card
        .facts
        .size
        .filter(|&(w, h)| w > 0 && h > 0)
        .map(|natural| fitted_size(natural, inner_max, inner_max));

    let picture = match fitted {
        Some(_) => gpui::img(card.display_path)
            .id(img_id)
            .size_full()
            .rounded(inner_radius)
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || {
                compact_row(&error_label, "Image unavailable").into_any_element()
            }),
        None => gpui::img(card.display_path)
            .id(img_id)
            .w_full()
            .max_h(px(inner_max))
            .rounded(inner_radius)
            .object_fit(ObjectFit::Contain)
            .with_fallback(move || {
                compact_row(&error_label, "Image unavailable").into_any_element()
            }),
    };

    let rect = Rc::new(Cell::new(None));
    let measured = rect.clone();
    let base_frame = card_shell()
        .debug_selector(|| "markdown-image-frame".into())
        .hover(|style| style.border_color(theme::LINE_2))
        .child(picture);
    let sized_frame = match fitted {
        Some((w, h)) => base_frame
            .w(px(w + border_total))
            .h(px(h + border_total))
            .max_w(relative(1.)),
        None => base_frame
            .w(px(ctx.frame_w))
            .max_w(relative(1.))
            .min_h(px(theme::BAR_LG)),
    };
    let frame = components::on_bounds(sized_frame, move |bounds, _, _| measured.set(Some(bounds)));

    let host = ctx.preview.clone();
    let text = ctx.text.clone();
    let cwd = ctx.cwd.clone();
    let on_link_click = ctx.on_link_click.clone();
    let open_path = card.open_path;
    let external_link = card.external_link;
    let selector: SharedString =
        format!("markdown-image-file-{}", file_name(&open_path)).into();
    let button = image_button(
        SharedString::from(format!(
            "md-img-btn-{}-{}-{}",
            ctx.id_salt, card.ix, card.raw_url
        )),
        selector,
        card.label,
        cx,
    )
    .tooltip_builder(menu::tooltip(card.tooltip));
    let button = match fitted {
        Some((w, h)) => button
            .w(px(w + border_total))
            .h(px(h + border_total))
            .max_w(relative(1.)),
        None => button
            .w(px(ctx.frame_w))
            .h_auto()
            .max_w(relative(1.)),
    };
    button
        .child(frame)
        .on_click(move |event, window, cx| {
            gpui::base::TextSelection::end(window, cx);
            cx.stop_propagation();
            if let Some(link_url) = &external_link {
                on_link_click(link_url, event, window, cx);
            } else if let Some(preview) = &host {
                let gallery = resolve_gallery(
                    &images(&text, cx),
                    cwd.as_deref(),
                    preview.remote_files(),
                );
                preview.open(open_path.clone(), None, &gallery, rect.get(), window, cx);
            } else {
                FileLink {
                    path: open_path.clone(),
                    location: None,
                }
                .open(window, cx);
            }
        })
        .into_any_element()
}

fn render_url_image(ix: usize, image: &ImageNode, ctx: &ImageContext, cx: &App) -> AnyElement {
    let border_total = theme::HAIRLINE_W + theme::HAIRLINE_W;
    let inner_max = (ctx.frame_w - border_total).max(theme::HAIRLINE_W);
    let fallback_name = url_name(image.url.as_ref());
    let label = image_label(image, fallback_name.as_deref());
    let loading_label = label.clone();
    let error_label = label.clone();
    let picture = gpui::img(image.url.clone())
        .id(SharedString::from(format!(
            "md-img-url-{}-{ix}-{}",
            ctx.id_salt, image.url
        )))
        .w_full()
        .max_h(px(inner_max))
        .rounded(px(theme::R_CARD - theme::HAIRLINE_W))
        .object_fit(ObjectFit::Contain)
        .with_loading(move || compact_row(&loading_label, "Loading image").into_any_element())
        .with_fallback(move || compact_row(&error_label, "Image unavailable").into_any_element());

    let link_url = image
        .link
        .as_ref()
        .filter(|link| !link.url.is_empty())
        .cloned();

    let frame = card_shell()
        .debug_selector(|| "markdown-image-frame".into())
        .w(px(ctx.frame_w))
        .max_w(relative(1.))
        .min_h(px(theme::BAR_LG))
        .when(link_url.is_some(), |frame| {
            frame.hover(|style| style.border_color(theme::LINE_2))
        })
        .child(picture);

    let Some(link_url) = link_url else {
        return frame.into_any_element();
    };
    let on_link_click = ctx.on_link_click.clone();
    let selector: SharedString = format!("markdown-image-url-{ix}").into();
    image_button(
        SharedString::from(format!("md-img-url-btn-{}-{ix}-{}", ctx.id_salt, image.url)),
        selector,
        label,
        cx,
    )
    .w(px(ctx.frame_w))
    .h_auto()
    .max_w(relative(1.))
    .child(frame)
    .on_click(move |event, window, cx| {
        gpui::base::TextSelection::end(window, cx);
        cx.stop_propagation();
        on_link_click(&link_url, event, window, cx);
    })
    .into_any_element()
}

fn missing_card(
    id: SharedString,
    label: &str,
    tooltip: String,
    frame_w: f32,
) -> AnyElement {
    card_shell()
        .id(id)
        .debug_selector(|| "markdown-image-missing".into())
        .h(px(theme::BAR_LG))
        .max_w(px(frame_w))
        .tooltip(menu::tooltip(tooltip))
        .child(compact_row(label, "Missing"))
        .into_any_element()
}

fn card_shell() -> Div {
    div()
        .flex_shrink_0()
        .rounded(px(theme::R_CARD))
        .border_1()
        .border_color(theme::LINE)
        .bg(theme::CODE_FILL)
        .overflow_hidden()
        .max_w(relative(1.))
}

fn image_button(
    id: SharedString,
    selector: SharedString,
    label: String,
    cx: &App,
) -> gpui::component::button::Button {
    components::button(id)
        .debug_selector(move || selector.to_string())
        .custom(pointer::button_variant(
            theme::TRANSPARENT.into(),
            rgb(theme::TEXT).into(),
            theme::TRANSPARENT.into(),
            cx,
        ))
        .accessibility_label(label)
        .p_0()
        .rounded(px(theme::R_CARD))
        .cursor_pointer()
}

fn compact_row(label: &str, status: &'static str) -> Div {
    div()
        .w_full()
        .h(px(theme::BAR_LG))
        .px(px(theme::S5))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::S3))
        .font_family(theme::FONT_UI)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::S3))
                .min_w_0()
                .child(icons::icon(icons::IMAGE, theme::ICON, theme::TEXT_3))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::T_MD))
                        .line_height(px(theme::LH_MD))
                        .font_weight(theme::W_BODY)
                        .text_color(rgb(theme::TEXT_2))
                        .child(SharedString::from(label.to_owned())),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(theme::T_SM))
                .line_height(px(theme::LH_SM))
                .font_weight(theme::W_BODY)
                .text_color(rgb(theme::TEXT_3))
                .child(status),
        )
}

fn non_self_link(
    image: &ImageNode,
    path: &Path,
    cwd: Option<&Path>,
    remote: bool,
) -> Option<LinkMark> {
    let link = image.link.as_ref()?;
    let url = link.url.as_ref().trim();
    if url.is_empty() || url == image.url.as_ref().trim() {
        return None;
    }
    if let Some(resolved) = FileLink::resolve_on(reading(url, link.written.as_deref(), cwd, remote), cwd, remote) {
        if resolved.path == path {
            return None;
        }
    }
    Some(link.clone())
}

fn file_name(path: &Path) -> String {
    ferrite_core::attachment_transfer::file_name_any(path)
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        })
}

fn url_name(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let segment = parsed
        .path_segments()?
        .rev()
        .find(|segment| !segment.is_empty())?;
    let decoded = percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .ok()?;
    (!decoded.is_empty()).then(|| decoded.into_owned())
}

fn image_label(image: &ImageNode, fallback_name: Option<&str>) -> String {
    if let Some(alt) = image.alt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return alt.to_owned();
    }
    if let Some(title) = image
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return title.to_owned();
    }
    if let Some(name) = fallback_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    "Image".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitted_size_preserves_aspect_ratio_without_upscaling() {
        let (w, h) = fitted_size((1440, 900), 372.4, 372.4);
        assert!((w - 372.4).abs() < 0.01);
        assert!((h - 232.75).abs() < 0.01);

        let (w, h) = fitted_size((390, 844), 372.4, 372.4);
        assert!((w - 172.08).abs() < 0.1);
        assert!((h - 372.4).abs() < 0.01);

        let (w, h) = fitted_size((820, 1180), 372.4, 372.4);
        assert!((w - 258.79).abs() < 0.1);
        assert!((h - 372.4).abs() < 0.01);

        let (w, h) = fitted_size((120, 80), 372.4, 372.4);
        assert_eq!((w, h), (120.0, 80.0));
    }

    #[test]
    fn resolve_gallery_deduplicates_local_images_and_skips_urls() {
        let cwd = Path::new("/repo");
        let images: Vec<ImageNode> = [
            "shots/light.png",
            "/abs/dark.png",
            "shots/light.png",
            "https://example.com/a.png",
            "shots/my%20shot.png",
        ]
        .into_iter()
        .map(|url| ImageNode { url: url.into(), ..Default::default() })
        .collect();
        assert_eq!(
            resolve_gallery(&images, Some(cwd), false),
            vec![
                PathBuf::from("/repo/shots/light.png"),
                PathBuf::from("/abs/dark.png"),
                PathBuf::from("/repo/shots/my shot.png"),
            ]
        );
    }

    /// A remote Thread's image paths are that machine's strings on every
    /// platform: a Unix path gets no drive, `\` or this machine's home, and
    /// a Windows one stays whole.
    #[test]
    fn remote_inline_image_paths_stay_the_remote_machines_strings() {
        let images: Vec<ImageNode> = [
            "shots/light.png",
            "/home/me/.ferrite/attachments/0123456789abcdef01234567/shot.png",
            "~/shots/dark.png",
            r"C:\Users\me\shot.png",
        ]
        .into_iter()
        .map(|url| ImageNode { url: url.into(), ..Default::default() })
        .collect();
        let gallery = resolve_gallery(&images, Some(Path::new("/home/me/repo")), true);
        assert_eq!(
            gallery.iter().map(|path| path.to_str().unwrap()).collect::<Vec<_>>(),
            [
                "/home/me/repo/shots/light.png",
                "/home/me/.ferrite/attachments/0123456789abcdef01234567/shot.png",
                "~/shots/dark.png",
                r"C:\Users\me\shot.png",
            ]
        );
    }
}
