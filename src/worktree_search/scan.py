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

root, query, flags, masks, limit, width, rows, depth, lines, columns, byte_limit, count_limit, names_only, filtered = json.loads(sys.stdin.buffer.readline())
root_fd = os.open(root, os.O_DIRECTORY | os.O_NOFOLLOW)
os.fchdir(root_fd)
os.close(root_fd)
case, words, regex, definitions = flags
expression = query if regex else re.escape(query)
if words:
    expression = r"\b(?:" + expression + r")\b"
pattern = re.compile(expression, 0 if case else re.IGNORECASE)
cmd = ["rg", "--no-config", "--files", "--hidden", "--null", "--no-follow",
       "--threads=1", "--no-ignore-parent", "--no-ignore-dot", "--max-depth", str(depth)]
for mask in masks:
    # The two built-in pruned names are ASCII case-insensitive on Windows.
    cmd.extend(["--iglob" if mask in ("!.git", "!node_modules/") else "--glob", mask])
cmd.append(".")
skipped = 0
hits = []
counting = names_only == "count"
counted = 0
deadline = time.monotonic() + (8 if counting else 30)


def contains_symbol(text):
    # Keep in sync with definitions::contains_symbol. Python's \w excludes
    # combining marks and connector punctuation, unlike the host regex.
    import unicodedata

    def part(c):
        return (c.isalnum() or c in "_$\u200c\u200d" or
                not c.isascii() and unicodedata.category(c) in ("Mn", "Mc", "Me", "Pc"))

    for found in pattern.finditer(text):
        start, end = found.span()
        if (not start or not part(text[start - 1])) and (end == len(text) or not part(text[end])):
            return True
    return False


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


def candidates(pipe):
    names = paths(pipe)
    if not filtered:
        yield from names
        return
    while batch := list(itertools.islice(names, 512)):
        block = b"\0".join(path.removeprefix(b"./") for path in batch)
        sys.stdout.buffer.write(len(block).to_bytes(4, "little") + block)
        sys.stdout.buffer.flush()
        answers = sys.stdin.buffer.read(len(batch))
        if len(answers) != len(batch):
            raise SystemExit(1)
        yield from itertools.compress(batch, answers)


with subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as proc:
    try:
        for raw in candidates(proc.stdout):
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
                if not stat.S_ISREG(meta.st_mode):
                    continue
                if meta.st_size > limit:
                    skipped += int(definitions)
                    continue
                if names_only:
                    if counting:
                        if counted >= 250_000:
                            skipped += 1
                            break
                        counted += 1
                    sys.stdout.buffer.write(path.encode("utf-8") + b"\0")
                    continue
                with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW), "rb") as stream:
                    data = stream.read(limit + 1)
                if len(data) > limit or b"\0" in data:
                    skipped += int(definitions)
                    continue
                text = data.decode("utf-8-sig")
            except UnicodeError:
                skipped += int(definitions)
                continue
            except OSError:
                skipped += 1
                continue
            if definitions:
                if contains_symbol(text):
                    hits.append(path)
                    if len(hits) > rows:
                        break
                continue
            offset = 0
            line = 0
            while offset < len(text):
                # Regex anchors must be relative to a line, like the host scanner.
                if regex:
                    begin = offset
                    end = text.find("\n", begin)
                    if end < 0:
                        end = len(text)
                    matches = pattern.finditer(text[begin:end].rstrip("\r"))
                    match = next(matches, None)
                    if not match:
                        offset = end + 1
                        line += 1
                        continue
                    first, last = begin + match.start(), begin + match.end()
                else:
                    match = pattern.search(text, offset)
                    if not match:
                        break
                    first, last = match.span()
                    line += text.count("\n", offset, first)
                    begin = text.rfind("\n", offset, first) + 1
                    end = text.find("\n", last)
                    if end < 0:
                        end = len(text)
                    matches = pattern.finditer(text, last, end)
                start = max(begin, first - 40)
                snippet = text[start:min(start + width, end)].rstrip("\r")
                above, preview = context(text, begin, end)
                count = 1 + sum(1 for _ in itertools.islice(matches, count_limit))
                hits.append([path, line, snippet, first - start,
                             min(last - start, len(snippet)), count, line - above, preview])
                if len(hits) > rows:
                    break
                offset = end + 1
                line += 1
            if len(hits) > rows:
                break
        else:
            if proc.wait() not in (0, 1):
                skipped += 1
    except TimeoutError:
        if not counting:
            raise
        skipped += 1
    finally:
        if proc.poll() is None:
            proc.kill()
if filtered:
    sys.stdout.buffer.write(bytes(4))
if names_only:
    sys.stdout.buffer.write(b"\0" + str(skipped).encode("ascii"))
else:
    print(json.dumps([hits, skipped], ensure_ascii=False))
