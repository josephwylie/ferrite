import io
from pathlib import Path
import subprocess
import tempfile
import unittest

import dealias
from dealias import THEME, Tree, main, plan

BASE = """\
// ================================================================== base
pub const INK: u32 = 0xf4f4f4;
pub const TEXT: u32 = INK;
pub const S2: f32 = 4.0;
pub const S4: f32 = 8.0;
pub const ROW: u32 = 28;
// ============================================================= end of base

"""


def theme(body: str) -> str:
    return BASE + body


class DealiasTests(unittest.TestCase):
    def setUp(self):
        self.hold = dict(dealias.HOLD)
        dealias.HOLD.clear()
        self.addCleanup(lambda: (dealias.HOLD.clear(), dealias.HOLD.update(self.hold)))

    def run_plan(self, files: dict[str, str]):
        tree = Tree(Path("/nonexistent"), dict(files))
        return plan(tree), tree.texts

    def test_a_chain_folds_into_the_token_it_ends_on(self):
        files = {
            THEME: theme("/// Inside a float.\npub const PAD: f32 = GAP;\n/// A gap.\npub const GAP: f32 = S4;\n"),
            "crates/ferrite-nav/src/row.rs": "use ferrite_ui::theme::*;\nfn f() -> f32 { PAD + GAP }\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(result.folded, {"GAP": "S4", "PAD": "S4"})
        self.assertEqual(texts["crates/ferrite-nav/src/row.rs"], "use ferrite_ui::theme::*;\nfn f() -> f32 { S4 + S4 }\n")
        self.assertEqual(texts[THEME], BASE)

    def test_the_base_blocks_own_aliases_stay_and_end_chains(self):
        files = {
            THEME: theme("pub const PLAIN: u32 = TEXT;\npub const SUM: f32 = S4 + S2;\npub const ONE: f32 = 1.0;\n"
                         "pub const CALL: f32 = f(S4);\n"),
            "crates/ferrite-pane/src/a.rs": "use ferrite_ui::theme::*;\nfn f() { (PLAIN, TEXT, SUM, ONE, CALL); }\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(result.folded, {"PLAIN": "TEXT"})
        self.assertIn("pub const TEXT: u32 = INK;", texts[THEME])
        self.assertIn("pub const SUM: f32 = S4 + S2;\npub const ONE: f32 = 1.0;\npub const CALL: f32 = f(S4);",
                      texts[THEME])
        self.assertIn("(TEXT, TEXT, SUM, ONE, CALL)", texts["crates/ferrite-pane/src/a.rs"])

    def test_qualified_paths_and_module_aliases_are_rewritten(self):
        files = {
            THEME: theme("pub const PAD: f32 = S4;\n"),
            "crates/ferrite-pane/src/a.rs": (
                "use ferrite_ui::theme;\n"
                "fn f() {\n"
                "    use ferrite_ui::theme as t;\n"
                "    (theme::PAD, ferrite_ui::theme::PAD, t::PAD, other::PAD);\n"
                "}\n"
            ),
            "crates/ferrite-ui/src/menu.rs": "fn f() -> f32 { crate::theme::PAD + super::theme::PAD }\n",
        }
        _, texts = self.run_plan(files)
        self.assertIn("(theme::S4, ferrite_ui::theme::S4, t::S4, other::PAD)", texts["crates/ferrite-pane/src/a.rs"])
        self.assertEqual(texts["crates/ferrite-ui/src/menu.rs"],
                         "fn f() -> f32 { crate::theme::S4 + super::theme::S4 }\n")

    def test_a_use_list_drops_an_import_its_rewrite_repeats(self):
        files = {
            THEME: theme("pub const PAD: f32 = S4;\npub const GAP: f32 = S2;\n"),
            "crates/ferrite-pane/src/a.rs": (
                "use ferrite_ui::theme::{PAD, S4, ROW};\n"
                "use ferrite_ui::theme::GAP;\n"
                "use ferrite_ui::{icons, theme::{S2, GAP as G}};\n"
                "fn f() { (PAD, S4, ROW, GAP, G); }\n"
            ),
            "crates/ferrite-pane/src/b.rs": (
                "use ferrite_ui::theme::{\n"
                "    S4,\n"
                "    PAD,\n"
                "};\n"
                "fn g() { (S4, PAD); }\n"
            ),
        }
        _, texts = self.run_plan(files)
        self.assertEqual(texts["crates/ferrite-pane/src/a.rs"], (
            "use ferrite_ui::theme::{S4, ROW};\n"
            "use ferrite_ui::{icons, theme::{S2, S2 as G}};\n"
            "fn f() { (S4, S4, ROW, S2, G); }\n"
        ))
        self.assertEqual(texts["crates/ferrite-pane/src/b.rs"], "use ferrite_ui::theme::{\n    S4,\n};\nfn g() { (S4, S4); }\n")

    def test_a_use_left_empty_goes_whole(self):
        files = {
            THEME: theme("pub const PAD: f32 = S4;\n"),
            "crates/ferrite-pane/src/a.rs": (
                "use ferrite_ui::theme::S4;\n"
                "use ferrite_ui::theme::{PAD};\n"
                "fn f() { (S4, PAD); }\n"
            ),
        }
        _, texts = self.run_plan(files)
        self.assertEqual(texts["crates/ferrite-pane/src/a.rs"], "use ferrite_ui::theme::S4;\nfn f() { (S4, S4); }\n")

    def test_a_child_module_reached_through_use_super_is_rewritten(self):
        files = {
            THEME: theme("pub const PAD: f32 = S4;\n"),
            "crates/ferrite-pane/src/pane.rs": "use ferrite_ui::theme::*;\nmod block;\n",
            "crates/ferrite-pane/src/pane/block.rs": "use super::*;\nfn f() -> f32 { PAD }\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(result.folded, {"PAD": "S4"})
        self.assertEqual(texts["crates/ferrite-pane/src/pane/block.rs"], "use super::*;\nfn f() -> f32 { S4 }\n")

    def test_an_unsafe_rewrite_is_skipped_with_its_reason(self):
        files = {
            THEME: theme("pub const SHADOWED: f32 = S4;\npub const QUOTED: f32 = S4;\npub const MACRO: f32 = S4;\n"
                         "pub const WIDE: f64 = S4;\npub const LOST: f32 = S4;\n"),
            "crates/ferrite-pane/src/a.rs": (
                "use ferrite_ui::theme::*;\n"
                "const S4: f32 = 9.0;\n"
                "fn f() { (SHADOWED, MACRO, WIDE); }\n"
                "fn g() { assert!(SOURCE.contains(\"QUOTED\")); }\n"
                "macro_rules! m { () => { MACRO } }\n"
            ),
            "crates/ferrite-pane/src/b.rs": "fn h() -> f32 { LOST }\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(result.folded, {})
        self.assertIn("`S4` is bound to another item", result.skipped["SHADOWED"])
        self.assertIn("named in a string", result.skipped["QUOTED"])
        self.assertIn("inside macro_rules!", result.skipped["MACRO"])
        self.assertIn("its type `f64` is not `S4`'s `f32`", result.skipped["WIDE"])
        self.assertIn("no theme import reaches", result.skipped["LOST"])
        self.assertEqual(texts, files)

    def test_a_held_alias_stays_and_ends_chains(self):
        dealias.HOLD["CHIP_H"] = ("| chip | 24 |", "chips stand 24")
        files = {
            THEME: theme("pub const CHIP_H: f32 = S4;\npub const FILE_CHIP_H: f32 = CHIP_H;\n"),
            "crates/ferrite-pane/src/a.rs": "use ferrite_ui::theme::*;\nfn f() { FILE_CHIP_H; }\n",
            dealias.MEASURED: "| chip | 24 |\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(result.folded, {"FILE_CHIP_H": "CHIP_H"})
        self.assertIn("CHIP_H", result.held)
        self.assertIn("fn f() { CHIP_H; }", texts["crates/ferrite-pane/src/a.rs"])
        self.assertEqual(result.notes, [])

    def test_dead_tokens_go_until_none_is_left(self):
        files = {
            THEME: theme("/// Read by nothing.\npub const LONE: f32 = 2.0 * SPAN;\npub const SPAN: f32 = 3.0 * S4;\n"
                         "pub const USED: f32 = 4.0 * S4;\n"),
            "crates/ferrite-pane/src/a.rs": "use ferrite_ui::theme::USED;\nfn f() -> f32 { USED }\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(result.dead, ["LONE", "SPAN"])
        self.assertEqual(texts[THEME], theme("pub const USED: f32 = 4.0 * S4;\n"))

    def test_a_doc_goes_with_its_token_and_stays_over_the_rest_it_leads(self):
        files = {
            THEME: theme(
                "/// The pill: its width, and its lift.\n"
                "pub const PILL_W: f32 = S4;\n"
                "pub const PILL_LIFT: f32 = 2.0 * S2;\n"
                "\n"
                "/// Between the parts.\n"
                "pub const PART_GAP: f32 = S4;\n"
                "pub const OTHER_W: f32 = 3.0 * S4;\n"
                "\n"
                "/// **The box** is drawn so.\n"
                "///\n"
                "/// More of its recipe.\n"
                "pub const BOX_ROW: f32 = S2;\n"
                "/// A row.\n"
                "pub const ROW_H: f32 = 2.0 * S4;\n"
            ),
            "crates/ferrite-pane/src/a.rs": "use ferrite_ui::theme::*;\nfn f() { (PILL_W, PILL_LIFT, PART_GAP, OTHER_W, BOX_ROW, ROW_H); }\n",
        }
        result, texts = self.run_plan(files)
        self.assertEqual(texts[THEME], theme(
            "/// The pill: its width, and its lift.\n"
            "pub const PILL_LIFT: f32 = 2.0 * S2;\n"
            "\n"
            "pub const OTHER_W: f32 = 3.0 * S4;\n"
            "\n"
            "// **The box** is drawn so.\n"
            "//\n"
            "// More of its recipe.\n"
            "/// A row.\n"
            "pub const ROW_H: f32 = 2.0 * S4;\n"
        ))
        self.assertIn("the doc over PILL_W now stands over PILL_LIFT", result.notes)
        self.assertIn("the doc over PART_GAP went with it; OTHER_W after it had none", result.notes)

    def test_comments_follow_the_rename(self):
        files = {
            THEME: theme("pub const PAD: f32 = S4;\n/// Twice `PAD`.\npub const TWICE: f32 = 2.0 * PAD;\n"),
            "crates/ferrite-pane/src/a.rs": "use ferrite_ui::theme::*;\n// `PAD` either side.\nfn f() { TWICE; }\n",
        }
        _, texts = self.run_plan(files)
        self.assertIn("/// Twice `S4`.\npub const TWICE: f32 = 2.0 * S4;", texts[THEME])
        self.assertIn("// `S4` either side.", texts["crates/ferrite-pane/src/a.rs"])

    def test_a_second_run_finds_nothing_to_do(self):
        files = {
            THEME: theme("pub const PAD: f32 = GAP;\npub const GAP: f32 = S4;\npub const LONE: f32 = 2.0 * S4;\n"),
            "crates/ferrite-pane/src/a.rs": "use ferrite_ui::theme::{GAP, PAD, S4};\nfn f() { (GAP, PAD, S4); }\n",
        }
        first, texts = self.run_plan(files)
        self.assertTrue(first.work())
        second, again = self.run_plan(texts)
        self.assertFalse(second.work())
        self.assertEqual(again, texts)


class CheckTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.write(THEME, theme("pub const PAD: f32 = S4;\n"))
        self.write("crates/ferrite-pane/src/a.rs", "use ferrite_ui::theme::*;\nfn f() { PAD; }\n")
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True)
        subprocess.run(["git", "add", "."], cwd=self.root, check=True)

    def write(self, relative: str, text: str):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def test_check_changes_nothing_and_fails_while_work_is_left(self):
        out = io.StringIO()
        self.assertEqual(main(["--check"], self.root, out), 1)
        self.assertIn("would fold 1 aliases", out.getvalue())
        self.assertIn("PAD", (self.root / THEME).read_text())
        self.assertEqual(main([], self.root, io.StringIO()), 0)
        self.assertEqual((self.root / "crates/ferrite-pane/src/a.rs").read_text(),
                         "use ferrite_ui::theme::*;\nfn f() { S4; }\n")
        self.assertEqual(main(["--check"], self.root, io.StringIO()), 0)


if __name__ == "__main__":
    unittest.main()
