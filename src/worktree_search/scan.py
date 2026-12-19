"""One request per WSL process. Return bounded snippets or stream names only."""
import json
import itertools
import os
import re
import select
import stat
import subprocess
import sys
import time

root, query, masks, limit, width, rows, depth, lines, columns, byte_limit, count_limit, names_only = json.loads(sys.stdin.buffer.readline())
os.chdir(root)
pattern = re.compile(re.escape(query), re.IGNORECASE)
cmd = ["rg", "--no-config", "--files", "--hidden", "--null", "--no-follow",
       "--threads=1", "--no-ignore-parent", "--no-ignore-dot", "--max-depth", str(depth)]
for mask in masks:
    cmd.extend(["--glob", mask])
cmd.append(".")
skipped = 0
hits = []
deadline = time.monotonic() + 30


def context(text, begin, end):
    def clip(start, stop):
        row = text[start:min(stop, start + columns)].rstrip("\r")
        return row.encode("utf-8")[:byte_limit].decode("utf-8", "ignore")

    before = []
    while begin and len(before) < lines // 2:
        start = text.rfind("\n", 0, begin - 1) + 1
        before.append(clip(start, begin - 1))
        begin = start
    result = before[::-1] + [""]
    while end < len(text) and len(result) < lines:
        start = end + 1
        end = text.find("\n", start)
        if end < 0:
            end = len(text)
        result.append(clip(start, end))
    return len(before), result


def paths(pipe):
    pending = b""
    while time.monotonic() < deadline:
        ready, _, _ = select.select([pipe, sys.stdin.buffer], [], [], 0.25)
        if sys.stdin.buffer in ready:
            raise SystemExit(1)
        if pipe in ready:
            block = os.read(pipe.fileno(), 65536)
            if not block:
                return
            parts = (pending + block).split(b"\0")
            pending = parts.pop()
            yield from parts
    raise TimeoutError()


with subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as proc:
    try:
        for raw in paths(proc.stdout):
            try:
                path = raw.decode("utf-8")
                if path.startswith("./"):
                    path = path[2:]
                if ("\\" in path or ":" in path or
                        any(p.endswith((".", " ")) or p.lower() == ".git"
                            for p in path.split("/"))):
                    skipped += 1
                    continue
                meta = os.stat(path, follow_symlinks=False)
                if not stat.S_ISREG(meta.st_mode) or meta.st_size > limit:
                    continue
                if names_only:
                    sys.stdout.buffer.write(path.encode("utf-8") + b"\0")
                    continue
                with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as stream:
                    data = stream.read(limit + 1)
                if len(data) > limit or b"\0" in data:
                    continue
                text = data.decode("utf-8-sig")
            except UnicodeError:
                continue
            except OSError:
                skipped += 1
                continue
            offset = 0
            line = 0
            while offset < len(text):
                match = pattern.search(text, offset)
                if not match:
                    break
                line += text.count("\n", offset, match.start())
                begin = text.rfind("\n", offset, match.start()) + 1
                end = text.find("\n", match.end())
                if end < 0:
                    end = len(text)
                start = max(offset, begin, match.start() - 40)
                snippet = text[start:min(start + width, end)].rstrip("\r")
                above, preview = context(text, max(offset, begin), end)
                rest = pattern.finditer(text, match.end(), end)
                count = 1 + sum(1 for _ in itertools.islice(rest, count_limit))
                hits.append([path, line, snippet, match.start() - start,
                             min(match.end() - start, len(snippet)), count, line - above, preview])
                if len(hits) > rows:
                    break
                offset = end + 1
                line += 1
            if len(hits) > rows:
                break
        else:
            if proc.wait() not in (0, 1):
                skipped += 1
    finally:
        if proc.poll() is None:
            proc.kill()
if names_only:
    sys.stdout.buffer.write(b"\0" + str(skipped).encode("ascii"))
else:
    print(json.dumps([hits, skipped], ensure_ascii=False))
