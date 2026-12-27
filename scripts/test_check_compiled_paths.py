import unittest

from check_compiled_paths import compiled, main


class CompiledPathTests(unittest.TestCase):
    def test_a_path_taken_as_the_code_is_compiled_is_found(self):
        source = 'fn a() {\n    concat!(env!("CARGO_MANIFEST_DIR"), "/x");\n}\nconst B: &str = env!(\n    "CARGO_BIN_EXE_ferrited"\n);\n'
        self.assertEqual(list(compiled(source)), [(2, "CARGO_MANIFEST_DIR"), (4, "CARGO_BIN_EXE_ferrited")])

    def test_each_way_to_write_the_macro_is_found(self):
        for source in ['option_env!("CARGO_MANIFEST_DIR")', 'env!["CARGO_MANIFEST_DIR"]', 'env! { "CARGO_MANIFEST_DIR" }',
                       'env!(r"CARGO_MANIFEST_DIR")', 'env!(r#"CARGO_MANIFEST_DIR"#)']:
            with self.subTest(source=source):
                self.assertEqual(list(compiled(source)), [(1, "CARGO_MANIFEST_DIR")])

    def test_what_is_asked_as_the_code_runs_and_what_is_no_path_are_not(self):
        source = 'env::var("CARGO_MANIFEST_DIR"); env::var_os("CARGO_BIN_EXE_ferrited"); env!("CARGO_PKG_VERSION"); option_env!("CARGO_PKG_VERSION");'
        self.assertEqual(list(compiled(source)), [])

    def test_none_is_left(self):
        self.assertEqual(main(), 0, "each is printed above")


if __name__ == "__main__":
    unittest.main()
