"""A single WSL scope-tree expansion. Return ignore files and direct entries only."""
import json
import os
import stat
import sys

root, directory, max_rule, max_entries = json.loads(sys.stdin.buffer.readline())
flags = os.O_DIRECTORY | os.O_NOFOLLOW
fd = os.open(root, flags)


def too_large():
    print("null")
    sys.exit(0)


def rule(parent, name):
    try:
        file = os.open(name, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW, dir_fd=parent)
    except (FileNotFoundError, IsADirectoryError):
        return None
    except OSError:
        if stat.S_ISLNK(os.stat(name, dir_fd=parent, follow_symlinks=False).st_mode):
            return None
        raise
    if not stat.S_ISREG(os.fstat(file).st_mode):
        os.close(file)
        return None
    with os.fdopen(file, "rb") as stream:
        raw = stream.read(max_rule + 1)
    if len(raw) > max_rule:
        too_large()
    return raw.decode("utf-8")


info = None
try:
    git = os.open(".git", flags, dir_fd=fd)
    parent = os.open("info", flags, dir_fd=git)
except (FileNotFoundError, NotADirectoryError):
    pass
else:
    info = rule(parent, "exclude")
rules = [rule(fd, ".gitignore")]
size = len((rules[0] or "").encode("utf-8"))
for part in directory.split("/") if directory else ():
    child = os.open(part, flags, dir_fd=fd)
    os.close(fd)
    fd = child
    rules.append(rule(fd, ".gitignore"))
    size += len((rules[-1] or "").encode("utf-8"))
    if size > 1024 * 1024:
        too_large()

entries = []
with os.scandir(fd) as listing:
    for entry in listing:
        try:
            entry.name.encode("utf-8")
            folder = entry.is_dir(follow_symlinks=False)
            if folder or entry.is_file(follow_symlinks=False):
                entries.append((entry.name, folder))
        except (OSError, UnicodeError):
            continue
        if len(entries) > max_entries:
            too_large()
print(json.dumps([info, rules, entries], ensure_ascii=False))
