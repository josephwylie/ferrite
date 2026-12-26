import io
from pathlib import Path
import tempfile
import unittest

from check_versioned_shapes import Shape, main

NOTES = "crates/notes/src/notes.rs"
SHAPES = {
    "notes": Shape(NOTES, "VERSION", ("Stored",), exact=True),
    "tabs": Shape("crates/notes/src/tabs.rs", "OURS", ("Tabs",), field="tabs"),
}
SOURCE = '''
use crate::part::{self, Part as Piece};
const VERSION: u32 = 4;

/// The file.
#[derive(Debug, Serialize, Deserialize)]
struct Stored {
    version: u32,
    pub(crate) pieces: Vec<Piece>,
    kind: part::Kind,
    #[serde(skip)]
    seen: Cell,
}
'''
PART = '''
#[derive(Serialize, Deserialize)]
pub struct Part {
    words: String, // what it says
    row: Row,
}
#[derive(Serialize, Deserialize)]
pub struct Row(pub u64);
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Plain,
    Named { name: String },
}
'''
TABS = '''
pub const OURS: Tabs = Tabs { tabs: 2, other: 9 };
#[derive(Serialize, Deserialize)]
pub struct Tabs { tabs: u32, other: u32 }
'''


class VersionedShapeTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "scripts").mkdir()
        self.write("lib.rs", "mod notes; mod part; mod tabs;")
        self.write("notes.rs", SOURCE)
        self.write("part.rs", PART)
        self.write("tabs.rs", TABS)
        self.run_check("--write")

    def write(self, name: str, text: str):
        file = self.root / "crates" / "notes" / "src" / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text, encoding="utf-8")

    def run_check(self, *args: str, shapes=SHAPES) -> tuple[int, str]:
        out = io.StringIO()
        return main(["--root", str(self.root), *args], out, shapes), out.getvalue()

    def test_every_shape_here_is_the_one_recorded_for_its_number(self):
        out = io.StringIO()
        self.assertEqual(main([], out), 0, out.getvalue())

    def test_what_is_not_written_may_change(self):
        self.write("notes.rs", SOURCE.replace("The file.", "Another word.").replace("seen: Cell", "seen: Other")
                   .replace("Debug, ", "").replace("pub(crate) ", ""))
        self.write("part.rs", PART.replace("pub u64", "u64"))
        self.assertEqual(self.run_check(), (0, "Versioned shapes checked: notes, tabs.\n"))

    def test_a_shape_that_changed_under_its_number_fails_until_that_is_raised(self):
        changes = {
            "a field of a type it holds": ("part.rs", PART.replace("words: String,", "words: String, at: u64,"),
                                           "+ Part.at: u64"),
            "a field that may be absent": ("part.rs", PART.replace("words: String,", "words: String, at: Option<u64>,"),
                                           "+ Part.at: Option<u64>"),
            "a type": ("part.rs", PART.replace("words: String", "words: Vec<String>"), "- Part.words: String"),
            "a variant": ("part.rs", PART.replace("Plain,", "Plain, Loud,"), "+ Kind::Loud"),
            "a field of a variant": ("part.rs", PART.replace("name: String", "name: u8"), "+ Kind::Named.name: u8"),
            "how it is spelled": ("part.rs", PART.replace("snake_case", "kebab-case"), '- Kind #[serde(rename_all="snake_case")]'),
        }
        for change, (file, text, line) in changes.items():
            with self.subTest(change=change):
                self.setUp()
                self.write(file, text)
                for args in [(), ("--write",)]:
                    code, said = self.run_check(*args)
                    self.assertEqual(code, 1)
                    self.assertIn(line, said)
                    self.assertIn(f"Raise VERSION in {NOTES} to 5", said)
                self.write("notes.rs", SOURCE.replace("= 4", "= 5"))
                self.assertIn("was raised to 5. Run `", self.run_check()[1])
                self.assertEqual(self.run_check("--write")[0], 0)
                self.assertEqual(self.run_check()[0], 0)

    def test_a_raise_says_what_an_older_document_lacks(self):
        self.write("notes.rs", SOURCE.replace("= 4", "= 5"))
        self.write("part.rs", PART.replace("words: String,", "words: String, at: u64, by: Option<u64>, #[serde(default)] of: u64,"))
        said = self.run_check("--write")[1]
        self.assertIn("A document of version 4 lacks `Part.at: u64`", said)
        self.assertEqual(said.count("lacks"), 1)

    def test_a_field_that_may_be_absent_is_recorded_under_the_same_number(self):
        self.write("tabs.rs", TABS.replace("other: u32 }", "other: u32, width: Option<f32> }"))
        code, said = self.run_check()
        self.assertEqual(code, 1)
        self.assertIn("An older build reads past this", said)
        self.assertEqual(self.run_check("--write")[0], 0)
        self.write("tabs.rs", TABS.replace("other: u32 }", "other: u32, width: f32 }"))
        self.assertIn("Raise OURS.tabs in crates/notes/src/tabs.rs to 3", self.run_check("--write")[1])

    def test_a_variant_of_an_enum_named_with_its_module_raises_the_number(self):
        held = TABS.replace("tabs: 2", "tabs: 3").replace("other: u32 }", "other: u32, kind: crate::part::Kind, shade: crate::tone::Kind }")
        self.write("lib.rs", "mod notes; mod part; mod tabs; mod tone;")
        self.write("tone.rs", "#[derive(Serialize, Deserialize)]\npub enum Kind { Dim, Lit }\n")
        self.write("tabs.rs", held)
        self.assertEqual(self.run_check("--write")[0], 0)
        self.assertIn("tone::Kind::Lit", (self.root / "scripts/versioned-shapes/tabs.txt").read_text(encoding="utf-8"))
        self.write("tone.rs", "#[derive(Serialize, Deserialize)]\npub enum Kind { Dim, Lit, Glow }\n")
        code, said = self.run_check("--write")
        self.assertEqual(code, 1)
        self.assertIn("Raise OURS.tabs in crates/notes/src/tabs.rs to 4", said)

    def test_a_number_only_rises(self):
        self.write("notes.rs", SOURCE.replace("= 4", "= 3"))
        code, said = self.run_check("--write")
        self.assertEqual(code, 1)
        self.assertIn("It is only raised", said)

    def test_a_version_nobody_named_fails(self):
        for held in ["pub const LOG_SCHEMA: u32 = 1;", "#[derive(Serialize)] struct S { version: u32 } fn f() { S { version: 1 } }"]:
            with self.subTest(held=held):
                self.write("part.rs", PART + held)
                code, said = self.run_check()
                self.assertEqual(code, 1)
                self.assertIn("crates/notes/src/part.rs: nothing holds", said)
        self.write("part.rs", PART + "#[cfg(test)] mod tests { const VERSION: u32 = 1; }")
        self.assertEqual(self.run_check()[0], 0)

    def test_two_changes_that_raise_to_one_number_do_not_merge_unseen(self):
        def raised(*fields: str) -> list[str]:
            self.write("part.rs", PART.replace("words: String,", ", ".join(["words: String", *fields, ""])))
            self.assertEqual(self.run_check("--write")[0], 0)
            return record.read_text(encoding="utf-8").splitlines(keepends=True)

        record = self.root / "scripts/versioned-shapes/notes.txt"
        self.write("notes.rs", SOURCE.replace("= 4", "= 5"))
        ours = raised("at: u64")
        record.unlink()
        theirs = raised("by: u64")
        self.assertNotEqual(ours[0], theirs[0], "git finds a conflict on the line of the number")
        record.unlink()
        both = raised("at: u64", "by: u64")
        record.write_text(ours[0] + "".join(both[1:]), encoding="utf-8")
        code, said = self.run_check("--write")
        self.assertEqual(code, 1)
        self.assertIn("Two changes each took that number", said)
        self.assertIn("to 6", said)

    def test_a_type_it_cannot_tell_from_another_is_not_passed_over(self):
        self.write("notes.rs", SOURCE.replace("part::{self, Part as Piece}", "part::{self, Piece}"))
        self.write("tabs.rs", TABS + "struct Piece;")
        with self.assertRaisesRegex(LookupError, "holds a Piece"):
            self.run_check()


if __name__ == "__main__":
    unittest.main()
