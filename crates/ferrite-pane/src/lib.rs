// Ferrite's Pane: the visible cell for one Thread. Its transcript, its
// Composer and the Draft, and what they draw with.
#[cfg(test)]
#[path = "../../ferrite-core/src/test_temp.rs"]
mod test_temp;

pub mod annotation_editor;
pub mod drawing_board;
pub mod band;
pub mod cell;
mod attachments;
pub mod composer;
pub mod decision;
pub mod details;
mod draft_files;
pub mod diff;
pub mod file_links;
pub mod link_target;
pub mod find;
pub mod image_viewer;
pub mod line;
mod link_chip;
mod markdown_image;
pub mod page;
pub mod pane;
pub mod passage;
pub mod preview;
pub mod prompt_drop;
pub mod quote;
pub mod rich;
pub mod select;
pub mod status;
pub mod transcript;
pub mod visual;

#[cfg(test)]
mod tests {
    /// Rule 10 over the Pane's render code (`ferrite_ui::face`).
    #[test]
    fn render_code_draws_only_covered_glyphs() {
        ferrite_ui::face::assert_render_code_draws_only_covered_glyphs(&[
            ("lib.rs", include_str!("lib.rs")),
            ("pane.rs", include_str!("pane.rs")),
            ("pane/text.rs", include_str!("pane/text.rs")),
            ("pane/block.rs", include_str!("pane/block.rs")),
            ("pane/prompt.rs", include_str!("pane/prompt.rs")),
            ("pane/tools.rs", include_str!("pane/tools.rs")),
            ("pane/turn_end.rs", include_str!("pane/turn_end.rs")),
            ("pane/composer.rs", include_str!("pane/composer.rs")),
            (
                "pane/background_work.rs",
                include_str!("pane/background_work.rs"),
            ),
            ("pane/menus.rs", include_str!("pane/menus.rs")),
            ("pane/output.rs", include_str!("pane/output.rs")),
            ("pane/usage.rs", include_str!("pane/usage.rs")),
            ("pane/working.rs", include_str!("pane/working.rs")),
            ("transcript.rs", include_str!("transcript.rs")),
            ("transcript/rows.rs", include_str!("transcript/rows.rs")),
            ("transcript/scroll.rs", include_str!("transcript/scroll.rs")),
            ("transcript/reply.rs", include_str!("transcript/reply.rs")),
            ("transcript/actions.rs", include_str!("transcript/actions.rs")),
            ("transcript/arrival.rs", include_str!("transcript/arrival.rs")),
            ("transcript/divider.rs", include_str!("transcript/divider.rs")),
            ("transcript/pill.rs", include_str!("transcript/pill.rs")),
            ("transcript/render_row.rs", include_str!("transcript/render_row.rs")),
            ("rich.rs", include_str!("rich.rs")),
            ("composer.rs", include_str!("composer.rs")),
            ("attachments.rs", include_str!("attachments.rs")),
            ("image_viewer.rs", include_str!("image_viewer.rs")),
            ("decision.rs", include_str!("decision.rs")),
            ("decision/cards.rs", include_str!("decision/cards.rs")),
            ("decision/cards/approval.rs", include_str!("decision/cards/approval.rs")),
            ("decision/cards/form.rs", include_str!("decision/cards/form.rs")),
            ("decision/cards/question.rs", include_str!("decision/cards/question.rs")),
            ("details.rs", include_str!("details.rs")),
            ("details/content.rs", include_str!("details/content.rs")),
            ("details/lineage.rs", include_str!("details/lineage.rs")),
            ("cell.rs", include_str!("cell.rs")),
            ("cell/footer.rs", include_str!("cell/footer.rs")),
            ("preview.rs", include_str!("preview.rs")),
            ("prompt_drop.rs", include_str!("prompt_drop.rs")),
            ("file_links.rs", include_str!("file_links.rs")),
            ("link_chip.rs", include_str!("link_chip.rs")),
            ("markdown_image.rs", include_str!("markdown_image.rs")),
        ]);
    }
}
