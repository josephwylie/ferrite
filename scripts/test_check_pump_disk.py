import unittest

from check_pump_disk import bare, main, test_modules


SOURCE = '''use std::fs;

fn says_so(path: &Path) -> bool {
    pump::waits();
    path.exists()
}

fn asks_a_question(path: &Path) -> bool {
    disk::asks();
    path.is_file()
}

fn asks_through_the_disk(path: &Path) -> io::Result<PathBuf> {
    disk::canonicalize(path)
}

// fs::read(path) in a comment, and "fs::read(path)" in words
fn hidden(path: &Path) -> bool {
    path
        .exists()
}

fn starts(command: &mut Command) -> io::Result<Child> {
    command.spawn()
}

#[cfg(test)]
mod tests {
    fn scratch(path: &Path) { fs::create_dir_all(path).unwrap(); }
}
'''


class PumpDiskTests(unittest.TestCase):
    def test_a_call_that_does_not_say_it_waits_is_found(self):
        self.assertEqual(
            [(call.line, call.function) for call in bare("a.rs", SOURCE)],
            [(20, "hidden"), (24, "starts")],
        )

    def test_what_a_caller_says_covers_the_functions_inside_it(self):
        source = "fn outer() {\n    waits();\n    fn inner() { fs::read(path); }\n}\n"
        self.assertEqual(list(bare("a.rs", source)), [])

    def test_a_module_for_tests_alone_is_known_by_its_declaration(self):
        source = "#[cfg(test)]\nmod lived;\n#[cfg(test)]\npub(crate) mod world;\nmod log;\n"
        self.assertEqual(list(test_modules("src/history.rs", source)), ["src/history/lived", "src/history/world"])
        self.assertEqual(list(test_modules("src/api/mod.rs", source)), ["src/api/lived", "src/api/world"])

    def test_no_function_is_excused(self):
        for file, name in [
            ("crates/ferrite-engine/src/workspace/mod.rs", "scan"),
            ("crates/ferrite-engine/src/providers/claude/discovery.rs", "walk"),
        ]:
            source = f"fn {name}(dir: &Path) {{ fs::read_dir(dir); }}\n"
            self.assertEqual([call.function for call in bare(file, source)], [name])

    def test_the_engine_and_the_server_say_each_wait(self):
        self.assertEqual(main(), 0, "each is printed above")


if __name__ == "__main__":
    unittest.main()
