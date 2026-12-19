"""Private stdio bridge. Started by wsl.rs with isolated Python and a clean environment."""
import json
import os
import selectors
import shutil
import signal
import struct
import subprocess
import sys

# wsl.exe can hang up before the kernel delivers EOF. Let the selector tear
# down the separate Git process group even in that case.
signal.signal(signal.SIGHUP, signal.SIG_IGN)
git = shutil.which("git")
if not git or not os.geteuid():
    sys.exit(1)

os.environ.update(
    GIT_NO_LAZY_FETCH="1",
    GIT_ALLOW_PROTOCOL="",
    GIT_OPTIONAL_LOCKS="0",
    GIT_TERMINAL_PROMPT="0",
    GIT_CONFIG_NOSYSTEM="1",
    GIT_CONFIG_GLOBAL="/dev/null",
)
output = sys.stdout.buffer
source = sys.stdin.buffer


def frame(kind, value, data=b""):
    output.write(struct.pack("<Bi", kind, value))
    output.write(data)
    output.flush()


def run(root, args):
    # No shell. Never change the bridge cwd or let Git inherit the transport.
    if not os.path.exists(os.path.join(root, ".git")):
        reason = b"WSL Git working tree root is unavailable"
        frame(2, len(reason), reason)
        frame(0, 128)
        return
    # Git can invoke a clean/process filter even during status. Do not start
    # a Linux filter merely because a project was opened on Windows.
    if args[0] in ("status", "--no-literal-pathspecs", "diff"):
        check = ["config", "--name-only", "--get-regexp", r"^filter\..*\.(clean|process)$"]
        if execute(root, check, check_only=True) != 1:
            reason = b"Cannot safely read WSL worktree with external or unreadable Git filters"
            frame(2, len(reason), reason)
            frame(0, 128)
            return
    execute(root, args)


def execute(root, args, check_only=False):
    argv = [git, "--no-pager", "--literal-pathspecs", "-c", "core.fsmonitor=false",
            "-c", "core.hooksPath=/dev/null", "-c", "log.showSignature=false",
            "-C", root, *args]
    with selectors.DefaultSelector() as sel:
        sel.register(source, selectors.EVENT_READ, 0)
        child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, start_new_session=True)
        try:
            sel.register(child.stdout, selectors.EVENT_READ, 1)
            sel.register(child.stderr, selectors.EVENT_READ, 2)
            remaining = [0, 8 * 1024 * 1024, 65536]
            truncated = False
            while len(sel.get_map()) > 1 or child.poll() is None:
                for key, _ in sel.select(None if len(sel.get_map()) > 1 else 0.005):
                    stream = key.data
                    if not stream:
                        # No pipelining: EOF or another request means abandon this one.
                        sys.exit(1)
                    data = os.read(key.fd, 32768)
                    if not data:
                        sel.unregister(key.fd)
                        continue
                    if check_only:
                        continue
                    if stream == 1 and args[0] == "rev-list":
                        # HEAD membership is consumed as a stream on the host.
                        frame(1, len(data), data)
                        continue
                    if stream == 1 and len(data) > remaining[1]:
                        frame(3, 0)
                        sys.exit(1)
                    if stream == 2 and len(data) > remaining[2]:
                        truncated = True
                    data = data[:remaining[stream]]
                    if data:
                        remaining[stream] -= len(data)
                        frame(stream, len(data), data)
        finally:
            if child.returncode is None:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                child.wait()
            child.stdout.close()
            child.stderr.close()
        if check_only:
            return child.returncode
        if truncated:
            frame(4, 0)
        frame(0, child.returncode)


output.write(b"PWS1" + struct.pack("<II", os.geteuid(), os.getpid()))
output.flush()
while True:
    line = source.readline(262145)
    if not line or len(line) > 262144 or not line.endswith(b"\n"):
        break
    run(*json.loads(line))
