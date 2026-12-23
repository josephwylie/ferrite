//! The Settings sheet's views and the Project card, out of the Cockpit:
//! each owns its own state, reads what it draws of the window through a
//! `Source` (`ferrite_ui::source`) and says what the operator asks as an
//! event (ADR 0041). Nothing here names the Cockpit, so an edit to one
//! builds and tests without it.

pub mod accounts;
pub mod connections;
pub mod endpoint;
pub mod folder_browser;
pub mod form_sheet;
pub mod project_editor;
pub mod projects;
pub mod sheet;
pub mod sign_in;
pub mod usage;

#[cfg(test)]
mod tests {
    /// Rule 10 over this crate's render code (`ferrite_ui::face`).
    #[test]
    fn render_code_draws_only_covered_glyphs() {
        ferrite_ui::face::assert_render_code_draws_only_covered_glyphs(&[
            ("accounts.rs", include_str!("accounts.rs")),
            ("connections.rs", include_str!("connections.rs")),
            ("endpoint.rs", include_str!("endpoint.rs")),
            ("folder_browser.rs", include_str!("folder_browser.rs")),
            ("form_sheet.rs", include_str!("form_sheet.rs")),
            ("project_editor.rs", include_str!("project_editor.rs")),
            ("projects.rs", include_str!("projects.rs")),
            ("sheet.rs", include_str!("sheet.rs")),
            ("sign_in.rs", include_str!("sign_in.rs")),
            ("usage.rs", include_str!("usage.rs")),
            ("usage/limits.rs", include_str!("usage/limits.rs")),
            ("usage/spend.rs", include_str!("usage/spend.rs")),
        ]);
    }
}
