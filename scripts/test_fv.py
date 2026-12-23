import contextlib
import importlib.machinery
import importlib.util
import io
import os
import socket
import subprocess
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

FV = Path(__file__).resolve().parents[1] / "skills" / "verify-ferrite" / "scripts" / "fv"
loader = importlib.machinery.SourceFileLoader("fv", str(FV))
fv = importlib.util.module_from_spec(importlib.util.spec_from_loader("fv", loader))
loader.exec_module(fv)


class SafetyTests(unittest.TestCase):
    def test_a_run_id_cannot_leave_the_temp_directory(self):
        for run_id in ("../home", "a/b", "", ".hidden", "x" * 60):
            with self.subTest(run_id=run_id), self.assertRaises(fv.Refused):
                fv.Run(run_id)

    def test_every_call_drops_the_operators_server_and_names_the_runs_store(self):
        run = fv.Run("unit")
        operator = {"FERRITE_SOCKET": "/x/api.sock", "FERRITE_THREAD_ID": "7", "FERRITE_BIN": "/x/ferrite",
                    "FERRITE_STORE": "/x/threads"}
        with patch.dict(os.environ, operator):
            env = run.env()
        self.assertFalse({"FERRITE_SOCKET", "FERRITE_THREAD_ID", "FERRITE_BIN"} & set(env))
        self.assertEqual(env["FERRITE_STORE"], str(fv.TEMP / "fv-unit" / "threads"))

    def test_a_run_has_a_home_of_its_own_and_keeps_the_toolchains(self):
        operator = {"HOME": "/home/me", "USERPROFILE": r"C:\Users\me", "CODEX_HOME": "/home/me/codex",
                    "CLAUDE_CONFIG_DIR": "/home/me/claude", "CARGO_HOME": "/opt/cargo"}
        with patch.dict(os.environ, operator):
            env = fv.Run("unit").env()
            rustup = str(Path.home() / ".rustup")
            signed_in = fv.Run("unit", operator_home=True).env()
        home = str(fv.TEMP / "fv-unit" / "home")
        self.assertEqual((env["HOME"], env["USERPROFILE"]), (home, home))
        self.assertFalse({"CODEX_HOME", "CLAUDE_CONFIG_DIR"} & set(env))
        self.assertEqual((env["CARGO_HOME"], env["RUSTUP_HOME"]), ("/opt/cargo", rustup))
        self.assertEqual((signed_in["HOME"], signed_in["CODEX_HOME"]), ("/home/me", "/home/me/codex"))

    def test_a_linked_machine_has_a_store_of_its_own_inside_the_run(self):
        run = fv.Run("unit")
        stores = {role: Path(run.env(role)["FERRITE_STORE"]) for role in fv.ROLES}
        self.assertEqual(stores["window"], stores["server"])
        machine = {stores[role] for role in fv.ROLES if role.startswith("machine_")}
        self.assertEqual(machine, {run.root / "machine" / "threads"})

    def test_the_slow_wire_holds_what_is_sent_to_its_rate(self):
        with socket.create_server(("127.0.0.1", 0)) as far:
            port = fv.free_port()
            wire = subprocess.Popen([sys.executable, str(FV.with_name("slow_link.py")),
                                     str(port), str(far.getsockname()[1]), "64"])
            try:
                deadline = time.monotonic() + 20
                while True:
                    try:
                        near = socket.create_connection(("127.0.0.1", port))
                        break
                    except OSError:
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(0.05)
                began = time.monotonic()
                near.sendall(b"x" * 64 * 1024)
                near.shutdown(socket.SHUT_WR)
                there, _ = far.accept()
                with near, there:
                    got = 0
                    while data := there.recv(65536):
                        got += len(data)
                self.assertEqual(got, 64 * 1024)
                self.assertGreater(time.monotonic() - began, 0.7)
            finally:
                wire.kill()
                wire.wait()

    def test_a_process_not_running_this_checkouts_binary_is_never_ours(self):
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"],
                                 env={**os.environ, "FERRITE_STORE": str(fv.TEMP / "fv-unit" / "threads")})
        try:
            self.assertIn("not", fv.disowned(fv.Run("unit"), "server", child.pid))
        finally:
            child.kill()
            child.wait()
        self.assertIn("not running", fv.disowned(fv.Run("unit"), "server", child.pid))

    def test_a_hung_call_to_the_app_fails_within_the_limit(self):
        # Every window command (key, type, click, shot, ...) is one such call.
        run = fv.Run("unit")
        run.repo = Path.cwd()
        hang = ("-c", "import time; time.sleep(60)")
        with patch.object(fv, "BINARY", Path(sys.executable)), patch.dict(os.environ, {"FV_TIMEOUT": "1"}):
            began = time.monotonic()
            with self.assertRaises(fv.Refused) as refused:
                run.ferrite(*hang, echo=False, keep=False)
        self.assertLess(time.monotonic() - began, 10)
        self.assertIn("import time; time.sleep(60)", str(refused.exception))
        self.assertIn("no answer within 1s", str(refused.exception))
        self.assertIn(str(run.root / "window.out"), str(refused.exception))

    def test_commands_other_than_launch_need_a_run(self):
        with patch.dict(os.environ, {}, clear=True), contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(fv.main(["doctor"]), 1)
        self.assertIn("FV_RUN is not set", err.getvalue())


if __name__ == "__main__":
    unittest.main()
