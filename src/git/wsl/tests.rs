use super::*;
use crate::git::{Area, Change, Repository};
use sha2::{Digest, Sha256};
use std::{cell::Cell, os::windows::process::CommandExt};

#[test]
fn line_history_accepts_only_bounded_literal_blame() {
    let allowed = |range: &str, revision: &str, path: &str| {
        request(
            "/repo",
            &[
                "blame",
                "--porcelain",
                "--no-textconv",
                "--encoding=UTF-8",
                "-L",
                range,
                revision,
                "--",
                path,
            ]
            .map(OsStr::new),
        )
        .is_some()
    };
    let hash = "a".repeat(40);
    assert!(allowed("1,50001", &hash, "src/示例 file.rs"));
    for revision in [
        "HEAD",
        "--textconv",
        "-c",
        "--output=x",
        "--contents",
        "/tmp/x",
    ] {
        assert!(!allowed("1,50001", revision, "file"));
    }
    for range in ["0,0", "1,2", "+2,+2", "1", "/f/,/f/", "1,1,2"] {
        assert!(!allowed(range, &hash, "file"));
    }
    for path in ["", "../other", "/file", ":(icase,literal)file", "a/./b"] {
        assert!(!allowed("1,50001", &hash, path));
    }
}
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
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "../config",
        ],
        &["rev-list", "--count", "--objects", "--"],
        &["config", "--add", "safe.directory", "*"],
        &[
            "config",
            "--null",
            "--list",
            "--includes",
            "--file",
            "../config",
        ],
        &["ls-files", "--unmerged", "-z", "--recurse-submodules"],
        &["@operation-markers", "../other"],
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
pub(super) fn simulate_environment(command: &mut Command) {
    match MODE.get() {
        'X' => {
            command.arg("PATH=/dev/null");
        }
        'U' => {
            command.arg("GIT_TEST_ASSUME_DIFFERENT_OWNER=1");
        }
        _ => {}
    }
}

fn reset() {
    SLOT.lock().unwrap().take();
    UNAVAILABLE.lock().unwrap().take();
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
    let root = [
        "diff-tree",
        "--root",
        "--no-commit-id",
        "-r",
        "--name-status",
        "-z",
        "--",
    ]
    .map(OsStr::new);
    assert!(validate_paths(&root, b"A\0a\\b\0").is_err());
    assert!(validate_paths(&["diff", "--", "--name-status"].map(OsStr::new), b"patch").is_ok());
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

#[test]
fn review_paths_and_commands_stay_in_the_distribution() {
    let path = Path::new(r"\\wsl$\Demo\work\A");
    let id = crate::recent_projects::identity;
    assert_eq!(
        id(path),
        id(Path::new(r"\\?\UNC\wsl.localhost\demo\work\A"))
    );
    assert_ne!(id(path), id(Path::new(r"\\wsl$\demo\work\a")));
    assert_ne!(id(path), id(Path::new(r"\\wsl$\other\work\A")));
    assert_eq!(
        unc_path(path, "/tmp/中文 linked").unwrap(),
        Path::new(r"\\wsl$\Demo\tmp\中文 linked")
    );
    for bad in [
        "",
        "relative",
        "//host/share",
        "/../other",
        "/C:/other",
        "/tmp\\other",
        "/tmp/name.",
        "/tmp/name\n",
    ] {
        assert!(unc_path(path, bad).is_err());
    }
    for bad in [
        &["config", "--add", "safe.directory", "*"][..],
        &["branch", "-D", "topic"],
        &["rev-list", "--count", "--all", "--"],
        &["show", "HEAD"],
        &["@operation-markers", "/other"],
        &["ls-files", "--stage", "-z", "--", "../file"],
    ] {
        assert!(request("/work", &bad.iter().map(OsStr::new).collect::<Vec<_>>()).is_none());
    }
    assert!(
        validate_paths(
            &["ls-files", "--unmerged", "-z"].map(OsStr::new),
            b"100644 abc 2\t..\\bad\0"
        )
        .is_err()
    );
}

#[test]
#[ignore = "tools/test-wsl.ps1 -NoTrust"]
fn no_trust_missing_runtime_and_linux_ownership() {
    let repo = fixture();
    let token = Cancel::default();
    reset();
    MODE.set('X');
    let err = repo.review_directory(&token).unwrap_err();
    assert!(err.contains("dubious ownership"), "{err}");
    let failed = UNAVAILABLE.lock().unwrap().clone().unwrap();
    MODE.set('C');
    assert!(repo.review_directory(&token).is_err());
    assert_eq!(UNAVAILABLE.lock().unwrap().as_ref(), Some(&failed));
    assert!(SLOT.lock().unwrap().is_none());
    reset();
    MODE.set('U');
    let err = crate::operation_state::Observation::read(&repo, &token).unwrap_err();
    assert!(
        err.contains("dubious ownership")
            && err.contains("/tmp/plico-live-")
            && !err.contains("wsl.localhost"),
        "{err}"
    );
    let id = identity();
    assert!(crate::branch_updates::References::read(&repo, &token).is_err());
    assert_eq!(identity(), id);
    println!(
        "Missing python3: host denied fallback, retry throttled. Linux Git denied foreign ownership {id:?}"
    );
    reset();
    MODE.set('C');
}

#[test]
#[ignore = "tools/test-wsl.ps1 -NoTrust"]
fn no_trust_reference_comparison() {
    use crate::branch_updates::References;
    reset();
    let repo = fixture();
    let token = Cancel::default();
    let started = Instant::now();
    let first = References::read(&repo, &token).unwrap();
    let connection = identity();
    println!(
        "references first including handshake {connection:?} {:.3} ms",
        started.elapsed().as_secs_f64() * 1000.
    );
    let mut expected = None;
    for (round, order) in ["ABC", "BCA", "CAB"].iter().enumerate() {
        for mode in order.chars() {
            MODE.set(mode);
            let start = Instant::now();
            let result = References::read(&repo, &token);
            let elapsed = start.elapsed().as_secs_f64() * 1000.;
            if mode == 'A' {
                let error = result.unwrap_err();
                assert!(error.contains("dubious ownership"), "{error}");
                println!("references {round} A denied {elapsed:.3} ms");
                continue;
            }
            let refs = result.unwrap();
            assert_eq!(refs, first);
            let data = format!("{refs:?}");
            let hash = format!("{:x}", Sha256::digest(data.as_bytes()));
            println!(
                "references {round} {mode} ok {elapsed:.3} ms {} {hash}",
                data.len()
            );
            assert_eq!(expected.get_or_insert(hash.clone()), &hash);
            assert_eq!(identity(), connection);
        }
    }
    MODE.set('C');
    reset();
}

#[test]
#[ignore = "tools/test-wsl.ps1 -NoTrust"]
fn no_trust_discovery_and_host_boundary() {
    use crate::project_repositories::Mappings;

    reset();
    let token = Cancel::default();
    let repo = fixture();
    assert!(std::env::var_os("GIT_CONFIG_COUNT").is_none());
    let denied = |error: String| {
        assert!(error.contains("dubious ownership"), "{error}");
        println!("host Git: {}", error.lines().next().unwrap());
    };
    denied(repo.editor_directory(&token).unwrap_err());
    denied(repo.operation_state(&token).unwrap_err());
    denied(repo.operation_key(&token).unwrap_err());
    assert!(SLOT.lock().unwrap().is_none());

    let base = repo.path.parent().unwrap();
    let roots = [
        repo.clone(),
        Repository::new(base.join("观察 main")),
        Repository::new(base.join("中文 merge-test")),
        Repository::new(base.join("中文 rebase-test")),
        Repository::new(base.join("unborn")),
    ];
    let mut mappings = Mappings::new(roots.to_vec());
    let inventory = mappings.refresh(&token).unwrap();
    assert!(inventory.errors.is_empty(), "{:?}", inventory.errors);
    assert_eq!(inventory.roots.len(), roots.len());
    let parent = Repository::new(base.join("parent"));
    let stale = Repository::new(parent.path.join("stale"));
    assert!(stale.review_head(&token).is_err());
    assert!(crate::operation_state::Observation::read(&stale, &token).is_err());
    let children = Mappings::new(vec![parent]).refresh(&token).unwrap();
    assert!(children.errors.is_empty(), "{:?}", children.errors);
    assert_eq!(children.roots.len(), 2);
    assert!(children.submodules[0].initialized);
    let child = &children.roots[1];
    assert!(child.path.ends_with("模块 path"));
    let shallow = child.snapshot(None, 10, None, &token).unwrap();
    assert_eq!(shallow.commits.len(), 1);
    assert!(shallow.shallow && shallow.commits[0].shallow_boundary);
    println!("Discovered nested gitlink and shallow boundary");
    for (actual, expected) in inventory.roots.iter().zip(&roots) {
        assert_eq!(
            location(&actual.path).unwrap(),
            location(&expected.path).unwrap()
        );
    }
    let id = identity();
    let nested = Repository::new(repo.path.join("src"));
    let alias = Repository::new(repo.path.to_str().unwrap().replace("wsl.localhost", "wsl$"));
    let project = crate::project_files::Project::new(base).unwrap();
    let selected = project
        .repository_at(Path::new("中文 merge-test"), &token)
        .unwrap();
    assert_eq!(location(&selected), location(&roots[2].path));
    let mixed = Mappings::new(vec![nested.clone(), alias, repo.clone()])
        .refresh(&token)
        .unwrap();
    assert_eq!(mixed.errors.len(), 1);
    assert_eq!(mixed.errors[0].0, nested.path);
    assert_eq!(mixed.roots.len(), 1);
    assert_eq!(location(&mixed.roots[0].path), location(&repo.path));
    assert!(nested.review_head(&token).is_err());
    assert!(repo.review_head(&token).unwrap().is_some());
    denied(repo.operation_state(&token).unwrap_err());
    assert_eq!(identity(), id);
    println!(
        "Linux uid/pid {id:?}: discovered {} roots, rejected nested registration",
        roots.len()
    );
    reset();
}

#[test]
#[ignore = "tools/test-wsl.ps1 -NoTrust"]
fn no_trust_observe_worktree_transitions() {
    use crate::{
        branch_updates::{HistoryObservation, References},
        operation_inspection::Inspection,
        operation_state::{Observation, Operation, observe},
    };
    reset();
    let token = Cancel::default();
    let repo = fixture();
    let base = repo.path.parent().unwrap();
    let main = Repository::new(base.join("观察 main"));
    let unborn = Repository::new(base.join("unborn"));
    let merge = Repository::new(base.join("中文 merge-test"));
    let rebase = Repository::new(base.join("中文 rebase-test"));
    let history = |root: &Repository, branch: Option<&str>| {
        let refs = References::read(root, &token).unwrap();
        assert_eq!(refs.branch.as_deref(), branch);
        let baseline = root.history_inputs(&token).unwrap().observation().unwrap();
        assert_eq!(baseline.references, refs);
        assert_eq!(baseline, HistoryObservation::read(root, &token).unwrap());
        refs
    };
    let initial = history(&main, Some("main"));
    let id = identity();
    let counts = initial.counts(&main, &token).unwrap();
    assert_eq!((counts.incoming, counts.outgoing), (1, 1));
    assert!(initial.head.is_some());
    let empty = history(&unborn, Some("main"));
    assert!(empty.head.is_none());
    let merging = history(&merge, Some("merge-test"));
    let rebasing = history(&rebase, None);
    let inspect = |root: &Repository, previous: Option<&Observation>| {
        let inspection = Inspection::read(root, &token);
        let state = inspection.state.unwrap();
        assert_eq!(inspection.recovery.flags(), (false, false, false));
        let (key, observed) = observe(root, previous, &token).unwrap().unwrap();
        assert_eq!(observed, state);
        assert!(observe(root, Some(&key), &token).unwrap().is_none());
        (key, state)
    };
    for root in [&main, &unborn] {
        let (_, state) = inspect(root, None);
        assert_eq!(state.operation, Operation::None);
        assert!(!state.detached);
        assert!(state.conflicts.is_empty());
    }
    let (merge_key, merge_state) = inspect(&merge, None);
    let (rebase_key, rebase_state) = inspect(&rebase, None);
    assert_eq!(merge_state.operation, Operation::Merge);
    assert!(!merge_state.detached);
    assert_eq!(rebase_state.operation, Operation::RebaseMerge);
    assert!(rebase_state.detached);
    assert_eq!(rebase_state.rebase_branch.as_deref(), Some("rebase-test"));
    for state in [&merge_state, &rebase_state] {
        assert_eq!(state.conflicts, [PathBuf::from("冲突 file.txt")]);
    }
    assert_eq!(identity(), id);
    println!("Linux uid/pid {id:?}: incoming/outgoing 1/1, unborn, merge and rebase conflicts");

    // Signal only this fixture's owner. It completes real Git operations before
    // publishing the acknowledgement, independent of the review connection.
    let control = base.join("observe");
    assert_eq!(
        std::fs::read_to_string(control.join("ready")).unwrap(),
        location(base).unwrap().1
    );
    std::fs::File::create_new(control.join("advance")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !control.join("advanced").try_exists().unwrap() {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for the WSL fixture"
        );
        thread::sleep(Duration::from_millis(50));
    }
    let switched = history(&main, Some("same-oid"));
    assert_eq!(switched.head, initial.head);
    assert_ne!(switched, initial);
    let renamed = history(&unborn, Some("renamed"));
    assert!(renamed.head.is_none());
    assert_ne!(renamed, empty);
    assert_eq!(history(&merge, Some("merge-test")).head, merging.head);
    let (_, resolved) = inspect(&merge, Some(&merge_key));
    assert_eq!(resolved.operation, Operation::Merge);
    assert!(resolved.conflicts.is_empty());
    assert_ne!(history(&rebase, Some("rebase-test")).head, rebasing.head);
    let (_, aborted) = inspect(&rebase, Some(&rebase_key));
    assert_eq!(aborted.operation, Operation::None);
    assert!(!aborted.detached);
    assert!(aborted.rebase_branch.is_none());
    assert!(aborted.conflicts.is_empty());
    assert_eq!(identity(), id);
    println!(
        "Linux uid/pid {id:?}: same-OID switch, unborn rename, merge resolution and rebase abort"
    );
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
