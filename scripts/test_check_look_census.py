import io
import json
from pathlib import Path
import tempfile
import unittest

from check_look_census import main, values


THEME = "pub const GROUND: u32 = 0x171717;\npub const ROW_H: f32 = 28.;\n"
VIEW = '''fn row() -> Div {
    div().h(px(28.)).rounded(px(6.)).bg(rgb(0x171717)).font_weight(FontWeight::MEDIUM).gap_2()
}
fn fade() -> Duration { Duration::from_millis(120) }
'''


class LookCensusTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.write("crates/ferrite-ui/src/theme.rs", THEME)
        self.write("crates/ferrite-nav/src/card.rs", VIEW)
        self.baseline = self.root / "look-census.json"

    def write(self, relative: str, text: str):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def run_check(self, *flags: str) -> tuple[int, str]:
        out = io.StringIO()
        code = main(["--root", str(self.root), "--baseline", str(self.baseline), *flags], out)
        return code, out.getvalue()

    def test_write_records_each_kind_and_the_themes_tokens(self):
        self.assertEqual(self.run_check("--write")[0], 0)
        counts = json.loads(self.baseline.read_text())
        self.assertEqual(counts["ferrite-nav"], {"radius": 1, "duration": 1, "colour": 1, "face": 1, "size": 2})
        self.assertEqual(counts["ferrite-ui"], {"radius": 0, "duration": 0, "colour": 0, "face": 0, "size": 0})
        self.assertEqual(counts["theme tokens"], {"named": 2})

    def test_passes_at_the_baseline(self):
        self.run_check("--write")
        code, out = self.run_check()
        self.assertEqual(code, 0, out)
        self.assertNotIn("Rose", out)

    def test_a_stray_value_of_each_kind_fails(self):
        strays = {
            "radius": "fn a() { div().rounded_md() }\n",
            "duration": "fn a() { Animation::new(Duration::from_secs_f32(0.2)) }\n",
            "colour": "fn a() { div().bg(hsla(0., 0., 1., 0.1)) }\n",
            "face": 'fn a() { div().font_family("Inter") }\n',
            "size": "const PAD: f32 = 12.;\n",
        }
        for kind, text in strays.items():
            with self.subTest(kind=kind):
                self.setUp()
                self.run_check("--write")
                self.write("crates/ferrite-pane/src/new.rs", text)
                code, out = self.run_check()
                self.assertEqual(code, 1, out)
                self.assertIn(f"Rose: ferrite-pane {kind} 0 to 1.", out)

    def test_a_token_added_to_the_theme_fails(self):
        self.run_check("--write")
        self.write("crates/ferrite-ui/src/theme.rs", THEME + "pub const NAV_ROW_H: f32 = 30.;\n")
        code, out = self.run_check()
        self.assertEqual(code, 1, out)
        self.assertIn("Rose: theme tokens named 2 to 3.", out)

    def test_a_fall_fails_until_it_is_recorded(self):
        self.run_check("--write")
        self.write("crates/ferrite-nav/src/card.rs", "fn row() -> Div { div().h(px(theme::ROW_H)) }\n")
        code, out = self.run_check()
        self.assertEqual(code, 1, out)
        self.assertIn("Fell: ferrite-nav radius 1 to 0;", out)
        self.assertIn("run `python3 scripts/check_look_census.py --write` and commit scripts/look-census.json", out)
        self.assertEqual(self.run_check("--write")[0], 0)
        self.assertEqual(self.run_check()[0], 0)

    def test_write_refuses_a_total_that_rose(self):
        self.run_check("--write")
        before = self.baseline.read_text()
        self.write("crates/ferrite-pane/src/new.rs", "fn a() { div().w(px(320.)) }\n")
        code, out = self.run_check("--write")
        self.assertEqual(code, 1, out)
        self.assertIn("not recorded", out)
        self.assertEqual(self.baseline.read_text(), before)

    def test_a_value_that_moves_between_crates_can_be_recorded(self):
        self.run_check("--write")
        self.write("crates/ferrite-nav/src/card.rs", "")
        self.write("crates/ferrite-pane/src/card.rs", VIEW)
        self.assertEqual(self.run_check()[0], 1)
        self.assertEqual(self.run_check("--write")[0], 0)

    def test_tests_comments_strings_timers_and_zeros_are_not_counted(self):
        self.assertEqual(values('''
// px(12.) rgb(0x171717)
const SAID: &str = "px(12.) Duration::from_millis(100)";
const POLL_EVERY: Duration = Duration::from_millis(250);
fn wait() { std::thread::sleep(Duration::from_millis(5)); }
fn flat() { div().p(px(0.)).rounded_l(px(0.)).opacity(1.).gap_0().rounded_full().size_full() }
#[cfg(test)]
mod tests {
    fn sized() { assert_eq!(height, px(28.)); }
}
#[cfg(test)]
use gpui::px;
fn after() { div().w(px(4.)) }
'''), [("size", 13)])

    def test_test_and_harness_files_and_other_crates_are_not_counted(self):
        self.run_check("--write")
        for relative in ["crates/ferrite-nav/src/view/tests.rs", "crates/ferrite-nav/tests/rows.rs",
                         "crates/ferrite-cockpit/src/visual_reference/scene.rs", "crates/ferrite-core/src/log.rs"]:
            self.write(relative, VIEW)
        self.assertEqual(self.run_check()[0], 0)

    def test_list_names_each_values_file_and_line(self):
        code, out = self.run_check("--list", "ferrite-nav")
        self.assertEqual(code, 0)
        self.assertIn("crates/ferrite-nav/src/card.rs:2: radius", out)
        self.assertIn("crates/ferrite-nav/src/card.rs:4: duration", out)


if __name__ == "__main__":
    unittest.main()
