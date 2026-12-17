"""Run the shipped HAL scripts against an isolated directory and simulated services."""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path


SCRIPTS = Path(__file__).resolve().parents[1]
DRIVER = "SotFHAL.driver"
HAL_DIR = "/Library/Audio/Plug-Ins/HAL"
NAMES = (DRIVER, "sotf.driver", "sotf_hal.driver", "AutoEQ.driver")


def packaged_script(marker):
    builder = (SCRIPTS / "build-systemwide.sh").read_text()
    return builder.split(f"<< '{marker}'\n", 1)[1].split(f"\n{marker}\n", 1)[0]


class HalLifecycleTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="sotf-hal-test-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.hal = self.root / "hal"
        self.hal.mkdir()
        self.payload = self.root / DRIVER
        self.native = os.environ.get("SOTF_TEST_SIGNED_HAL")
        if self.native:
            subprocess.run(["/usr/bin/ditto", self.native, self.payload], check=True)
        else:
            exe = self.payload / "Contents/MacOS/SotFHAL"
            exe.parent.mkdir(parents=True)
            exe.write_bytes(b"fixture")
            exe.chmod(0o755)
        (self.root / "installer-common.sh").write_text("installer_step() { :; }\n")
        (self.root / "commands").touch()

    def install_script(self, name, source):
        # Redirect the fixed system destinations in a private copy of each script.
        source = source.replace('"/tmp/', f'"{self.root}/runtime/')
        source = source.replace('USER_HOME="$HOME"', f'USER_HOME="{self.root}/home"')
        for path, local in [(HAL_DIR, "hal"), ("/Library/Application Support", "support"),
                            ("/Applications", "apps"), ("/usr/local/bin", "bin")]:
            source = source.replace(path, str(self.root / local))
        source = re.sub(r"^((?:bootout_launch_agents|quit_systemwide_app|quiesce_sotf_daemon))$",
                        r"fixture_service \1", source, flags=re.M)
        for cmd in ("killall", "pgrep", "install", "ditto", "chown", "find", "xattr",
                    "codesign", "rm", "mv", "chmod", "launchctl"):
            source = re.sub(rf"(?:/usr)?/(?:s?bin)/{cmd}\b", f"fixture_{cmd}", source)
        path = self.root / name
        path.write_text(source)
        path.chmod(0o755)
        return path

    def run_script(self, path, *args, **extra):
        # BASH_ENV also applies to the helper launched by the full uninstaller.
        setup = self.root / "shell-environment"
        setup.write_text(r'''
fixture_path() { case "$1" in "$FIXTURE"/*) ;; *) exit 90 ;; esac; }
fixture_service() { echo "service $*" >> "$FIXTURE/commands"; }
fixture_killall() { fixture_service "$@"; }
fixture_pgrep() { [[ $2 = coreaudiod ]]; }
fixture_launchctl() { fixture_service "$@"; }
fixture_codesign() {
    echo "codesign $*" >> "$FIXTURE/commands"
    [[ " $* " = *" --verify "* ]] || return 1
    local bundle="${!#}"
    fixture_path "$bundle"
    if [[ -n "${NATIVE_HAL:-}" ]]; then /usr/bin/codesign "$@"
    else [[ -f "$bundle/Contents/MacOS/SotFHAL" && ! -f "$bundle/damaged" ]]; fi
}
fixture_ditto() {
    fixture_path "$1"; fixture_path "$2"
    if [[ -n "${NATIVE_HAL:-}" ]]; then /usr/bin/ditto "$@"; else /bin/cp -R "$@"; fi
}
fixture_mv() {
    fixture_path "${@: -2:1}"; fixture_path "${!#}"
    if [[ ${FAIL_PROMOTION:-} && "${@: -2:1}" = */SotFHAL.driver &&
          "${!#}" = "$FIXTURE/hal/SotFHAL.driver" ]]; then return 1; fi
    /bin/mv "$@"
}
fixture_rm() { local p; for p in "$@"; do [[ "$p" = -* ]] || fixture_path "$p"; done; /bin/rm "$@"; }
fixture_chmod() { fixture_path "${!#}"; /bin/chmod "$@"; }
fixture_install() { fixture_path "${!#}"; mkdir -p "${!#}"; }
fixture_chown() { fixture_path "${!#}"; }
fixture_find() { fixture_path "$1"; }
fixture_xattr() { fixture_path "${!#}"; }
sudo() { "$@"; }
rm() { fixture_rm "$@"; }
killall() { fixture_killall "$@"; }
pgrep() { fixture_pgrep "$@"; }
launchctl() { fixture_launchctl "$@"; }
pkgutil() { return 1; }
''')
        return subprocess.run(["/bin/bash", str(path), *args], cwd=self.root,
                              env={**os.environ, "BASH_ENV": str(setup), "FIXTURE": str(self.root),
                                   "TMPDIR": str(self.root / "tmpdir"),
                                   "NATIVE_HAL": self.native or "", **extra},
                              text=True, capture_output=True, timeout=15)

    def damage(self, bundle):
        (bundle / "damaged").touch()
        with (bundle / "Contents/MacOS/SotFHAL").open("r+b") as exe:
            exe.write(b"invalid")

    def test_uninstall_removes_owned_bundles_and_repeated_run_leaves_services_alone(self):
        cli = self.install_script("uninstall-sotf.sh", (SCRIPTS / "uninstall-sotf.sh").read_text())
        helper = SCRIPTS / "uninstall-hal.sh"
        self.install_script(helper.name, helper.read_text())
        unrelated = self.hal / "AnotherVendor.driver"
        unrelated.mkdir()
        for args in [("--hal-only",), ("--keep-logs",)]:
            with self.subTest(args=args):
                for name in NAMES:
                    (self.hal / name).mkdir(exist_ok=True)
                result = self.run_script(cli, *args)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(set(self.hal.iterdir()), {unrelated})
                (self.root / "commands").write_text("")
                self.assertEqual(self.run_script(cli, "--hal-only").returncode, 0)
                self.assertEqual((self.root / "commands").read_text(), "")

    def test_upgrade_preserves_packaged_signature_and_replaces_previous_bundle(self):
        target = self.hal / DRIVER
        target.mkdir()
        (target / "stale").touch()
        installer = self.install_script("install-hal.sh", packaged_script("INSTALL_SCRIPT"))
        result = self.run_script(installer)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertFalse((target / "stale").exists())
        self.assertEqual((target / "Contents/MacOS/SotFHAL").read_bytes(),
                         (self.payload / "Contents/MacOS/SotFHAL").read_bytes())
        commands = (self.root / "commands").read_text().splitlines()
        self.assertIn("--verify", commands[0])
        self.assertNotIn("--sign", " ".join(commands))
        if self.native:
            subprocess.run(["/usr/bin/codesign", "--verify", "--deep", "--strict", target],
                           check=True)
            def cdhash(bundle):
                # CDHash is only emitted at verbosity 4; -dvv omits it.
                info = subprocess.run(["/usr/bin/codesign", "-dvvvv", bundle], check=True,
                                      capture_output=True, text=True).stderr
                match = re.search(r"^CDHash=(\w+)$", info, re.M)
                assert match is not None, f"no CDHash in codesign output for {bundle}:\n{info}"
                return match[1]
            self.assertEqual(cdhash(self.payload), cdhash(target))

    def test_corrupt_payload_fails_before_interruption(self):
        self.damage(self.payload)
        previous = self.hal / DRIVER / "previous"
        previous.parent.mkdir()
        previous.touch()
        installer = self.install_script("install-hal.sh", packaged_script("INSTALL_SCRIPT"))
        self.assertNotEqual(self.run_script(installer).returncode, 0)
        self.assertTrue(previous.exists())
        self.assertNotIn("service ", (self.root / "commands").read_text())

    def test_failed_replacement_restores_previous_bundle(self):
        previous = self.hal / DRIVER / "previous"
        previous.parent.mkdir()
        previous.touch()
        installer = self.install_script("install-hal.sh", packaged_script("INSTALL_SCRIPT"))
        self.assertNotEqual(self.run_script(installer, FAIL_PROMOTION="yes").returncode, 0)
        self.assertTrue(previous.exists())

    def test_pkg_rejects_corrupt_payload_without_signing_or_requesting_restart(self):
        shutil.copytree(self.payload, self.hal / DRIVER)
        self.damage(self.hal / DRIVER)
        installer = self.install_script("postinstall", packaged_script("HAL_POSTINSTALL"))
        self.assertNotEqual(self.run_script(installer).returncode, 0)
        commands = (self.root / "commands").read_text()
        self.assertNotIn("--sign", commands)
        self.assertNotIn("service ", commands)
