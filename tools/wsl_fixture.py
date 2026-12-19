"""Build a private Plico WSL fixture and keep it alive until the host closes stdin."""

import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-C", str(repo), *args], stdin=subprocess.DEVNULL
    )


def init(repo, bare=False):
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main", "--template=", *(["--bare"] if bare else []))
    for key, value in (
        ("core.autocrlf", "false"),
        ("core.filemode", "false"),
        ("core.fsmonitor", "false"),
        ("core.untrackedCache", "false"),
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
    ):
        git(repo, "config", "--local", key, value)


def populate(base):
    repo = base / "repo"
    init(repo)
    init(base / "origin.git", bare=True)
    git(repo, "remote", "add", "origin", "../origin.git")

    def item(i):
        return repo / f"src/pkg{i // 64:03d}/item{i % 64:03d}.txt"

    def append(i, line):
        with item(i).open("a", encoding="utf-8") as out:
            out.write(line + "\n")

    for i in range(4096):
        if i % 64 == 0:
            item(i).parent.mkdir(parents=True)
        item(i).write_text(
            "".join(
                f"module {i:04d}, row {j:03d}, reference {i * 72421 + j * 3851:09d}\n"
                for j in range(32)
            ),
            encoding="utf-8",
        )
    git(repo, "add", "src")
    git(repo, "commit", "-qm", "Initial files")
    for n in range(120):
        paths = [(n * 31 + 463 * j) % 4096 for j in range(8)]
        for i in paths:
            append(i, f"revision {n}")
        git(repo, "add", *(str(item(i).relative_to(repo)) for i in paths))
        git(repo, "commit", "-qm", f"Update set {n}")
    git(repo, "push", "-q", "-u", "origin", "main")
    git(repo, "gc", "--quiet")
    for i in range(12):
        append(i * 64, "new staged line")
    git(repo, "add", "src")
    for i in range(12, 48):
        append(i * 64, "new unstaged line")
    for i in range(48, 60):
        item(i * 64).unlink()
    for i in range(16):
        item(i * 64).with_name("new.txt").write_text("untracked\n", encoding="utf-8")

    status = git(repo, "status", "--porcelain=v1", "-z", "-uall")
    if (
        git(repo, "ls-files", "-z").count(b"\0") != 4096
        or git(repo, "rev-list", "--count", "HEAD").strip() != b"121"
        or status.count(b"\0") != 76
    ):
        raise RuntimeError("Unexpected synthetic repository contents")

    other = base / "中文 repo"
    init(other)
    path = other / "路径 space/文件[1].txt"
    path.parent.mkdir()
    path.write_text("before\n", encoding="utf-8")
    git(other, "add", ".")
    git(other, "commit", "-qm", "Unicode fixture")
    path.write_text("after\n", encoding="utf-8")
    git(other, "worktree", "add", "-q", "--detach", str(base / "linked tree"), "HEAD")

    # Force a real Git read to wait without polling, hooks or executable config.
    blocked = base / "blocked"
    init(blocked)
    (blocked / ".git/config").unlink()
    os.mkfifo(blocked / ".git/config")
    oid = subprocess.check_output(
        ["git", "-C", str(other), "hash-object", "-w", "--stdin"],
        input=b"x" * (8 * 1024 * 1024 + 1),
    )
    (base / "large-oid").write_bytes(oid)
    filtered = base / "filtered"
    init(filtered)
    git(filtered, "config", "filter.fixture.clean", "false")


def populate_observation(base):
    repo = base / "观察 main"
    init(repo)
    init(base / "tracking.git", bare=True)
    git(repo, "remote", "add", "origin", "../tracking.git")
    git(repo, "config", "push.default", "current")
    init(base / "unborn")

    def commit(value):
        (repo / "冲突 file.txt").write_text(value + "\n", encoding="utf-8")
        git(repo, "add", ".")
        git(repo, "commit", "-qm", value)

    commit("base")
    git(repo, "checkout", "-qb", "topic")
    commit("theirs")
    git(repo, "push", "-q", "origin", "topic:main")
    git(repo, "checkout", "-q", "main")
    commit("ours")
    git(repo, "branch", "--set-upstream-to=origin/main", "main")
    # Pre-create this branch so changing HEAD later won't change the set of refs.
    git(repo, "branch", "same-oid")

    def conflict(name, start, *command):
        linked = base / ("中文 " + name)
        git(repo, "worktree", "add", "-q", "-b", name, str(linked), start)
        try:
            git(linked, *command)
        except subprocess.CalledProcessError as error:
            if error.returncode == 1 and git(linked, "ls-files", "--unmerged"):
                return
            raise
        raise RuntimeError(f"Expected {name} conflict")

    conflict("merge-test", "main", "merge", "--no-edit", "topic")
    conflict("rebase-test", "topic", "rebase", "--merge", "main")
    parent = base / "parent"
    init(parent)
    child = "模块 path"
    url = (base / "tracking.git").as_uri()
    git(parent, "clone", "--quiet", "--depth=1", url, child)
    git(parent, "config", "--file", ".gitmodules", "submodule.child.path", child)
    git(parent, "config", "--file", ".gitmodules", "submodule.child.url", url)
    oid = git(parent / child, "rev-parse", "HEAD").decode().strip()
    git(parent, "add", ".gitmodules")
    git(parent, "update-index", "--add", "--cacheinfo", "160000", oid, child)
    git(parent, "commit", "-qm", "tracked child")
    (parent / "stale" / ".git").mkdir(parents=True)
    # Only the fixture process mutates Git state. Keep control files outside all roots.
    control = base / "observe"
    control.mkdir()
    (control / "ready").write_text(str(base), encoding="utf-8")


def advance_observation(base):
    control = base / "observe"
    while not select.select([sys.stdin], [], [], 0.05)[0]:
        if (control / "advance").exists():
            git(base / "观察 main", "checkout", "-q", "same-oid")
            git(base / "unborn", "symbolic-ref", "HEAD", "refs/heads/renamed")
            merge = base / "中文 merge-test"
            (merge / "冲突 file.txt").write_text("resolved\n", encoding="utf-8")
            git(merge, "add", "--", "冲突 file.txt")
            git(base / "中文 rebase-test", "rebase", "--abort")
            (control / "advanced").touch()
            break


if __name__ == "__main__":
    # On WSL relay termination, finish the context manager on EOF instead of
    # letting SIGHUP interrupt cleanup. Only this process owns the directory.
    signal.signal(signal.SIGHUP, signal.SIG_IGN)
    with tempfile.TemporaryDirectory(prefix="plico-live-", dir="/tmp") as root:
        os.environ.update(
            HOME=root,
            GIT_CONFIG_NOSYSTEM="1",
            GIT_CONFIG_GLOBAL="/dev/null",
            GIT_TERMINAL_PROMPT="0",
            GIT_OPTIONAL_LOCKS="0",
            GIT_ALLOW_PROTOCOL="file",
            GIT_AUTHOR_NAME="Test",
            GIT_AUTHOR_EMAIL="test@example.invalid",
            GIT_COMMITTER_NAME="Test",
            GIT_COMMITTER_EMAIL="test@example.invalid",
        )
        populate(Path(root))
        no_trust = sys.argv[1:] == ["--no-trust"]
        if no_trust:
            populate_observation(Path(root))
        print(root, flush=True)
        if no_trust:
            advance_observation(Path(root))
        sys.stdin.buffer.read(1)
