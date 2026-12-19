use super::*;
use crate::git::{Area, Change, Repository};
use sha2::{Digest, Sha256};
use std::{cell::Cell, os::windows::process::CommandExt};

thread_local! {
    pub(super) static MODE: Cell<char> = const { Cell::new('C') };
}

// Test-only baseline: a fresh wsl.exe running the same Linux Git for each
// read. No production fallback ever retries through this path.
pub(super) fn once(distro: &str, bytes: &[u8], membership: Option<Membership>) -> Result<Reply> {
    let (root, args): (String, Vec<String>) = serde_json::from_slice(bytes).unwrap();
    let output = Command::new("wsl.exe")
        .creation_flags(0x08000000)
        .env_remove("WSLENV")
        .args([
            "-d",
            distro,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin",
            "LANG=C.UTF-8",
            "GIT_CONFIG_GLOBAL=/dev/null",
            "GIT_CONFIG_NOSYSTEM=1",
            "GIT_NO_LAZY_FETCH=1",
            "GIT_OPTIONAL_LOCKS=0",
            "GIT_TERMINAL_PROMPT=0",
            "GIT_ALLOW_PROTOCOL=",
            "git",
            "--no-pager",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "log.showSignature=false",
            "-C",
            &root,
        ])
        .args(args)
        .output()
        .unwrap();
    let included = membership.map(|(ids, token)| {
        crate::head_membership::read(output.stdout.as_slice(), ids, &token).unwrap()
    });
    Ok(Reply {
        included,
        code: output.status.code().unwrap(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

#[test]
fn roots_and_argument_boundaries() {
    for prefix in [
        r"\\WSL$\Demo",
        r"\\?\UNC\wsl.localhost\Demo",
        "//wsl.localhost/demo",
    ] {
        assert_eq!(
            location(Path::new(&format!(r"{prefix}\home\A b\中文"))),
            Some(("demo".into(), "/home/A b/中文".into()))
        );
    }
    for path in [
        r"C:\repo",
        r"\\nas\wsl$\repo",
        r"\\wsl.localhost.evil\D\repo",
        r"\\wsl$\-d\repo",
        r"\\wsl$\D\..\repo",
        r"\\wsl$\D\c:\repo",
        r"\\wsl$\D\dir.",
    ] {
        assert_eq!(location(Path::new(path)), None);
    }
    for args in [
        &["push", "origin"][..],
        &["fetch"],
        &["commit"],
        &["checkout", "main"],
        &["reset", "--hard"],
        &["symbolic-ref", "HEAD", "refs/heads/main"],
        &["rev-parse", "--git-path", "index"],
        &["diff", "--", r"..\other"],
        &["diff", "--output=foo", "--"],
    ] {
        assert!(request("/repo", &args.iter().map(OsStr::new).collect::<Vec<_>>()).is_none());
    }
    let req = request(
        "/a b",
        &[
            "-c",
            "log.mailmap=false",
            "log",
            "--date-order",
            r"--grep=a\b",
            "--",
            r"目录\a [1]",
        ]
        .map(OsStr::new),
    )
    .unwrap();
    let (_, args): (String, Vec<String>) = serde_json::from_slice(&req).unwrap();
    assert_eq!(args[4], r"--grep=a\b");
    assert_eq!(args[6], "目录/a [1]");
}

#[test]
fn invalid_frames_fail_before_allocating() {
    for data in [
        vec![2, 0, 0, 0, 0],
        vec![1, 255, 255, 255, 127],
        vec![4, 1, 0, 0, 0],
        vec![1, 1, 0, 0, 0],
        vec![3, 0, 0, 0, 0],
    ] {
        assert!(receive(&mut data.as_slice(), None).is_err());
    }
    let mut data = &[1, 2, 0, 0, 0, 0, 255, 2, 1, 0, 0, 0, 42, 0, 1, 0, 0, 0][..];
    let reply = receive(&mut data, None).unwrap();
    assert_eq!(
        (reply.stdout, reply.stderr, reply.code),
        (vec![0, 255], vec![42], 1)
    );
}

fn fixture() -> Repository {
    Repository::new(std::env::var_os("PLICO_WSL_FIXTURE").unwrap())
}
fn identity() -> (u32, u32) {
    SLOT.lock()
        .unwrap()
        .as_ref()
        .expect("WSL unexpectedly fell back")
        .identity
}
fn reset() {
    SLOT.lock().unwrap().take();
}
fn patch(repo: &Repository, token: &Cancel) -> String {
    repo.patch(
        None,
        &Change {
            path: "src/pkg000/item000.txt".into(),
            old_path: None,
            status: "M".into(),
            area: Area::WorkingTree,
        },
        token,
    )
    .unwrap()
}
#[test]
#[ignore = "tools/test-wsl.ps1"]
fn live_comparison() {
    let repo = fixture();
    let token = Cancel::default();
    let index = repo.path.join(".git/index");
    let original = std::fs::read(&index).unwrap();
    reset();
    let t = Instant::now();
    let head = repo.review_head(&token).unwrap().unwrap();
    let id = identity();
    println!(
        "connected {:?} first HEAD {:.3} ms",
        id,
        t.elapsed().as_secs_f64() * 1000.
    );
    for task in ["changes", "snapshot100", "patch"] {
        let mut expected = None;
        for (round, order) in ["ABC", "BCA", "CAB"].iter().enumerate() {
            for mode in order.chars() {
                MODE.set(mode);
                let started = Instant::now();
                let (elapsed, data) = match task {
                    "changes" => {
                        let snap = crate::commit_changes::Snapshot::load(&repo, &token).unwrap();
                        let elapsed = started.elapsed();
                        assert_eq!(snap.files.len(), 76);
                        assert_eq!(snap.head.as_ref(), Some(&head));
                        (elapsed, format!("{snap:?}"))
                    }
                    "snapshot100" => {
                        let snap = repo.snapshot(None, 100, None, &token).unwrap();
                        let elapsed = started.elapsed();
                        assert_eq!(snap.commits.len(), 100);
                        assert!(snap.more);
                        assert_eq!(snap.included_in_head.len(), 100);
                        assert!(
                            snap.commits
                                .iter()
                                .all(|c| snap.included_in_head.contains(&c.id))
                        );
                        let titles: std::collections::BTreeMap<_, _> =
                            snap.ref_titles.iter().collect();
                        let upstream: std::collections::BTreeMap<_, _> =
                            snap.tracked_branches.iter().collect();
                        (
                            elapsed,
                            format!(
                                "{:?} {:?} {:?} {:?} {:?} {:?} {} {titles:?} {upstream:?}",
                                snap.commits,
                                snap.head_id,
                                snap.branches,
                                snap.tips,
                                snap.current_branch,
                                snap.tags,
                                snap.shallow
                            ),
                        )
                    }
                    _ => {
                        let text = patch(&repo, &token);
                        let elapsed = started.elapsed();
                        assert!(text.contains("+new staged line"));
                        (elapsed, text)
                    }
                };
                let hash = format!("{:x}", Sha256::digest(data.as_bytes()));
                println!(
                    "{task} {round} {mode} {:.3} ms {} {hash}",
                    elapsed.as_secs_f64() * 1000.,
                    data.len()
                );
                assert_eq!(expected.get_or_insert(hash.clone()), &hash);
                if mode == 'C' {
                    assert_eq!(identity(), id);
                }
            }
        }
    }
    MODE.set('C');
    assert_eq!(original, std::fs::read(index).unwrap());
    reset();
}

#[test]
fn linux_names_cannot_become_windows_paths() {
    for data in [
        b"?? ..\\bad\0".as_slice(),
        b"R  normal\0old:stream\0",
        b" M a./file\0",
    ] {
        assert!(validate_paths(&[OsStr::new("status")], data).is_err());
    }
    assert!(
        validate_paths(
            &["diff-tree", "-r", "--name-status"].map(OsStr::new),
            b"R100\0valid\0a\\b\0"
        )
        .is_err()
    );
}

#[test]
#[ignore = "tools/test-wsl.ps1"]
fn live_roots_and_boundaries() {
    reset();
    let repo = fixture();
    let token = Cancel::default();
    let parent = repo.path.parent().unwrap();
    let other = Repository::new(parent.join("中文 repo"));
    let alias = Repository::new(
        other
            .path
            .to_str()
            .unwrap()
            .replace("wsl.localhost", "wsl$"),
    );
    let cmd = other.operation_command();
    assert_eq!(cmd.get_program(), "git");
    assert!(cmd.get_args().any(|arg| arg == other.path.as_os_str()));
    let host =
        crate::commit_changes::Snapshot::load_with(&other, crate::git::ReadMode::Host, &token)
            .unwrap();
    assert!(SLOT.lock().unwrap().is_none());
    let main = repo.review_head(&token).unwrap();
    let id = identity();
    let alt = other.review_head(&token).unwrap();
    assert_ne!(main, alt);
    let linked = Repository::new(parent.join("linked tree"));
    let detached = linked.snapshot(None, 10, None, &token).unwrap();
    assert_eq!(detached.head_id, alt);
    assert!(detached.current_branch.is_none());
    assert!(
        crate::commit_changes::Snapshot::load(&linked, &token)
            .unwrap()
            .files
            .is_empty()
    );
    for path in [&other, &alias] {
        let snapshot = crate::commit_changes::Snapshot::load(path, &token).unwrap();
        assert_eq!(format!("{host:?}"), format!("{snapshot:?}"));
        let scope = crate::changes_scope::Scope::paths([PathBuf::from(r"路径 space\文件[1].txt")]);
        assert_eq!(path.local_changes_in(&scope, &token).unwrap().len(), 1);
        let diff = path
            .patch(None, &snapshot.files[0].change(), &token)
            .unwrap();
        assert!(diff.contains("+after"));
        assert!(diff.contains("-before"));
    }
    thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| assert_eq!(alias.review_head(&token).unwrap(), alt));
            s.spawn(|| assert_eq!(repo.review_head(&token).unwrap(), main));
        }
    });
    assert_eq!(identity(), id);
    let nested = Repository::new(repo.path.join("src"));
    assert!(nested.review_head(&token).is_err());
    let filtered = Repository::new(parent.join("filtered"));
    assert!(
        crate::commit_changes::Snapshot::load(&filtered, &token)
            .unwrap_err()
            .contains("Git filters")
    );
    let error = repo
        .review_text(&["cat-file", "blob", "HEAD:$(echo test)"], &token)
        .unwrap_err();
    assert!(error.contains("fatal"), "{error}");
    assert_eq!(identity(), id);
    let oid = std::fs::read_to_string(parent.join("large-oid")).unwrap();
    assert_eq!(
        other
            .review_text(&["cat-file", "blob", oid.trim()], &token)
            .unwrap_err(),
        OVERFLOW
    );
    assert_eq!(repo.review_head(&token).unwrap(), main);
    assert_ne!(identity(), id);
    reset();
}

// Observe only processes started by this test. /proc is queried in WSL,
// independently of the bridge whose teardown is being verified.
fn probe(distro: &str, pid: u32) -> String {
    let output = Command::new("wsl.exe")
        .creation_flags(0x08000000)
        .args([
            "-d",
            distro,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin",
            "python3",
            "-ISB",
            "-c",
            r#"
import sys,os
p = sys.argv[1]
base = '/proc/'+p
if os.path.exists(base):
    print(open(base+'/task/'+p+'/children').read().strip() or '-')
    for line in open(base+'/status'):
        if line.startswith(('VmRSS:', 'VmHWM:')): print(line.strip())
"#,
            &pid.to_string(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
#[ignore = "tools/test-wsl.ps1"]
fn live_lifecycle() {
    reset();
    let repo = fixture();
    let token = Cancel::default();
    let (distro, root) = location(&repo.path).unwrap();
    let blocked = Repository::new(repo.path.parent().unwrap().join("blocked"));
    let args = ["rev-parse", "--verify", "--quiet", "HEAD"].map(OsStr::new);
    let expected = repo.review_head(&token).unwrap();
    let (_, pid) = identity();
    println!("bridge {pid} after HEAD {}", probe(&distro, pid));
    let _ = repo.snapshot(None, 100, None, &token).unwrap();
    let _ = crate::commit_changes::Snapshot::load(&repo, &token).unwrap();
    let _ = patch(&repo, &token);
    println!(
        "bridge {pid} after snapshot, changes and patch {}",
        probe(&distro, pid)
    );
    let cancel = Cancel::default();
    let child = thread::scope(|scope| {
        let job = scope.spawn(|| blocked.review_head(&cancel));
        thread::sleep(Duration::from_millis(100));
        let info = probe(&distro, pid);
        let child = info.lines().next().unwrap().parse::<u32>().unwrap();
        let queued = Cancel::default();
        let waiter = scope.spawn(move || {
            let t = queued.clone();
            let trigger = thread::spawn(move || {
                thread::sleep(Duration::from_millis(30));
                t.cancel()
            });
            let value = fixture().review_head(&queued);
            trigger.join().unwrap();
            value
        });
        assert_eq!(waiter.join().unwrap().unwrap_err(), "Cancelled");
        assert!(!job.is_finished());
        cancel.cancel();
        assert_eq!(job.join().unwrap().unwrap_err(), "Cancelled");
        child
    });
    assert_eq!(repo.review_head(&token).unwrap(), expected);
    assert_ne!(identity().1, pid);
    assert!(probe(&distro, pid).is_empty());
    assert!(probe(&distro, child).is_empty());
    let blocked_root = location(&blocked.path).unwrap().1;
    let req = |root: &str| Request {
        bytes: request(root, &args).unwrap(),
        membership: None,
    };
    let timed = transact(
        &distro,
        req(&blocked_root),
        &token,
        Duration::from_millis(150),
        IDLE,
    )
    .unwrap();
    assert_eq!(timed.err().unwrap(), TIMED_OUT);
    assert_eq!(repo.review_head(&token).unwrap(), expected);
    let old = identity();
    {
        let lock = SLOT.lock().unwrap();
        let mut tree = lock.as_ref().unwrap().tree.lock().unwrap();
        tree.as_mut().unwrap().terminate().unwrap();
        tree.as_mut().unwrap().child.wait().unwrap();
    }
    assert_eq!(repo.review_head(&token).unwrap(), expected);
    assert_ne!(identity(), old);
    // A lost response is an error for the active request. Only the next
    // independent request may reconnect.
    let tree = SLOT.lock().unwrap().as_ref().unwrap().tree.clone();
    let active = identity();
    thread::scope(|s| {
        let job = s.spawn(|| blocked.review_head(&token));
        thread::sleep(Duration::from_millis(100));
        assert!(!job.is_finished());
        tree.lock().unwrap().as_mut().unwrap().terminate().unwrap();
        assert!(job.join().unwrap().unwrap_err().contains("WSL Git"));
    });
    assert_eq!(repo.review_head(&token).unwrap(), expected);
    assert_ne!(identity(), active);
    reset();
    transact(
        &distro,
        req(&root),
        &token,
        TIMEOUT,
        Duration::from_millis(150),
    )
    .unwrap()
    .unwrap();
    let idle = identity().1;
    thread::sleep(Duration::from_millis(400));
    assert!(
        SLOT.lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .tree
            .lock()
            .unwrap()
            .is_none()
    );
    assert!(probe(&distro, idle).is_empty());
    assert_eq!(repo.review_head(&token).unwrap(), expected);
    reset();
}

#[test]
#[ignore = "tools/test-wsl.ps1"]
fn live_parent_exit() {
    let repo = fixture();
    let (distro, _) = location(&repo.path).unwrap();
    if std::env::var_os("PLICO_WSL_EXIT_CHILD").is_some() {
        repo.review_head(&Cancel::default()).unwrap();
        let (_, pid) = identity();
        let blocked = Repository::new(repo.path.parent().unwrap().join("blocked"));
        let _worker = thread::spawn(move || blocked.review_head(&Cancel::default()));
        thread::sleep(Duration::from_millis(150));
        let info = probe(&distro, pid);
        let child = info.lines().next().unwrap().parse::<u32>().unwrap();
        println!("OWNED={pid},{child}");
        io::stdout().flush().unwrap();
        std::process::exit(0);
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .creation_flags(0x08000000)
        .env("PLICO_WSL_EXIT_CHILD", "1")
        .args([
            "--exact",
            "git::wsl::tests::live_parent_exit",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let ids = stdout
        .split_once("OWNED=")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap();
    for id in ids.split(',') {
        assert!(
            probe(&distro, id.parse().unwrap()).is_empty(),
            "orphan {id}"
        );
    }
}
