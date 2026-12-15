#!/usr/bin/env python3
"""Exercise the real installer UI in a private PTY with stubbed system tools."""

import errno
import fcntl
import os
import pty
import re
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
BINARY = Path(
    os.environ.get(
        "HYPE_INSTALL_BINARY",
        Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target"))
        / "debug/hype-install",
    )
)
ROWS, COLUMNS = 27, 100
TERMINAL_TOKEN = re.compile(r"\x1b\[([0-?]*)([ -/]*)([@-~])|([\s\S])")


def screen_text(output):
    """Apply the cursor moves and clears emitted by the installer."""
    screen = [[" "] * COLUMNS for _ in range(ROWS)]
    row = column = 0
    for parameters, _, command, character in TERMINAL_TOKEN.findall(output):
        if command == "H":
            positions = parameters.split(";")
            row = int(positions[0] or 1) - 1
            column = int(positions[1] or 1) - 1 if len(positions) > 1 else 0
        elif (command == "J" and parameters == "2") or (
            command in {"h", "l"} and parameters == "?1049"
        ):
            screen = [[" "] * COLUMNS for _ in range(ROWS)]
            row = column = 0
        elif character == "\r":
            column = 0
        elif character == "\n":
            row = min(row + 1, ROWS - 1)
        elif character and character.isprintable() and row < ROWS and column < COLUMNS:
            screen[row][column] = character
            column += 1
    return "\n".join("".join(line).rstrip() for line in screen)


@unittest.skipIf(os.geteuid() == 0, "the installer must run as a regular user")
class InstallerTuiTests(unittest.TestCase):
    def setUp(self):
        if not BINARY.is_file():
            self.fail(
                "Build the installer first with cargo build --locked -p hype-install"
            )
        temporary = tempfile.TemporaryDirectory(prefix="hype-niri-tui-test-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.home = self.root / "home"
        self.calls = self.root / "calls"
        self.bin = self.root / "bin"
        for directory in [self.home, self.bin, self.root / "runtime"]:
            directory.mkdir()
        self.tool("pacman", "exit 0")
        self.tool("curl", 'printf "preflight\\n" >> "$HYPE_TEST_CALLS"')
        self.tool(
            "git",
            """printf 'git %s\\n' "$*" >> "$HYPE_TEST_CALLS"
[[ $1 != -C ]] || exit 0
destination=${@: -1}
/usr/bin/mkdir -p -- "$destination/.git"
/usr/bin/mkdir -p -- "$destination/packages"
/usr/bin/ln -s -- "$HYPE_TEST_SOURCE/packages/extras.txt" "$destination/packages/extras.txt"
""",
        )
        self.tool(
            "cargo",
            """printf 'cargo %s\\n' "$*" >> "$HYPE_TEST_CALLS"
[[ $1 != -vV ]] || { printf 'host: test-host\\n'; exit 0; }
while (($#)); do
    case $1 in
        --target) host=$2; shift ;;
        --target-dir) target=$2; shift ;;
    esac
    shift
done
/usr/bin/mkdir -p -- "$target/$host/release"
/usr/bin/cp -- "$HYPE_TEST_BINARY" "$target/$host/release/hype-install"
""",
        )
        self.tool(
            "sudo",
            """printf 'Native package confirmation: '
IFS= read -r answer
printf 'sudo %s [%s]\\n' "$*" "$answer" >> "$HYPE_TEST_CALLS"
exit 78
""",
        )
        self.output = bytearray()

    def tool(self, name, body):
        path = self.bin / name
        path.write_text("#!/usr/bin/bash\nset -euo pipefail\n" + body + "\n")
        path.chmod(0o700)

    def register_cli(self):
        result = subprocess.run(
            [BINARY, "--setup-cli"],
            env=os.environ
            | {"HOME": str(self.home), "XDG_RUNTIME_DIR": str(self.root / "runtime")},
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            check=False,
            timeout=5,
        )
        return result, self.home / "bin/hype"

    def start(self, *arguments, executable=BINARY, source=REPO):
        self.master, slave = pty.openpty()
        self.addCleanup(self.close_master)
        self.addCleanup(os.close, slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLUMNS, 0, 0))
        original = termios.tcgetattr(slave)

        def attach():
            os.setsid()
            fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

        environment = os.environ | {
            "HOME": str(self.home),
            "PATH": str(self.bin),
            "TERM": "xterm-256color",
            "NO_COLOR": "1",
            "XDG_RUNTIME_DIR": str(self.root / "runtime"),
            "XDG_CONFIG_HOME": str(self.home / ".config"),
            "TMPDIR": str(self.root),
            "HYPE_NIRI_BOOTSTRAP_SOURCE": "checkout",
            "HYPE_TEST_CALLS": str(self.calls),
            "HYPE_TEST_SOURCE": str(REPO),
            "HYPE_TEST_BINARY": str(BINARY),
        }
        process = subprocess.Popen(
            [executable, *(["--source", source] if source else []), *arguments],
            cwd=self.root,
            env=environment,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=attach,  # noqa: PLW1509
            pass_fds=(slave,),
        )

        def cleanup():
            if process.poll() is None:
                process.kill()
                process.wait()

        self.addCleanup(cleanup)
        return process, slave, original

    def close_master(self):
        if self.master is not None:
            os.close(self.master)
            self.master = None

    def send(self, keys):
        os.write(self.master, keys)

    def expect(self, text, *alternatives):
        texts = (text, *alternatives)
        deadline = time.monotonic() + 12
        screen = screen_text(self.output.decode(errors="ignore"))
        while not any(text in screen for text in texts) and time.monotonic() < deadline:
            if select.select([self.master], [], [], 0.1)[0]:
                try:
                    self.output.extend(os.read(self.master, 65536))
                except OSError as cause:
                    if cause.errno != errno.EIO:
                        raise
                    break
                screen = screen_text(self.output.decode(errors="ignore"))
        found = [text for text in texts if text in screen]
        self.assertTrue(found, f"{texts} not in:\n{screen}")
        return found[0]

    def test_update_fetches_source_and_restores_saved_extras(self):
        saved = self.home / ".config/hype-niri/optional-groups"
        saved.parent.mkdir(parents=True)
        saved.write_text("browser-firefox\ndocker\nretired-group\n")
        result, launcher = self.register_cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        process, slave, original = self.start(
            "update", executable=launcher, source=None
        )
        self.expect("Update packages and Hype Niri")
        self.send(b"\x1b[B\r")
        self.expect("2 of")
        self.expect("● Firefox")
        self.expect("● Docker")
        self.send(b"\r")
        self.expect("Review update")
        self.send(b"\x1b")
        self.expect("Space Select")
        self.send(b"q")
        self.expect("Update packages only")
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 0)
        self.assertEqual(termios.tcgetattr(slave), original)
        self.assertIn("git clone --depth 1 --branch main", self.calls.read_text())
        self.assertNotIn("preflight", self.calls.read_text())
        self.assertIn("cargo build --release --locked", self.calls.read_text())
        self.assertTrue((self.home / "hype-niri/source/.git").is_dir())
        self.assertFalse(list(self.home.glob("hype-niri/.source.*")))

    def test_install_command_starts_the_fresh_install_checklist(self):
        result, launcher = self.register_cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        result, _ = self.register_cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        checkout = self.home / "hype-niri/source"
        (checkout / ".git").mkdir(parents=True)
        (checkout / "packages").mkdir()
        (checkout / "packages/extras.txt").symlink_to(REPO / "packages/extras.txt")
        process, _, _ = self.start("install", executable=launcher, source=None)
        self.expect("● Firefox")
        self.send(b"\r")
        self.expect("Review install")
        self.send(b"\x1b")
        self.expect("Space Select")
        self.send(b"q")
        self.expect("Install Hype Niri")
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 0)
        self.assertIn(f"git -C {checkout} pull --ff-only", self.calls.read_text())
        self.assertIn("cargo build --release --locked", self.calls.read_text())
        self.assertEqual(launcher.resolve(), self.home / "hype-niri/hype-install")

    def test_registration_preserves_an_existing_hype_command(self):
        launcher = self.home / "bin/hype"
        launcher.parent.mkdir(parents=True)
        launcher.write_text("another command\n")
        result, _ = self.register_cli()
        self.assertEqual(result.returncode, 1)
        self.assertIn("Another command already uses", result.stderr)
        self.assertEqual(launcher.read_text(), "another command\n")

    def test_registration_keeps_legacy_launcher_working(self):
        legacy = self.home / ".local/bin/hype"
        old_binary = self.home / ".local/share/hype-niri/hype-install"
        legacy.parent.mkdir(parents=True)
        legacy.symlink_to(old_binary)
        result, launcher = self.register_cli()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(legacy.resolve(), launcher.resolve())

    def test_sigterm_restores_terminal_mode(self):
        process, slave, original = self.start()
        self.expect("Install Hype Niri")
        process.send_signal(signal.SIGTERM)
        self.assertEqual(process.wait(timeout=5), 1)
        self.assertEqual(termios.tcgetattr(slave), original)

    def test_terminal_disconnect_exits(self):
        process, _, _ = self.start()
        self.expect("Install Hype Niri")
        self.close_master()
        self.assertEqual(process.wait(timeout=5), 1)

    def decline_mirror_refresh(self):
        prompt = self.expect("Refresh Arch mirrors", "Keep the Arch mirrors")
        self.send(b"n" if prompt == "Refresh Arch mirrors" else b"y")

    def privileged_calls(self):
        return [
            call for call in self.calls.read_text().splitlines() if call != "sudo -n -v"
        ]

    def test_sudo_password_popup_keeps_package_output_in_the_window(self):
        self.tool(
            "sudo",
            """ticket="${HYPE_TEST_CALLS%/*}/sudo-ticket"
case "$*" in
    "-n -v")
        [[ -e $ticket ]] || exit 1 ;;
    "-S -p [hype-niri password] -v")
        printf 'Place your finger on the reader\\n'
        /usr/bin/sleep 1
        for attempt in 1 2 3; do
            printf '[hype-niri password]' >&2
            IFS= read -r password || exit 1
            if [[ $password == secret ]]; then
                /usr/bin/touch -- "$ticket"
                exit 0
            fi
            printf 'Sorry, try again.\\n' >&2
            printf 'attempt\\n' >> "${HYPE_TEST_CALLS%/*}/attempts"
        done
        exit 1 ;;
    *)
        [[ -e $ticket ]] || exit 1
        printf 'sudo %s\\n' "$*" >> "$HYPE_TEST_CALLS"
        printf 'pacman output line\\n'
        exit 78 ;;
esac
""",
        )
        process, slave, original = self.start()
        self.expect("Install Hype Niri")
        self.send(b"\r")
        self.expect("Space Select")
        self.send(b"n\r")
        self.expect("Review install")
        self.assertFalse(self.calls.exists())
        self.send(b"\r")
        self.expect("Place your finger on the reader")
        self.expect("sudo needs your password.")
        self.send(b"wrong\r")
        self.expect("Sorry, try again.")
        self.send(b"secret\r")
        self.decline_mirror_refresh()
        self.expect("pacman output line")
        self.expect("Install failed")
        self.assertNotEqual(termios.tcgetattr(slave), original)
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 1)
        self.assertEqual(termios.tcgetattr(slave), original)
        screen = self.output.decode(errors="ignore")
        self.assertNotIn("secret", screen)
        self.assertNotIn("wrong", screen)
        self.assertIn(
            "sudo -n pacman -Sy --needed --noconfirm archlinux-keyring",
            self.calls.read_text(),
        )
        self.assertEqual((self.root / "attempts").read_text(), "attempt\n")

    def test_system_update_runs_pacman_and_yay_without_desktop_checkout(self):
        self.tool("sudo", 'printf "sudo %s\\n" "$*" >> "$HYPE_TEST_CALLS"')
        self.tool("yay", 'printf "yay %s\\n" "$*" >> "$HYPE_TEST_CALLS"')
        process, _, _ = self.start("update", source=None)
        self.expect("Update packages only")
        self.send(b"\r")
        self.expect("Review package update")
        self.assertFalse(self.calls.exists())
        self.expect("Starts by itself in 5s")
        start = time.monotonic()
        self.expect("Package update complete")
        self.assertGreaterEqual(time.monotonic() - start, 4.5)
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 0)
        self.assertEqual(self.calls.read_text().splitlines().count("sudo -n -v"), 1)
        self.assertEqual(
            self.privileged_calls(),
            [
                "sudo -n pacman -Sy --needed --noconfirm archlinux-keyring",
                "sudo -n pacman -Syu --noconfirm",
                "yay -Y --cleanafter --save",
                (
                    "yay -Syu --sudoflags -n --aur --noconfirm --answerclean None"
                    " --answerdiff None --answeredit None"
                ),
            ],
        )

    def test_flow_update_skips_sudo_and_requires_installed_hype_flow(self):
        process, _, _ = self.start("update", source=None)
        self.expect("Update Hype Flow only")
        self.send(b"\x1b[A\r")
        self.expect("Review Hype Flow update")
        self.send(b"\r")
        self.expect("Hype Flow is not installed")
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 1)
        self.assertFalse(self.calls.exists())

    def test_flow_update_builds_without_asking_for_sudo(self):
        flow = self.home / ".local/bin/hype-flow"
        flow.parent.mkdir(parents=True)
        flow.touch()
        self.tool(
            "sudo",
            'printf "sudo %s\\n" "$*" >> "$HYPE_TEST_CALLS"\n[[ $* != "-n -v" ]]',
        )
        for name in ["env", "niri"]:
            self.tool(name, f'printf "{name} %s\\n" "$*" >> "$HYPE_TEST_CALLS"')
        process, _, _ = self.start("update", source=None)
        self.expect("Update Hype Flow only")
        self.send(b"\x1b[A\r")
        self.expect("Review Hype Flow update")
        self.send(b"\r")
        found = self.expect(
            "Hype Flow update complete",
            "Hype Flow update failed",
            "sudo needs your password",
        )
        self.assertEqual(found, "Hype Flow update complete")
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 0)
        calls = self.calls.read_text()
        self.assertIn("/tools/install.sh", calls)
        self.assertNotIn("sudo", calls)

    def hold_install_lock(self):
        lock = os.open(
            self.root / "runtime/hype-niri-install.lock", os.O_CREAT | os.O_RDWR, 0o600
        )
        self.addCleanup(os.close, lock)
        fcntl.flock(lock, fcntl.LOCK_EX)

    def test_running_installation_stops_before_the_menu(self):
        self.hold_install_lock()
        process, _, _ = self.start()
        self.expect("Another Hype Niri installation is already running")
        self.assertEqual(process.wait(timeout=5), 1)
        self.assertNotIn("Install Hype Niri", self.output.decode(errors="ignore"))

    def test_running_installation_stops_plain_update_before_its_first_question(self):
        self.hold_install_lock()
        process, _, _ = self.start("update", "--plain", source=None)
        self.expect("Another Hype Niri installation is already running")
        self.assertEqual(process.wait(timeout=5), 1)
        self.assertNotIn("Also refresh", self.output.decode(errors="ignore"))

    def test_plain_package_update_defaults_to_yes(self):
        self.tool("sudo", 'printf "sudo %s\\n" "$*" >> "$HYPE_TEST_CALLS"')
        self.tool("yay", 'printf "yay %s\\n" "$*" >> "$HYPE_TEST_CALLS"')
        process, _, _ = self.start("update", "--plain", source=None)
        self.expect("Also refresh Hype Niri desktop files?")
        self.send(b"n\r")
        self.expect("Start the system package update? [Y/n] (Yes in 5s)")
        self.assertFalse(self.calls.exists())
        self.expect("Package update complete")
        self.assertEqual(process.wait(timeout=5), 0)
        self.assertIn("sudo pacman -Syu", self.calls.read_text())

    def test_first_install_bootstraps_missing_yay_as_regular_user(self):
        self.tool("sudo", 'printf "sudo %s\\n" "$*" >> "$HYPE_TEST_CALLS"')
        self.tool(
            "git",
            """printf 'git %s\\n' "$*" >> "$HYPE_TEST_CALLS"
/usr/bin/mkdir -- "${@: -1}"
""",
        )
        self.tool(
            "env",
            """[[ $1 == --chdir && -d $2 ]]
shift 2
printf '%s (uid %s)\\n' "$*" "$EUID" >> "$HYPE_TEST_CALLS"
/usr/bin/cp "$PATH/yay-stub" "$PATH/yay"
""",
        )
        self.tool("yay-stub", 'printf "yay %s\\n" "$*" >> "$HYPE_TEST_CALLS"\nexit 15')
        process, _, _ = self.start("install")
        self.expect("Continue to review")
        self.assertTrue((self.home / "bin/hype").is_file())
        self.send(b"n\r")
        self.expect("Start installation")
        self.send(b"\r")
        self.decline_mirror_refresh()
        self.expect("Install failed")
        self.send(b"q")
        self.assertEqual(process.wait(timeout=5), 1)
        calls = self.privileged_calls()
        self.assertEqual(calls[-6], "sudo -n pacman -Syu --noconfirm")
        self.assertEqual(
            calls[-5], "sudo -n pacman -S --needed --noconfirm git base-devel"
        )
        self.assertIn("https://aur.archlinux.org/yay-bin.git", calls[-4])
        self.assertEqual(
            calls[-3], f"makepkg -si --needed --noconfirm (uid {os.geteuid()})"
        )
        self.assertEqual(calls[-2], "yay -Y --cleanafter --save")
        self.assertEqual(
            calls[-1],
            "yay -Syu --sudoflags -n --aur --noconfirm --answerclean None"
            " --answerdiff None --answeredit None",
        )
        self.assertFalse(list(self.root.glob("hype-niri-yay-*")))


if __name__ == "__main__":
    unittest.main(verbosity=2)
