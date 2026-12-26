"""One confirmed Project operation. Running as the distribution's default user."""
import contextlib
import ctypes
import errno
import json
import os
import select
import stat
import sys
import tempfile

DIRECTORY = os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY
removed = 0


def check(condition):
    if not condition:
        raise ValueError("Unsafe or changed WSL file or directory")


def valid(name):
    check(name and name not in (".", "..") and name.lower() != ".git")
    check(not name.endswith((".", " ")) and not any(c in name for c in '/\\:*?"<>|'))
    check(not any(ord(c) < 32 for c in name))
    name.encode("utf-8")


def mount(fd):
    # st_dev alone does not detect a bind mount on the same filesystem.
    with open(f"/proc/self/fdinfo/{fd}", encoding="ascii") as stream:
        return next(line for line in stream if line.startswith("mnt_id:"))


def child(parent, name, volume):
    fd = os.open(name, DIRECTORY, dir_fd=parent)
    check(mount(fd) == volume)
    return fd


def parent_of(root, path, volume):
    parts = path.split("/")
    fd = root
    for name in parts[:-1]:
        valid(name)
        fd = child(fd, name, volume)
    valid(parts[-1])
    return fd, parts[-1]


def info(parent, name):
    valid(name)
    result = os.stat(name, dir_fd=parent, follow_symlinks=False)
    check(stat.S_ISREG(result.st_mode) or stat.S_ISDIR(result.st_mode))
    return result


def revision(value):
    return value.st_ino, value.st_dev, value.st_mode, value.st_mtime_ns, value.st_size


def check_removal(parent, name, entry):
    # A writable sticky directory can still forbid removing the selected
    # folder. Check before descending, while its contents are still intact.
    directory = os.fstat(parent)
    if directory.st_mode & stat.S_ISVTX and os.geteuid() not in (directory.st_uid, entry.st_uid):
        raise PermissionError(errno.EPERM, os.strerror(errno.EPERM), name)
    if not os.access(".", os.W_OK | os.X_OK, dir_fd=parent):
        raise PermissionError(errno.EACCES, os.strerror(errno.EACCES), name)


def visit(parent, name, volume, mode, dest=None, target=None):
    global removed
    if mode != "delete" and select.select([sys.stdin], [], [], 0)[0]:
        raise InterruptedError("Cancelled")
    before = info(parent, name)
    if mode in ("verify", "delete"):
        check_removal(parent, name, before)
    if stat.S_ISDIR(before.st_mode):
        folder = child(parent, name, volume)
        try:
            check(os.path.samestat(before, os.fstat(folder)))
            out = None
            if mode == "copy":
                os.mkdir(target, 0o700, dir_fd=dest)
                out = child(dest, target, volume)
            with os.scandir(folder) as entries:
                for entry in entries:
                    visit(folder, entry.name, volume, mode, out, entry.name)
            if out is not None:
                os.fchmod(out, before.st_mode & 0o777)
                os.close(out)
        finally:
            os.close(folder)
        if mode == "delete":
            check(os.path.samestat(before, info(parent, name)))
            os.rmdir(name, dir_fd=parent)
            removed += 1
            return
    elif mode == "copy":
        source = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=parent)
        with os.fdopen(source, "rb") as reader:
            check(revision(before) == revision(os.fstat(source)) and mount(source) == volume)
            flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
            output = os.open(target, flags, 0o600, dir_fd=dest)
            with os.fdopen(output, "wb") as writer:
                while block := reader.read(65536):
                    if select.select([sys.stdin], [], [], 0)[0]:
                        raise InterruptedError("Cancelled")
                    writer.write(block)
                os.fchmod(output, before.st_mode & 0o777)
    elif mode == "delete":
        check(revision(before) == revision(info(parent, name)))
        os.unlink(name, dir_fd=parent)
        removed += 1
        return
    check(revision(before) == revision(info(parent, name)))


def run():
    action, root, source, target, folder, size, modified = json.loads(sys.stdin.readline())
    check(os.geteuid() != 0 and root.startswith("/") and root != "/")
    fd = os.open("/", DIRECTORY)
    for part in root[1:].split("/"):
        valid(part)
        fd = os.open(part, DIRECTORY, dir_fd=fd)
    volume = mount(fd)
    parent, name = parent_of(fd, source, volume)
    before = info(parent, name)
    check(stat.S_ISDIR(before.st_mode) == folder and (folder or size == before.st_size))
    # The WSL redirector rounds to a 100 ns FILETIME tick. Linux checks
    # below compare the inode and exact nanosecond timestamp throughout.
    check(modified is None or abs(before.st_mtime_ns - 100 * modified) < 100)
    with contextlib.ExitStack() as stack:
        if action == "copy":
            check(target and not target.startswith(source + "/"))
            dest, new_name = parent_of(fd, target, volume)
            place = stack.enter_context(tempfile.TemporaryDirectory(
                prefix=".plico-copy-", dir=f"/proc/self/fd/{dest}"))
            staging = os.open(place, DIRECTORY)
            visit(parent, name, volume, "copy", staging, "item")
        else:
            check(action == "delete" and target is None)
            visit(parent, name, volume, "verify")
        print("ready", flush=True)
        check(sys.stdin.readline().strip() == "apply")
        check(revision(before) == revision(info(parent, name)))
        if action == "copy":
            # RENAME_NOREPLACE rejects even a target created during the copy.
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.renameat2(staging, b"item", dest, os.fsencode(new_name), 1) != 0:
                error = ctypes.get_errno()
                raise OSError(error, os.strerror(error), new_name)
        else:
            visit(parent, name, volume, "delete")
    print("done", flush=True)


try:
    run()
except Exception as error:
    print(("partial:" if removed else "") + str(error)[:1024], flush=True)
    sys.exit(1)
