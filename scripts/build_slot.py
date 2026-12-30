#!/usr/bin/env python3
"""Run a heavy build or test as soon as this machine has room for it.

    scripts/build_slot.py cargo test -p af-api --locked
    scripts/build_slot.py --mem 3G bash my-steps.sh

Builds that start at the same time, in any checkout, share the machine: each reserves memory and
CPU threads, starts when they fit next to the builds that already run, and otherwise waits its turn
in order. A build that outgrows its reservation is stopped before it can hurt another program.
Without a systemd user session the command simply runs. See docs/testing.md, "Sharing One Machine".
"""

import argparse
import contextlib
import ctypes
import fcntl
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Dict, Iterator, List, NamedTuple, NoReturn, Optional, Sequence, TextIO, Tuple

MEMINFO = Path("/proc/meminfo")
CGROUPS = Path("/sys/fs/cgroup")
POLL_SECONDS = 1.0
REPORT_SECONDS = 60.0
ALONE_SECONDS = 600.0  # how long to wait for memory that no build is going to give back
OWN_UNIT = re.compile(r"build-slot-\d+-\d+\.scope")
STOP_SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)

# Measured peaks with BUILD_ENV and four jobs, plus some room. See estimate_mb().
NORMAL_MB, BIG_MB = 4608, 8192
CPUS = 4
# Debug information costs memory and disk, and only a debugger needs all of it.
BUILD_ENV = {"CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_PROFILE_TEST_DEBUG": "0"}


def say(text: str) -> None:
    print(f"[build_slot] {text}", file=sys.stderr, flush=True)


def gb(mb: float) -> str:
    return f"{max(mb, 0) / 1024:.1f} GB"


def estimate_mb(command: Sequence[str]) -> int:
    """Memory to reserve when the caller does not say. Anything unclear, such as a script, is big."""
    if Path(command[0]).name != "cargo" or "--release" in command:
        return BIG_MB
    if "check" in command or "clippy" in command:
        return NORMAL_MB
    if "af-web-app" in command and "test" not in command:
        return BIG_MB  # a plain build of the application needs up to 4.3 GB
    return NORMAL_MB if {"-p", "--package", "--bin"} & set(command) else BIG_MB


class Job(NamedTuple):
    """A build in line or running, as its file in the shared folder describes it."""

    number: int
    waiting: bool
    mem_mb: int
    cpus: int
    used_mb: int
    label: str


class Settings(NamedTuple):
    margin_mb: int
    cpus: int
    extra_locks: List[Tuple[Job, List[Path]]]


def read_settings() -> Settings:
    """The optional file with settings for this machine, which other projects' scripts read too."""
    path = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config") / "build-slots.conf"
    numbers = {"margin_mb": 2048, "cpus": os.cpu_count() or 1}
    locks = []
    for line in path.read_text(encoding="utf-8").splitlines() if path.exists() else ():
        key, _, value = line.partition("=")
        try:
            if key in numbers:
                numbers[key] = int(value)
            elif key == "extra_lock":
                mem_mb, cpus, *paths = value.split()
                job = Job(0, False, int(mem_mb), int(cpus), 0, "a build of another tool")
                locks.append((job, [Path(each).expanduser() for each in paths]))
        except ValueError:
            say(f"ignoring this line in {path}: {line}")
    return Settings(numbers["margin_mb"], numbers["cpus"], locks)


def is_locked(path: Path) -> bool:
    with contextlib.suppress(FileNotFoundError), path.open("rb") as file:
        try:
            fcntl.flock(file, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
    return False


def meminfo_mb(field: str) -> int:
    match = re.search(rf"^{field}:\s+(\d+) kB", MEMINFO.read_text(encoding="ascii"), re.MULTILINE)
    return int(match[1]) // 1024 if match else 0


def cgroup_values(cgroup: str, name: str) -> Dict[str, int]:
    """A file such as memory.stat of a build's cgroup; empty when the cgroup is gone or unknown."""
    try:
        words = (CGROUPS / cgroup.lstrip("/") / name).read_text(encoding="ascii").split() if cgroup else []
    except OSError:
        return {}
    return {key: int(value) for key, value in zip(words[::2], words[1::2])}


class Slots:
    """The shared folder. Its format is an agreement with other projects: see docs/testing.md."""

    def __init__(self) -> None:
        self.folder = Path(os.environ.get("BUILD_SLOTS_DIR") or Path(os.environ["XDG_RUNTIME_DIR"]) / "build-slots")
        self.folder.mkdir(mode=0o700, exist_ok=True)
        (self.folder / "admit.lock").touch()
        self.leftovers: List[Path] = []

    @contextlib.contextmanager
    def admission(self) -> Iterator[None]:
        """Hold this to look at or change job files: for milliseconds, never while waiting."""
        with (self.folder / "admit.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            yield
        while self.leftovers:
            shutil.rmtree(self.leftovers.pop(), ignore_errors=True)

    def jobs(self) -> List[Job]:
        """All builds, oldest first, after clearing what dead ones left. Needs admission()."""
        found = []
        for path in sorted(self.folder.glob(f"job-{'[0-9]' * 10}-*")):
            fields = dict(line.split("=", 1) for line in path.read_text(errors="replace").splitlines() if "=" in line)
            cgroup = fields.get("cgroup", "")
            if not is_locked(path):  # its owner is dead, and nobody waits for what it started
                if not cgroup_values(cgroup, "cgroup.events").get("populated"):
                    path.unlink()
                    tmp = Path(fields.get("tmp", ""))
                    if tmp.name.startswith("bs-") and tmp.parent == Path(tempfile.gettempdir()):
                        self.leftovers.append(tmp)
                    continue
                if OWN_UNIT.fullmatch(Path(cgroup).name):
                    with contextlib.suppress(OSError):  # it may have ended just now
                        (CGROUPS / cgroup.lstrip("/") / "cgroup.kill").write_text("1", encoding="ascii")
            memory = cgroup_values(cgroup, "memory.stat")
            mem_mb, cpus = (int(fields[key]) if fields.get(key, "").isdigit() else 0 for key in ("mem_mb", "cpus"))
            used_mb = (memory.get("anon", 0) + memory.get("shmem", 0)) >> 20
            waiting = fields.get("state") != "running"
            found.append(Job(int(path.name.split("-")[1]), waiting, mem_mb, cpus, used_mb, fields.get("label", path.name)))
        return found


class Ticket:
    """This process's own place in line. The file lock ends with the process, however it ends."""

    def __init__(self, slots: Slots, mem_mb: int, cpus: int, label: str) -> None:
        self.slots, self.mem_mb, self.cpus = slots, mem_mb, cpus
        self.fields: Dict[str, object] = {"mem_mb": mem_mb, "cpus": cpus, "pid": os.getpid(), "label": label}
        self.file: Optional[TextIO] = None

    def join_line(self) -> None:
        """Needs admission()."""
        self.number = max((job.number for job in self.slots.jobs()), default=0) + 1
        self.path = self.slots.folder / f"job-{self.number:010d}-{os.getpid()}"
        # Not inherited by the build: a daemon it starts would keep the place for ever.
        self.file = self.path.open("w", encoding="utf-8")
        fcntl.flock(self.file, fcntl.LOCK_EX)
        self.write(state="waiting", since=int(time.time()))

    def write(self, **fields: object) -> None:
        """Needs admission()."""
        self.fields.update(fields)
        self.file.seek(0)
        self.file.write("".join(f"{key}={value}\n" for key, value in self.fields.items()))
        self.file.truncate()
        self.file.flush()

    def close(self) -> None:
        if self.file:
            with self.slots.admission():
                self.path.unlink()
                self.file.close()

    def obstacle(self, settings: Settings) -> Tuple[str, bool]:
        """What keeps this build from starting now, if anything, and whether it is the only build. Needs admission()."""
        jobs = self.slots.jobs()
        ahead = [job for job in jobs if job.waiting and job.number < self.number]
        running = [job for job in jobs if not job.waiting]
        running += [job for job, paths in settings.extra_locks if any(map(is_locked, paths))]
        beside = "; running: " + ", ".join(f"{job.label} ({gb(job.mem_mb)})" for job in running) if running else ""
        free_cpus = settings.cpus - sum(job.cpus for job in running)
        free_mb = meminfo_mb("MemAvailable") - settings.margin_mb
        free_mb -= sum(max(0, job.mem_mb - job.used_mb) for job in running)
        reason = ""
        if ahead:
            reason = f"{len(ahead)} ahead in line, first {ahead[0].label}{beside}"
        elif running and self.cpus > free_cpus:
            reason = f"needs {self.cpus} CPU threads, {max(free_cpus, 0)} free{beside}"
        elif self.mem_mb > free_mb:
            reason = f"needs {gb(self.mem_mb)}, {gb(free_mb)} free for builds{beside}"
        return reason, not ahead and not running

    def wait_for_turn(self) -> None:
        settings = read_settings()
        self.cpus = min(self.cpus, settings.cpus)
        started = alone_since = time.monotonic()
        reported = None
        while True:
            now = time.monotonic()
            with self.slots.admission():
                if not self.file:
                    self.join_line()
                reason, alone = self.obstacle(settings)
                if not alone:
                    alone_since = now
                elif reason and (
                    now - alone_since >= ALONE_SECONDS or self.mem_mb > meminfo_mb("MemTotal") - settings.margin_mb
                ):
                    # No build will end and make room. If memory runs out, the kernel stops this one first.
                    say(f"starting although it {reason}: no other build is running")
                    reason = ""
                if not reason:
                    self.write(state="running", since=int(time.time()), cpus=self.cpus)
                    break
            if reported is None or now - reported >= REPORT_SECONDS:
                reported = now
                say(f"waiting: {reason}" + (f"; starts anyway after {ALONE_SECONDS / 60:.0f} min" if alone else ""))
            time.sleep(POLL_SECONDS)
        if reported is not None:
            say(f"started after {now - started:.0f} s")


class Stopped(Exception):
    """This process was asked to end."""


def on_stop_signals(action: object) -> None:
    for each in STOP_SIGNALS:
        if signal.getsignal(each) != signal.SIG_IGN:  # nohup stays nohup
            signal.signal(each, action)


def stop(number: int, _frame: object) -> NoReturn:
    on_stop_signals(signal.SIG_IGN)  # what follows is a short cleanup
    raise Stopped(number)


def give_way() -> None:
    """In the child, before the build: end with this process, and be the first to be stopped."""
    ctypes.CDLL(None).prctl(1, signal.SIGTERM)  # PR_SET_PDEATHSIG
    os.nice(10)
    Path("/proc/self/oom_score_adj").write_text("1000", encoding="ascii")


def systemctl(*arguments: str) -> str:
    return subprocess.run(["systemctl", "--user", *arguments], capture_output=True, text=True, check=False).stdout.strip()


def scope(mem_mb: int, *options: str) -> List[str]:
    """Start of a command line that runs the rest in a systemd unit of its own, with limits."""
    limits = (f"MemoryMax={mem_mb}M", "MemorySwapMax=0", "CPUWeight=20", "TimeoutStopSec=10")
    return ["systemd-run", "--user", "--scope", "--quiet", *options, *(f"--property={each}" for each in limits), "--"]


def run_in_scope(ticket: Ticket, command: Sequence[str], env: Dict[str, str]) -> int:
    unit = f"build-slot-{ticket.number}-{os.getpid()}.scope"
    options = (f"--unit={unit}", f"--description={ticket.fields['label']}")
    cgroup = ""
    try:
        build = subprocess.Popen([*scope(ticket.mem_mb, *options), *command], env=env, preexec_fn=give_way)
        while build.poll() is None and not cgroup.endswith(unit):  # until systemd has moved it there
            with contextlib.suppress(OSError):
                cgroup = Path(f"/proc/{build.pid}/cgroup").read_text(encoding="utf-8").strip().rpartition("::")[2]
            time.sleep(0.02)
        if cgroup.endswith(unit):  # not when the command ended first: then it is the caller's own
            with ticket.slots.admission():
                ticket.write(cgroup=cgroup)
        code = build.wait()
        if code and systemctl("show", "--property=Result", "--value", unit) == "oom-kill":
            more = ticket.mem_mb * 3 // 2 // 1024 + 1
            say(f"stopped: it needed more than its {gb(ticket.mem_mb)}. Try again with --mem {more}G")
            systemctl("reset-failed", unit)
        return 128 - code if code < 0 else code
    finally:
        systemctl("stop", unit)  # whatever it started ends with it


def can_use_scopes() -> bool:
    with contextlib.suppress(OSError):
        return subprocess.run([*scope(64), "true"], capture_output=True, check=False).returncode == 0
    return False


def run_plainly(command: Sequence[str]) -> NoReturn:
    try:
        os.execvp(command[0], list(command))
    except OSError as error:
        say(f"cannot run {command[0]}: {error.strerror}")
        sys.exit(127 if isinstance(error, FileNotFoundError) else 126)


def main(arguments: Optional[Sequence[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--mem", metavar="SIZE", help="memory to reserve, which is also the limit: 6G or 1500M")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="the command, run in this folder")
    options = parser.parse_args(arguments)
    command = options.command[1:] if options.command[:1] == ["--"] else options.command
    size = re.fullmatch(r"(\d+)([MG])", options.mem or f"{estimate_mb(command or ['?'])}M")
    if not command or not size:
        parser.error("give a command, and a size such as 6G or 1500M after --mem")

    if "BUILD_SLOTS_HELD" in os.environ or not shutil.which(command[0]):
        run_plainly(command)  # part of a build that has its place, or an error to report
    os.environ.setdefault("XDG_RUNTIME_DIR", f"/run/user/{os.getuid()}")  # missing in cron and some SSH sessions
    slots = None
    with contextlib.suppress(OSError):
        slots = Slots()
    if not slots or not can_use_scopes():
        say("no systemd user session here: running without a memory limit")
        run_plainly(command)

    jobs = os.environ.get("CARGO_BUILD_JOBS", "")
    label = " ".join(f"{'/'.join(Path.cwd().parts[-2:])}: {shlex.join(command)}".split())[:120]
    ticket = Ticket(slots, int(size[1]) * (1024 if size[2] == "G" else 1), int(jobs) if jobs.isdigit() else CPUS, label)
    tmp = None
    try:
        on_stop_signals(stop)
        ticket.wait_for_turn()
        tmp = tempfile.mkdtemp(prefix="bs-")
        with slots.admission():
            ticket.write(tmp=tmp)
        own = {"CARGO_BUILD_JOBS": str(ticket.cpus), "TMPDIR": tmp, "BUILD_SLOTS_HELD": "1"}
        return run_in_scope(ticket, command, {**BUILD_ENV, **os.environ, **own})
    except Stopped as stopped:
        return 128 + int(stopped.args[0])
    finally:
        on_stop_signals(signal.SIG_IGN)
        if tmp:
            shutil.rmtree(tmp, ignore_errors=True)
        ticket.close()


if __name__ == "__main__":
    sys.exit(main())
