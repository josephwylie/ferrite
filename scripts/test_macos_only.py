import unittest

from macos_only import left_out


class LeftOutTests(unittest.TestCase):
    """Whether a Windows build leaves out the one line that says `OLD`."""

    def left_out(self, source, path="crates/core/src/lib.rs", **others):
        files = {path: source, **{f"crates/core/{name.replace('__', '/')}.rs": text for name, text in others.items()}}
        lines = [number for number, line in enumerate(source.splitlines(), 1) if "OLD" in line]
        self.assertEqual(len(lines), 1)
        return lines[0] in left_out(path, files.get)

    def test_code_a_windows_build_leaves_out(self):
        for source in [
            "#[cfg(unix)]\nfn hold() {\n    OLD();\n}\n",
            "#[cfg(target_os = \"macos\")]\nfn hold<A, B>(a: A, b: B) {\n    OLD();\n}\n",
            "#[cfg(not(windows))]\n#[inline]\nfn hold() {\n    if a { b() }\n    OLD();\n}\n",
            "#[cfg(all(test, unix))]\nmod tests {\n    fn a() {}\n    fn b() { OLD(); }\n}\n",
            "#[cfg(any(target_os = \"macos\", test))]\nfn hold() {\n    OLD();\n}\n",
            "#![cfg(unix)]\nfn hold() {}\nfn OLD() {}\n",
            "fn hold() {\n    #[cfg(unix)]\n    let mode = if a { 1 } else {\n        OLD\n    };\n}\n",
            "struct Hold {\n    #[cfg(unix)]\n    mode:\n        OLD,\n}\n",
            # The rest of a block that asks which platform it runs on.
            "#[test]\nfn holds() {\n    if cfg!(windows) {\n        return;\n    }\n    OLD();\n}\n",
            "#[cfg_attr(windows, ignore)]\n#[test]\nfn holds() {\n    OLD();\n}\n",
            # A choice between platforms: its `else` names none.
            "cfg_if! {\n    if #[cfg(windows)] {\n        a();\n    } else {\n        OLD();\n    }\n}\n",
            "cfg_select! {\n    windows => { a() }\n    _ => {\n        OLD()\n    }\n}\n",
            # The gate itself, whichever platform it names: code moves in or out of the macOS build.
            "#[cfg(unix)] // OLD\nfn hold() {}\n",
        ]:
            with self.subTest(source=source):
                self.assertTrue(self.left_out(source))

    def test_an_item_that_goes_on_after_its_first_brace_or_comma(self):
        for item in [
            "if a {\n        b();\n    } else {\n        OLD();\n    }",
            "fn it() -> A<{ 1 }> {\n        OLD()\n    }",
            "for E { a } in all {\n        OLD(a);\n    }",
            "if let E { a } = b {\n        OLD(a);\n    }",
            "unsafe { a() }\n        .OLD();",
            "make::<A, B>()\n        .OLD();",
            "default fn it() where A: B, C: D {\n        OLD()\n    }",
        ]:
            with self.subTest(item=item):
                self.assertTrue(self.left_out(f"fn hold() {{\n    #[cfg(target_os = \"macos\")]\n    {item}\n}}\n"))
        for arm in ["E::A { .. }", "E::A { a } if a", "E::A { .. } | E::B { .. }"]:
            with self.subTest(arm=arm):
                self.assertTrue(self.left_out(
                    f"fn hold() {{\n    match e {{\n        #[cfg(target_os = \"macos\")]\n        {arm} => {{\n            OLD();\n        }}\n        _ => {{}}\n    }}\n}}\n"))
        for value in ["|a, b| {\n            OLD(a, b)\n        }", "make::<A, B>(\n            OLD\n        )"]:
            with self.subTest(value=value):
                self.assertTrue(self.left_out(
                    f"fn hold() {{\n    Hold {{\n        #[cfg(target_os = \"macos\")]\n        mode: {value},\n    }}\n}}\n"))

    def test_each_way_to_write_a_cfg(self):
        for source in [
            "fn hold() {\n    if cfg![target_os = \"macos\"] {\n        OLD();\n    }\n}\n",
            "fn hold() {\n    if cfg!{target_os = \"macos\"} {\n        OLD();\n    }\n}\n",
            "fn hold() {\n    if cfg ! (target_os = \"macos\") {\n        OLD();\n    }\n}\n",
            "# [cfg(target_os = \"macos\")]\nfn hold() {\n    OLD();\n}\n",
            "# ! [ cfg (target_os = \"macos\")]\nfn OLD() {}\n",
            "#[cfg(target_os = \"macos\")]\n# [inline]\nfn hold() {\n    OLD();\n}\n",
            "cfg_if![\n    if #[cfg(windows)] {\n        a();\n    } else {\n        OLD();\n    }\n];\n",
        ]:
            with self.subTest(source=source):
                self.assertTrue(self.left_out(source))

    def test_a_brace_or_a_gate_in_a_c_string_is_text(self):
        gated = "#[cfg(target_os = \"macos\")]\nfn hold() {\n    say(%s);\n    OLD();\n}\n"
        for source in [
            gated % 'c"}"',
            gated % 'cr#""}"#',
            "const KIND: &CStr = c\"v@:{CGPoint=dd}\";\n" + gated % "" + "const NONE: &str = \"\";\n",
        ]:
            with self.subTest(source=source):
                self.assertTrue(self.left_out(source))

    def test_an_attribute_above_a_gate_is_the_gated_item_s(self):
        gate = "#[cfg(target_os = \"macos\")]\n"
        for source in [
            "#[OLD]\n" + gate + "fn hold() {}\n",
            "#[derive(\n    OLD,\n)]\n#[repr(C)] // ]\n/// Held.\n" + gate + "struct Hold;\n",
            "fn hold() {\n    a[0];\n    # [OLD]\n    " + gate + "    b();\n}\n",
        ]:
            with self.subTest(source=source):
                self.assertTrue(self.left_out(source))
        for source in ["#![OLD]\n" + gate + "fn hold() {}\n", "#[OLD]\nfn next() {}\n" + gate + "fn hold() {}\n",
                       "fn hold() {\n    [OLD]\n    " + gate + "    b();\n}\n"]:
            with self.subTest(source=source):
                self.assertFalse(self.left_out(source))

    def test_code_a_windows_build_has(self):
        for source in [
            "fn hold() {\n    OLD();\n}\n",
            "#[cfg(unix)]\nfn hold() {}\n\nfn next() {\n    OLD();\n}\n",
            "#[cfg(unix)]\nuse std::os::unix::fs::{A, B};\nuse OLD;\n",
            "struct Hold {\n    #[cfg(unix)]\n    mode: u32,\n    name: OLD,\n}\n",
            "#[cfg(windows)]\nfn hold() {\n    OLD();\n}\n",
            "#[cfg(not(unix))]\nfn hold() {\n    OLD();\n}\n",
            "#[cfg(any(windows, target_os = \"macos\"))]\nfn hold() {\n    OLD();\n}\n",
            "#[cfg(target_os = \"linux\")]\nfn hold() {\n    OLD();\n}\n",
            "#[cfg(test)]\nmod tests {\n    fn b() { OLD(); }\n}\n",
            "cfg_if! {\n    if #[cfg(test)] {\n        a();\n    } else {\n        OLD();\n    }\n}\n",
            # Neither a comment nor a string is a gate, and their braces close nothing.
            "// #[cfg(unix)]\nfn hold() {\n    OLD();\n}\n",
            "#[cfg(unix)]\nfn hold() { say(\"{\"); }\nfn next() {\n    OLD();\n}\n",
            "fn other() {\n    if cfg!(windows) { a() }\n}\nfn hold() {\n    OLD();\n}\n",
        ]:
            with self.subTest(source=source):
                self.assertFalse(self.left_out(source))

    def test_a_file_under_a_gated_module(self):
        above = {"src__lib": "mod link;\n", "src__link": "#[cfg(unix)]\nmod unix;\nmod shared;\n"}
        self.assertTrue(self.left_out("fn OLD() {}\n", "crates/core/src/link/unix.rs", **above))
        self.assertTrue(self.left_out("fn OLD() {}\n", "crates/core/src/link/unix/mod.rs", **above))
        self.assertTrue(self.left_out("fn OLD() {}\n", "crates/core/src/link/unix/socket.rs", src__link__unix="mod socket;\n", **above))
        self.assertFalse(self.left_out("fn OLD() {}\n", "crates/core/src/link/shared.rs", **above))
        self.assertTrue(self.left_out("fn OLD() {}\n", "crates/core/tests/it/support.rs", tests__it__main="#[cfg(unix)]\nmod support;\n"))

    def test_a_file_that_is_not_there_has_no_lines(self):
        self.assertEqual(left_out("crates/core/src/lib.rs", {}.get), set())


if __name__ == "__main__":
    unittest.main()
