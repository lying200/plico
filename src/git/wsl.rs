//! One lazy, serialized connection to the default non-root WSL user.
//! Only explicit review reads reach here. See docs/REBASED-REFERENCE.md.
use super::{Cancel, OUTPUT_LIMIT, Result};
use crate::process_tree::ProcessTree;
use std::{
    collections::HashSet,
    ffi::OsStr,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(30);
const IDLE: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(5);
const OVERFLOW: &str = "Git output exceeds the 8 MiB limit; choose a smaller scope";
const TIMED_OUT: &str = "Git timed out after 30 seconds";
const AGENT: &str = include_str!("wsl_bridge.py");

// Do not use canonicalize or a case-folded recent-project key. Both can
// collapse distinct Linux roots. Restrict conversion to unambiguous UNC.
pub(crate) fn location(path: &Path) -> Option<(String, String)> {
    let unc = path.to_str()?.replace('/', "\\");
    let mut rest = unc.strip_prefix(r"\\")?;
    if rest.get(..6)?.eq_ignore_ascii_case("?\\UNC\\") {
        rest = &rest[6..];
    }
    let (server, tail) = rest.split_once('\\')?;
    if !server.eq_ignore_ascii_case("wsl.localhost") && !server.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    let (distro, root) = tail.split_once('\\')?;
    let root = root.trim_end_matches('\\');
    if distro.is_empty()
        || distro.starts_with(['-', '.'])
        || distro.ends_with('.')
        || !distro
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        || root.split('\\').any(|s| {
            s.is_empty()
                || s.ends_with(['.', ' '])
                || s.contains([':', '\0'])
                || s.chars().any(char::is_control)
        })
    {
        return None;
    }
    Some((
        distro.to_ascii_lowercase(),
        format!("/{}", root.replace('\\', "/")),
    ))
}

// A Linux path can replace only the tail of this request's UNC. Never
// interpret a returned slash, drive or share as a Windows authority.
pub(crate) fn unc_path(repo: &Path, value: &str) -> Result<PathBuf> {
    let mut root = repo
        .ancestors()
        .last()
        .ok_or("Missing WSL share")?
        .to_owned();
    for part in value
        .strip_prefix('/')
        .ok_or("Expected absolute WSL path")?
        .split('/')
    {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            || part.chars().any(char::is_control)
        {
            return Err("Unsafe WSL Git path".into());
        }
        root.push(part);
    }
    Ok(root)
}

fn request(root: &str, args: &[&OsStr]) -> Option<Vec<u8>> {
    let mut paths = false;
    let mut argv = Vec::new();
    for arg in args {
        let value = arg.to_str()?;
        if value.contains('\0') {
            return None;
        }
        if paths {
            let path = value.strip_prefix(":(icase,literal)").unwrap_or(value);
            if path.starts_with(['/', '\\'])
                || path.contains(':')
                || path.split(['/', '\\']).any(|part| part == "..")
            {
                return None;
            }
            argv.push(value.replace('\\', "/"));
        } else {
            if value.starts_with("--output") || matches!(value, "--ext-diff" | "--textconv") {
                return None;
            }
            paths = value == "--";
            argv.push(value.to_owned());
        }
    }
    // Keep even accidental use of the review API away from mutating commands.
    match argv
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [
            "blame",
            "--line-porcelain",
            "--no-textconv",
            "--encoding=UTF-8",
            "-L",
            range,
            "--",
            path,
        ] if range.split_once(',').is_some_and(|(a, b)| {
            a == b && a.bytes().all(|c| c.is_ascii_digit()) && a.parse::<u32>().is_ok_and(|n| n > 0)
        }) && !path.contains(':')
            && path.split('/').all(|p| !matches!(p, "" | "." | "..")) => {}
        ["status", "--porcelain=v1", ..]
        | ["--no-literal-pathspecs", "status", "--porcelain=v1", ..]
        | ["diff" | "diff-tree", ..]
            if paths => {}
        [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ]
        | ["-c", "log.mailmap=false", "log", "--date-order", ..]
        | [
            "for-each-ref",
            _,
            "refs/heads",
            "refs/remotes",
            "refs/tags",
            "refs/replace",
        ]
        | ["remote"]
        | [
            "rev-parse",
            "--git-dir" | "--is-shallow-repository" | "--absolute-git-dir" | "--show-toplevel",
        ]
        | ["rev-parse", "--path-format=absolute", "--git-common-dir"]
        | [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "shallow",
        ]
        | ["@operation-markers"]
        | ["config", "--null", "--list", "--includes"]
        | [
            "config",
            "--null",
            "--path",
            "--default",
            "",
            "--get",
            "core.excludesfile",
        ]
        | [
            "config",
            "--no-includes",
            "--null",
            "--list",
            "--file",
            ".gitmodules",
        ]
        | ["ls-files", "--stage", "-z", "--", ..]
        | ["ls-files", "--unmerged", "-z"]
        | ["rev-parse", "--verify" | "--revs-only", "HEAD"]
        | ["rev-parse", "--verify", "--quiet", "HEAD"]
        | ["symbolic-ref", "--quiet", "HEAD"]
        | ["--literal-pathspecs", "ls-files" | "ls-tree", ..]
        | ["cat-file", "blob", _] => {}
        ["rev-list", "--count", range, "--"]
            if range
                .split_once("..")
                .is_some_and(|(a, b)| super::is_oid(a) && super::is_oid(b)) => {}
        [
            "branch",
            "--all",
            "--no-color",
            "--no-column",
            "--contains",
            id,
            "--format=%(HEAD)%00%(refname)%00%(symref)",
        ]
        | [
            "show",
            "--no-patch",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%an <%ae>%x00%aI%x00%cn <%ce>%x00%cI%x00%B",
            id,
            "--",
        ]
        | ["rev-list", id, "--"]
            if super::is_oid(id) => {}
        _ => return None,
    }
    let mut bytes = serde_json::to_vec(&(root, argv)).ok()?;
    bytes.push(b'\n');
    (bytes.len() <= 262144).then_some(bytes)
}

#[derive(Default)]
pub(crate) struct Reply {
    pub code: i32,
    pub stdout: Vec<u8>,
    stderr: Vec<u8>,
    included: Option<HashSet<String>>,
}

impl Reply {
    pub fn data(self) -> Result<Vec<u8>> {
        if self.code == 0 {
            Ok(self.stdout)
        } else {
            Err(String::from_utf8_lossy(&self.stderr).trim().to_owned())
        }
    }
}

// Present only stdout to the existing incremental HEAD traversal parser.
// Diagnostics may be interleaved with stdout at arbitrary byte boundaries.
struct Frames<'a, R> {
    pipe: &'a mut R,
    pending: usize,
    stderr: Vec<u8>,
    status: Option<i32>,
}
impl<R: Read> Read for Frames<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.pending == 0 && self.status.is_none() {
            let mut header = [0; 5];
            self.pipe.read_exact(&mut header)?;
            let n = i32::from_le_bytes(header[1..].try_into().unwrap());
            match header[0] {
                0 => self.status = Some(n),
                1 if (1..=32768).contains(&n) => self.pending = n as usize,
                2 if (1..=32768).contains(&n) && self.stderr.len() + n as usize <= 65536 => {
                    let offset = self.stderr.len();
                    self.stderr.resize(offset + n as usize, 0);
                    self.pipe.read_exact(&mut self.stderr[offset..])?;
                }
                3 => return Err(io::Error::other(OVERFLOW)),
                4 if n == 0 && self.stderr.len() == 65536 => self
                    .stderr
                    .extend_from_slice(b"\n[Git diagnostics truncated]\n"),
                _ => return Err(io::Error::other("Invalid WSL frame")),
            }
        }
        let len = self.pending.min(buf.len());
        self.pipe.read_exact(&mut buf[..len])?;
        self.pending -= len;
        Ok(len)
    }
}

type Membership = (HashSet<String>, Cancel);
struct Request {
    bytes: Vec<u8>,
    membership: Option<Membership>,
}

fn receive(pipe: &mut impl Read, membership: Option<Membership>) -> io::Result<Reply> {
    let mut frames = Frames {
        pipe,
        pending: 0,
        stderr: Vec::new(),
        status: None,
    };
    let mut reply = Reply::default();
    if let Some((remaining, token)) = membership {
        reply.included = Some(crate::head_membership::read(
            &mut frames,
            remaining,
            &token,
        )?);
    } else {
        let overflow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        reply.stdout = super::drain(&mut frames, OUTPUT_LIMIT, overflow.clone())?;
        if overflow.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(io::Error::other(OVERFLOW));
        }
    }
    reply.code = frames
        .status
        .ok_or_else(|| io::Error::other("Missing WSL exit status"))?;
    reply.stderr = frames.stderr;
    Ok(reply)
}

struct Session {
    distro: String,
    tree: Arc<Mutex<Option<ProcessTree>>>,
    worker: Option<thread::JoinHandle<()>>,
    send: mpsc::Sender<Option<Request>>,
    last_used: Instant,
    responses: mpsc::Receiver<io::Result<Reply>>,
    #[cfg(test)]
    identity: (u32, u32),
}

impl Drop for Session {
    fn drop(&mut self) {
        // Signal idle receivers and interrupt blocked pipe I/O before joining.
        let _ = self.send.send(None);
        self.tree.lock().unwrap().take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn interrupted(token: &Cancel, start: Instant, timeout: Duration) -> Result<()> {
    if token.cancelled() {
        Err("Cancelled".into())
    } else if start.elapsed() >= timeout {
        Err(TIMED_OUT.into())
    } else {
        Ok(())
    }
}

impl Session {
    fn start(distro: &str, idle: Duration) -> io::Result<Self> {
        let system = PathBuf::from(
            std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("Missing SystemRoot"))?,
        )
        .join("System32");
        // No cwd from the project, no login shell, no inherited WSLENV or
        // Python site hooks. A missing Python/Git is a pre-request fallback.
        let mut command = Command::new(system.join("wsl.exe"));
        command.current_dir(&system).env_remove("WSLENV").args([
            "--distribution",
            distro,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin",
            "LANG=C.UTF-8",
        ]);
        #[cfg(test)]
        tests::simulate_environment(&mut command);
        command
            .args(["python3", "-I", "-B", "-S", "-c", AGENT])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut process = ProcessTree::spawn(&mut command)?;
        let mut writer = process.child.stdin.take().unwrap();
        let mut reader = process.child.stdout.take().unwrap();
        let tree = Arc::new(Mutex::new(Some(process)));
        let owned = tree.clone();
        let (send, requests) = mpsc::channel::<Option<Request>>();
        let (tx, responses) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("wsl-git".into())
            .spawn(move || {
                let mut hello = [0; 12];
                if reader.read_exact(&mut hello).is_ok()
                    && &hello[..4] == b"PWS1"
                    && hello[4..8] != [0; 4]
                    && tx
                        .send(Ok(Reply {
                            stdout: hello[4..].to_vec(),
                            ..Reply::default()
                        }))
                        .is_ok()
                {
                    while let Ok(Some(job)) = requests.recv_timeout(idle) {
                        let reply = writer
                            .write_all(&job.bytes)
                            .and_then(|_| receive(&mut reader, job.membership));
                        let failed = reply.is_err();
                        if tx.send(reply).is_err() || failed {
                            break;
                        }
                    }
                }
                drop(writer);
                owned.lock().unwrap().take();
            })?;
        Ok(Self {
            distro: distro.into(),
            tree,
            worker: Some(worker),
            send,
            responses,
            last_used: Instant::now(),
            #[cfg(test)]
            identity: (0, 0),
        })
    }

    fn wait(&self, token: &Cancel, start: Instant, timeout: Duration) -> Result<Reply> {
        loop {
            interrupted(token, start, timeout)?;
            match self.responses.recv_timeout(POLL) {
                Ok(result) => {
                    interrupted(token, start, timeout)?;
                    return result.map_err(|e| {
                        if e.to_string() == OVERFLOW {
                            OVERFLOW.into()
                        } else {
                            format!("WSL Git connection failed: {e}")
                        }
                    });
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return Err("WSL Git connection closed".into()),
            }
        }
    }
}

// There is no unbounded request queue or pool per tab. A caller owns both
// halves of one transaction; a cancelled waiter never aborts another read.
static SLOT: Mutex<Option<Session>> = Mutex::new(None);
// Guarded in SLOT -> UNAVAILABLE order. Avoid launching a fresh wsl.exe for
// every observer if the selected distribution lacks a bridge prerequisite.
static UNAVAILABLE: Mutex<Option<(String, Instant)>> = Mutex::new(None);

pub(crate) fn query(path: &Path, args: &[&OsStr], token: &Cancel) -> Option<Result<Reply>> {
    let result = dispatch(path, args, None, token)?;
    Some(result.and_then(|mut reply| {
        if reply.code == 0 {
            validate_paths(args, &reply.stdout)?;
            if args[0] == "rev-parse"
                && args.iter().any(|a| {
                    *a == "--absolute-git-dir"
                        || *a == "--show-toplevel"
                        || *a == "--path-format=absolute"
                })
            {
                let raw = reply
                    .stdout
                    .strip_suffix(b"\n")
                    .ok_or("Missing WSL path terminator")?;
                let unc = unc_path(
                    path,
                    std::str::from_utf8(raw).map_err(|_| "Invalid WSL Git directory")?,
                )?;
                reply.stdout = unc.to_str().ok_or("Invalid UNC path")?.as_bytes().to_vec();
                reply.stdout.push(b'\n');
            }
        }
        Ok(reply)
    }))
}

// A legal Linux file name such as "..\file" must never become a different
// Windows path in a review or a subsequent user selection.
fn validate_paths(args: &[&OsStr], bytes: &[u8]) -> Result<()> {
    let status = args.iter().take(2).any(|a| *a == "status");
    let index = args.first().is_some_and(|a| *a == "ls-files");
    let names = args
        .first()
        .is_some_and(|a| *a == "diff" || *a == "diff-tree")
        && args
            .iter()
            .copied()
            .take_while(|a| *a != "--")
            .any(|a| a == "--name-status");
    if !index && !status && !names {
        return Ok(());
    }
    let mut fields = bytes.split(|b| *b == 0).filter(|s| !s.is_empty());
    let valid = |p: &[u8]| {
        if p.contains(&b'\\')
            || p.contains(&b':')
            || p.split(|b| *b == b'/')
                .any(|part| part.is_empty() || matches!(part.last(), Some(b'.' | b' ')))
        {
            return Err("WSL filename cannot be represented safely on Windows".to_string());
        }
        Ok(())
    };
    while let Some(record) = fields.next() {
        if index {
            let pos = record
                .iter()
                .position(|b| *b == b'\t')
                .ok_or("Missing index path")?;
            valid(&record[pos + 1..])?;
            continue;
        }
        if status {
            valid(record.get(3..).ok_or("Invalid status")?)?;
        } else {
            valid(fields.next().ok_or("Missing path")?)?;
        }
        if record.iter().take(2).any(|b| matches!(*b, b'R' | b'C')) {
            valid(fields.next().ok_or("Missing rename path")?)?;
        }
    }
    Ok(())
}

pub(super) fn membership(
    path: &Path,
    head: &str,
    commits: &[super::Commit],
    token: &Cancel,
) -> Option<Result<HashSet<String>>> {
    location(path)?;
    let remaining = commits.iter().map(|c| c.id.clone()).collect();
    let result = dispatch(
        path,
        &["rev-list", head, "--"].map(OsStr::new),
        Some((remaining, token.clone())),
        token,
    )?;
    Some(result.and_then(|mut reply| {
        let included = reply.included.take();
        reply.data()?;
        included.ok_or_else(|| "Missing HEAD traversal".into())
    }))
}

fn dispatch(
    path: &Path,
    args: &[&OsStr],
    membership: Option<Membership>,
    token: &Cancel,
) -> Option<Result<Reply>> {
    let (distro, root) = location(path)?;
    let bytes = request(&root, args)?;
    #[cfg(test)]
    match tests::MODE.get() {
        'A' => return None,
        'B' => return Some(tests::once(&distro, &bytes, membership)),
        _ => {}
    }
    let mut trace = crate::performance_trace::Span::new(
        "wsl-query",
        crate::performance_trace::command_name(args.iter().copied()),
        Some(path),
    );
    let result = transact(&distro, Request { bytes, membership }, token, TIMEOUT, IDLE);
    trace.outcome(match &result {
        None => "fallback",
        Some(Ok(reply)) if reply.code == 0 => "ok",
        _ if token.cancelled() => "cancelled",
        _ => "error",
    });
    result
}

fn transact(
    distro: &str,
    job: Request,
    token: &Cancel,
    timeout: Duration,
    idle: Duration,
) -> Option<Result<Reply>> {
    let start = Instant::now();
    let mut slot = loop {
        if let Err(e) = interrupted(token, start, timeout) {
            return Some(Err(e));
        }
        match SLOT.try_lock() {
            Ok(guard) => break guard,
            Err(std::sync::TryLockError::WouldBlock) => thread::sleep(POLL),
            Err(_) => return Some(Err("WSL Git session unavailable".into())),
        }
    };
    // A retry for a missing distro must not displace a healthy connection.
    if UNAVAILABLE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|(name, failed)| name == distro && failed.elapsed() < Duration::from_secs(30))
    {
        return None;
    }
    if slot.as_ref().is_some_and(|s| {
        s.distro != distro
            || s.last_used.elapsed() + POLL >= idle
            || s.tree
                .lock()
                .unwrap()
                .as_mut()
                .is_none_or(|t| !matches!(t.child.try_wait(), Ok(None)))
    }) {
        slot.take();
    }
    if slot.is_none() {
        let mut unavailable = UNAVAILABLE.lock().unwrap();
        let Ok(session) = Session::start(distro, idle) else {
            *unavailable = Some((distro.to_owned(), Instant::now()));
            return None;
        };
        let hello = match session.wait(token, start, timeout) {
            Ok(hello) => hello.stdout,
            Err(_) => {
                if let Err(err) = interrupted(token, start, timeout) {
                    return Some(Err(err));
                }
                *unavailable = Some((distro.to_owned(), Instant::now()));
                return None;
            }
        };
        if unavailable.as_ref().is_some_and(|(name, _)| name == distro) {
            *unavailable = None;
        }
        let current = slot.insert(session);
        #[cfg(test)]
        {
            current.identity = (
                u32::from_le_bytes(hello[..4].try_into().unwrap()),
                u32::from_le_bytes(hello[4..].try_into().unwrap()),
            );
        }
        #[cfg(not(test))]
        let _ = (current, hello);
    }
    let session = slot.as_mut().unwrap();
    session.last_used = Instant::now();
    // From here on, even an ambiguous delivery error must not trigger replay.
    let result = session
        .send
        .send(Some(job))
        .map_err(|_| "WSL Git connection closed".to_string())
        .and_then(|_| session.wait(token, start, timeout));
    if result.is_err() {
        slot.take();
    }
    Some(result)
}

#[cfg(test)]
mod tests;
