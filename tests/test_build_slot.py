"""scripts/build_slot.py: builds share one machine without overloading it.

The machine is made up: fake systemd tools, 16 GB of available memory in a fake /proc/meminfo, 64
processors, and private folders. No test waits for time to pass. A build prints "started" and then
ends when it is released, or never.
"""

import fcntl
import os
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import build_slot  # noqa: E402

DEADLINE = 60  # only reached when something is broken
DRIVER = """
import os
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import build_slot
root = Path(sys.argv[2])
build_slot.MEMINFO, build_slot.CGROUPS = root / "meminfo", root / "cgroups"
build_slot.POLL_SECONDS = 0.01
os.cpu_count = lambda: 64
sys.exit(build_slot.main(sys.argv[3:]))
"""
SYSTEMD_RUN = """#!/bin/sh
echo "$*" >> "$HOME/systemd.log"
while [ "$1" != "--" ]; do shift; done
shift
exec "$@"
"""
SYSTEMCTL = """#!/bin/sh
echo "$*" >> "$HOME/systemd.log"
case "$*" in *Result*) echo "$FAKE_RESULT" ;; esac
"""
UNTIL_RELEASED = ("sh", "-c", 'echo started; read _; echo "$0" >> "$HOME/finished"')
ENDLESS = ("sh", "-c", "echo started; exec tail -f /dev/null")


class Build:
    """One build_slot.py process and everything it printed so far."""

    def __init__(self, process):
        self.process = process
        self.seen = ""

    def expect(self, wanted):
        end = time.monotonic() + DEADLINE  # in all: a build that waits prints something every minute
        while wanted not in self.seen:
            ready, _, _ = select.select([self.process.stdout], [], [], max(0, end - time.monotonic()))
            data = os.read(self.process.stdout.fileno(), 65536) if ready else b""
            if not data:
                raise AssertionError(f"never saw {wanted!r}, only {self.seen!r}")
            self.seen += data.decode()

    def release(self):
        self.process.stdin.write(b"\n")
        self.process.stdin.flush()

    def finish(self):
        """The exit code, once every process that shares its output has ended."""
        self.seen += self.process.communicate(timeout=DEADLINE)[0].decode()
        return self.process.returncode


@unittest.skipUnless(sys.platform == "linux", "needs Linux")
class BuildSlotTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="af-slot-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for name in ("bin", "cgroups", "slots", "tmp"):
            (self.root / name).mkdir()
        for name in ("sh", "true", "tail"):
            (self.root / "bin" / name).symlink_to(shutil.which(name))
        self.tool("systemd-run", SYSTEMD_RUN)
        self.tool("systemctl", SYSTEMCTL)
        self.memory(total_gb=32)
        self.settings("cpus=12")

    def tool(self, name, text):
        (self.root / "bin" / name).write_text(text)
        (self.root / "bin" / name).chmod(0o755)

    def memory(self, total_gb, available_gb=16):
        kb = 1024 * 1024
        (self.root / "meminfo").write_text(f"MemTotal: {total_gb * kb} kB\nMemAvailable: {available_gb * kb} kB\n")

    def settings(self, *lines):
        (self.root / "build-slots.conf").write_text("\n".join(lines))

    def start(self, *arguments, **env):
        root = str(self.root)
        own = {"PATH": f"{root}/bin", "HOME": root, "TMPDIR": f"{root}/tmp"}
        own.update(XDG_CONFIG_HOME=root, BUILD_SLOTS_DIR=f"{root}/slots")
        process = subprocess.Popen(
            [sys.executable, "-c", DRIVER, str(ROOT / "scripts"), root, *arguments],
            env={**own, **env},
            cwd=root,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        self.addCleanup(process.stdout.close)
        self.addCleanup(process.stdin.close)
        self.addCleanup(process.wait)
        self.addCleanup(process.kill)
        return Build(process)

    def held(self, name, mem, **env):
        return self.start("--mem", mem, *UNTIL_RELEASED, name, **env)

    def left_behind(self):
        return [*(self.root / "slots").glob("job-*"), *(self.root / "tmp").iterdir()]

    def test_builds_run_side_by_side_until_the_memory_is_reserved(self):
        first, second = self.held("first", "6G"), self.held("second", "6G")
        first.expect("started")
        second.expect("started")
        third = self.held("third", "6G")
        third.expect("waiting: needs 6.0 GB, 2.0 GB free for builds; running: ")
        self.assertIn(" first (6.0 GB)", third.seen)
        first.release()
        third.expect("started after ")
        for build in (second, third):
            build.release()
        self.assertEqual([build.finish() for build in (first, second, third)], [0, 0, 0])
        self.assertNotIn("build_slot", first.seen + second.seen)
        self.assertEqual(self.left_behind(), [])

    def test_cpu_threads_are_reserved_too(self):
        self.held("first", "1G", CARGO_BUILD_JOBS="8").expect("started")
        self.held("second", "1G", CARGO_BUILD_JOBS="5").expect("needs 5 CPU threads, 4 free")

    def test_a_small_build_does_not_overtake_one_that_waits(self):
        first = self.held("first", "8G")
        first.expect("started")
        second = self.held("second", "13G")
        second.expect("waiting: needs 13.0 GB")
        third = self.held("third", "2G")  # would fit next to the first
        third.expect("waiting: 1 ahead in line, first ")
        for build in (first, second, third):
            build.expect("started")
            build.release()
        self.assertEqual([build.finish() for build in (first, second, third)], [0, 0, 0])
        self.assertEqual((self.root / "finished").read_text().split(), ["first", "second", "third"])

    def test_killed_builds_free_their_place(self):
        daemon = "tail -f /dev/null >/dev/null 2>&1 & echo $! started; exec tail -f /dev/null"
        running = self.start("--mem", "10G", "sh", "-c", daemon)
        running.expect("started")
        self.addCleanup(os.kill, int(running.seen.split()[0]), signal.SIGKILL)
        waiting = self.held("waiting", "14G")
        waiting.expect("waiting: needs")
        last = self.held("last", "10G")
        last.expect("1 ahead in line")
        waiting.process.kill()
        running.process.kill()
        last.expect("started")
        self.assertEqual(running.finish(), -signal.SIGKILL)  # its command ended too, or this would hang
        last.release()
        self.assertEqual(last.finish(), 0)
        self.assertEqual(self.left_behind(), [])

    def test_an_interrupted_build_stops_its_command_and_cleans_up(self):
        for number in build_slot.STOP_SIGNALS:
            with self.subTest(number):
                build = self.start(*ENDLESS)
                build.expect("started")
                build.process.send_signal(number)
                self.assertEqual(build.finish(), 128 + number)  # its command ended too, or this would hang
                self.assertIn("--user stop build-slot-1-", (self.root / "systemd.log").read_text())
                self.assertEqual(self.left_behind(), [])

    def test_exit_codes_come_back_unchanged(self):
        for script, code in (("exit 0", 0), ("exit 101", 101), ("kill -9 $$", 137)):
            self.assertEqual(self.start("sh", "-c", script).finish(), code)
        missing = self.start("no-such-command")
        self.assertEqual(missing.finish(), 127)
        self.assertIn("cannot run no-such-command: No such file or directory", missing.seen)

    def test_a_build_that_outgrows_its_limit_says_what_to_do(self):
        build = self.start("--mem", "6G", "sh", "-c", "kill -9 $$", FAKE_RESULT="oom-kill")
        self.assertEqual(build.finish(), 137)
        self.assertIn("needed more than its 6.0 GB. Try again with --mem 10G", build.seen)
        self.assertIn("--property=MemoryMax=6144M --property=MemorySwapMax=0", (self.root / "systemd.log").read_text())

    def test_the_command_gets_defaults_it_can_override_and_a_private_folder(self):
        show = 'echo "$CARGO_BUILD_JOBS $CARGO_PROFILE_DEV_DEBUG $CARGO_PROFILE_TEST_DEBUG $BUILD_SLOTS_HELD $TMPDIR"'
        build = self.start("sh", "-c", show, CARGO_PROFILE_TEST_DEBUG="1")
        self.assertEqual(build.finish(), 0)
        self.assertRegex(build.seen, rf"^4 0 1 1 {self.root}/tmp/bs-\w+\n$")

    def test_a_build_inside_a_build_does_not_wait_for_itself(self):
        self.held("outer", "14G").expect("started")
        self.assertEqual(self.start("--mem", "14G", "sh", "-c", "exit 3", BUILD_SLOTS_HELD="1").finish(), 3)

    def test_a_build_alone_on_a_small_machine_does_not_wait(self):
        self.held("patient", "15G").expect("waiting: needs 15.0 GB, 14.0 GB free for builds; starts anyway after 10 min")
        (self.root / "slots").rename(self.root / "other-slots")
        (self.root / "slots").mkdir()
        self.memory(total_gb=4, available_gb=3)
        self.held("lone", "6G").expect("starting although it needs 6.0 GB, 1.0 GB free for builds")

    def test_without_the_means_the_command_simply_runs(self):
        def runs_plainly(**env):
            build = self.start("sh", "-c", 'echo "[$CARGO_BUILD_JOBS$BUILD_SLOTS_HELD]"; exit 5', **env)
            self.assertEqual(build.finish(), 5)
            self.assertEqual(
                build.seen, "[build_slot] no systemd user session here: running without a memory limit\n[]\n"
            )

        runs_plainly(BUILD_SLOTS_DIR=f"{self.root}/meminfo/slots")
        self.tool("systemd-run", "#!/bin/sh\necho 'Failed to connect to bus' >&2\nexit 1\n")
        runs_plainly()
        (self.root / "bin/systemd-run").unlink()
        (self.root / "bin/systemctl").unlink()
        runs_plainly()

    def test_a_lock_of_an_older_tool_counts_as_a_running_build(self):
        lock = self.root / "old.lock"
        self.settings("# comment", "cpus=many", f"extra_lock=9216 3 /no/such/file {lock}")
        with lock.open("w") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            build = self.held("new", "6G")
            build.expect("needs 6.0 GB, 5.0 GB free for builds; running: a build of another tool (9.0 GB)")
            self.assertEqual(build.seen.count("ignoring this line in "), 1)
        build.expect("started")

    def test_the_shared_folder_is_read_with_care(self):
        self.addCleanup(setattr, build_slot, "CGROUPS", build_slot.CGROUPS)
        build_slot.CGROUPS = self.root / "cgroups"
        for unit in ("build-slot-1-99.scope", "other.scope"):
            (self.root / "cgroups" / unit).mkdir()
            (self.root / "cgroups" / unit / "cgroup.events").write_text("populated 1\nfrozen 0\n")
        (self.root / "cgroups/other.scope/memory.stat").write_text(f"anon {3 << 30}\nfile {9 << 30}\nshmem {1 << 30}\n")
        for number, text in enumerate(
            (
                "state=running\nmem_mb=100\ncgroup=/build-slot-1-99.scope\n",  # its owner died, its compiler did not
                "state=running\nmem_mb=6000\ncpus=x\nlabel=a=b\ncgroup=/other.scope\n",
                f"state=running\nmem_mb=100\ntmp={self.root}/tmp/bs-dead\n",
                f"state=running\nmem_mb=100\ntmp={self.root}/bin/bs-elsewhere\n",
                "",  # empty but held: waits
            )
        ):
            (self.root / f"slots/job-{number:010d}-99").write_text(text)
        (self.root / "slots/job-notes-1").touch()
        dead, elsewhere = self.root / "tmp/bs-dead", self.root / "bin/bs-elsewhere"
        dead.mkdir()
        elsewhere.mkdir()
        with unittest.mock.patch.dict(os.environ, BUILD_SLOTS_DIR=str(self.root / "slots")):
            slots = build_slot.Slots()
        with unittest.mock.patch.object(tempfile, "tempdir", str(self.root / "tmp")):
            with (self.root / "slots/job-0000000004-99").open() as held, slots.admission():
                fcntl.flock(held, fcntl.LOCK_EX)
                jobs = slots.jobs()
        self.assertEqual([(job.number, job.waiting) for job in jobs], [(0, False), (1, False), (4, True)])
        self.assertEqual((dead.exists(), elsewhere.exists()), (False, True))
        self.assertEqual(jobs[1][2:], (6000, 0, 4096, "a=b"))
        self.assertEqual((self.root / "cgroups/build-slot-1-99.scope/cgroup.kill").read_text(), "1")
        self.assertFalse((self.root / "cgroups/other.scope/cgroup.kill").exists())

    def test_the_default_reservation_follows_the_command(self):
        for command, mem_mb in (
            ("cargo clippy --workspace --all-targets --locked -- -D warnings", build_slot.NORMAL_MB),
            ("cargo +1.99.1 test --locked -p af-api", build_slot.NORMAL_MB),
            ("cargo build --locked --bin aetherflow-api", build_slot.NORMAL_MB),
            ("cargo test -p af-web-app --lib", build_slot.NORMAL_MB),
            ("cargo test -p af-web-app", build_slot.BIG_MB),
            ("cargo nextest run --workspace", build_slot.BIG_MB),
            ("cargo build -p af-api --release", build_slot.BIG_MB),
            ("bash scripts/build_wasm_frontend.sh --stage", build_slot.BIG_MB),
        ):
            with self.subTest(command):
                self.assertEqual(build_slot.estimate_mb(command.split()), mem_mb)


if __name__ == "__main__":
    unittest.main()
