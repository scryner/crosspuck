"""Check driver log selection without starting a CrossOver bottle."""

from pathlib import Path
import subprocess
import tempfile
import unittest


CHECK = Path(__file__).resolve().parents[1] / "smoke-check.sh"
HOOKS = "[crosspuck] hook groups installed backend=fex core_hid=true setupapi=true sdl_hooks=11\n"
ATTACH = "[crosspuck] crosspuck-driver attached pid=10 process=Steam.exe host_bridge=true bridge_connect_allowed=true\n"
HELPER = "[crosspuck] HID passthrough pid=15 process=steamwebhelper.exe\n"


class SmokeCheckTests(unittest.TestCase):
    def check_log(self, log, backend="fex"):
        with tempfile.TemporaryDirectory() as root:
            steam = Path(root) / "drive_c/Program Files (x86)/Steam"
            steam.mkdir(parents=True)
            (steam / "steam.exe").touch()
            (steam / "hid.dll").touch()
            (steam / "crosspuck-driver.log").write_text(log, encoding="utf-8")
            args = [str(CHECK), "--bottle-path", root]
            if backend:
                args.extend(["--expect-backend", backend])
            return subprocess.run(args, text=True, capture_output=True)

    def test_checks_main_process_and_engine(self):
        self.assertEqual(self.check_log(HOOKS + ATTACH + HELPER).returncode, 0)
        self.assertEqual(self.check_log(HOOKS + HELPER).returncode, 1)
        self.assertEqual(self.check_log(HOOKS + ATTACH, "minhook").returncode, 1)
        self.assertEqual(self.check_log(HOOKS + ATTACH, "unknown").returncode, 2)

    def test_failure_supersedes_success_and_recovery_starts_fresh(self):
        log = HOOKS + ATTACH + "[crosspuck] lazy bridge connect ok\n"
        log += "[crosspuck] hook install failed: changed thunk\n"
        self.assertEqual(self.check_log(log).returncode, 1)
        log += HOOKS.replace("fex", "minhook") + ATTACH
        result = self.check_log(log, "minhook")
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("WARN log marker missing: host bridge", result.stdout)
        self.assertEqual(self.check_log(log).returncode, 1)

    def test_win32_only_warns_and_legacy_logs_remain_usable(self):
        result = self.check_log(HOOKS.replace("sdl_hooks=11", "sdl_hooks=0") + ATTACH)
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("WARN SDL HID hooks unavailable", result.stdout)
        self.assertEqual(self.check_log(ATTACH, backend=None).returncode, 0)


if __name__ == "__main__":
    unittest.main()
