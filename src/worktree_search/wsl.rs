//! Separate from the reusable Git session. No project commands, shell or UNC walk.
use super::*;
use crate::process_tree::ProcessTree;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    time::Instant,
};

pub(super) fn run_request<T: Send + 'static>(
    distro: &str,
    script: &str,
    input: String,
    cancel: &Cancel,
    read: impl FnOnce(std::process::ChildStdin, std::process::ChildStdout) -> Result<T, String>
    + Send
    + 'static,
) -> Result<T, String> {
    let system =
        PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?).join("System32");
    let mut command = Command::new(system.join("wsl.exe"));
    command
        .current_dir(&system)
        .env_remove("WSLENV")
        .args([
            "--distribution",
            distro,
            "--cd",
            "/",
            "--exec",
            "/usr/bin/env",
            "-i",
            "PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin",
            "LANG=C.UTF-8",
            "python3",
            "-I",
            "-B",
            "-S",
            "-c",
            script,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut process = ProcessTree::spawn(&mut command).map_err(|e| e.to_string())?;
    let mut writer = process.child.stdin.take().unwrap();
    let reader = process.child.stdout.take().unwrap();
    let worker = std::thread::spawn(move || {
        writeln!(writer, "{input}").map_err(|e| e.to_string())?;
        read(writer, reader)
    });
    let start = Instant::now();
    let status = loop {
        check(cancel)?;
        if start.elapsed() > Duration::from_secs(32) {
            return Err(WSL_TIMEOUT.into());
        }
        if worker.is_finished()
            && let Some(status) = process.child.try_wait().map_err(|e| e.to_string())?
        {
            break status;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if !status.success() {
        return Err(WSL_FAILED.into());
    }
    worker.join().map_err(|_| "WSL reader failed")?
}

pub(super) fn search(
    distro: &str,
    path: &str,
    query: &str,
    options: &Options,
    masks: &[String],
    cancel: &Cancel,
    target: Target,
    scope: Option<exclusions::Pattern>,
) -> Result<Results, String> {
    let filtered = !matches!(target, Target::Files(_)) && (options.filtered() || scope.is_some());
    let input = serde_json::to_string(&(
        path,
        query,
        (
            options.case_sensitive,
            options.words,
            options.regex,
            options.definitions,
        ),
        masks,
        FILE_LIMIT,
        WIDTH,
        ROWS,
        DEPTH,
        CONTEXT_LINES,
        CONTEXT_WIDTH,
        CONTEXT_BYTES,
        COUNT_LIMIT,
        matches!(target, Target::Files(_)),
        filtered,
    ))
    .map_err(|e| e.to_string())?;
    let options = options.clone();
    let token = cancel.clone();
    run_request(
        distro,
        include_str!("scan.py"),
        input,
        cancel,
        move |mut writer, mut reader| {
            let accepts = |path: &Path| {
                options.accepts(path) && scope.as_ref().is_none_or(|s| s.matches(path))
            };
            if let Target::Files(matcher) = target {
                return read_names(BufReader::new(reader), matcher, accepts);
            }
            if filtered {
                filter_batches(&mut reader, &mut writer, accepts, &token)
                    .map_err(|e| e.to_string())?;
            }
            let mut bytes = Vec::new();
            reader
                .take(8 * 1024 * 1024)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if options.definitions {
                decode_definitions(&bytes)
            } else {
                decode(&bytes)
            }
        },
    )
}

// One bounded round trip per 512 paths, only for filtered text searches.
// Linux opens files after receiving decisions from the same matcher as Windows.
fn filter_batches(
    mut input: impl Read,
    mut out: impl Write,
    accepts: impl Fn(&Path) -> bool,
    cancel: &Cancel,
) -> io::Result<()> {
    let mut block = Vec::new();
    loop {
        let mut len = [0; 4];
        input.read_exact(&mut len)?;
        let n = u32::from_le_bytes(len) as usize;
        if n == 0 {
            return Ok(());
        }
        if n > 512 * 4097 {
            return Err(io::Error::other(WSL_FAILED));
        }
        block.resize(n, 0);
        input.read_exact(&mut block)?;
        let mut answers = Vec::with_capacity(512);
        for raw in block.split(|b| *b == 0) {
            if answers.len() == 512 || cancel.cancelled() {
                return Err(io::Error::other(WSL_FAILED));
            }
            let ok =
                std::str::from_utf8(raw).is_ok_and(|s| !invalid_path(s) && accepts(Path::new(s)));
            answers.push(u8::from(ok));
        }
        out.write_all(&answers)?;
    }
}

fn invalid_path(name: &str) -> bool {
    name.contains(['\\', ':', '\0'])
        || name
            .split('/')
            .any(|p| p.is_empty() || p.ends_with(['.', ' ']) || p.eq_ignore_ascii_case(".git"))
}

// Linux enumerates and stats locally. Read NUL-delimited names in batches without
// storing a full directory listing. A final empty record precedes the skip count.
fn read_names(
    pipe: impl BufRead,
    mut matcher: names::Matcher,
    accepts: impl Fn(&Path) -> bool,
) -> Result<Results, String> {
    let skipped = visit_names(pipe, |path| {
        if accepts(path) {
            matcher.consider(path)
        }
    })?;
    Ok(matcher.finish(skipped))
}

pub(super) fn visit_names(
    mut pipe: impl BufRead,
    mut visit: impl FnMut(&Path),
) -> Result<usize, String> {
    let mut row = Vec::new();
    loop {
        row.clear();
        (&mut pipe)
            .take(4097)
            .read_until(0, &mut row)
            .map_err(|e| e.to_string())?;
        if row.pop() != Some(0) {
            return Err(WSL_FAILED.into());
        }
        if row.is_empty() {
            break;
        }
        let name = std::str::from_utf8(&row).map_err(|_| WSL_FAILED)?;
        if invalid_path(name) {
            return Err(WSL_FAILED.into());
        }
        visit(Path::new(name));
    }
    let mut count = String::new();
    pipe.take(32)
        .read_to_string(&mut count)
        .map_err(|e| e.to_string())?;
    count.trim().parse().map_err(|_| WSL_FAILED.into())
}
fn decode_definitions(output: &[u8]) -> Result<Results, String> {
    let (paths, skipped): (Vec<String>, usize) =
        serde_json::from_slice(output).map_err(|e| e.to_string())?;
    if paths.len() > ROWS + 1 || paths.iter().any(|path| invalid_path(path)) {
        return Err(WSL_FAILED.into());
    }
    Ok(Results {
        truncated: paths.len() > ROWS,
        definition_paths: paths.into_iter().take(ROWS).map(PathBuf::from).collect(),
        skipped,
        ..Default::default()
    })
}

type Row = (
    String,
    usize,
    String,
    usize,
    usize,
    usize,
    usize,
    Vec<String>,
);
fn decode(output: &[u8]) -> Result<Results, String> {
    let (rows, skipped): (Vec<Row>, usize) =
        serde_json::from_slice(output).map_err(|e| e.to_string())?;
    let mut results = Results {
        truncated: rows.len() > ROWS,
        skipped,
        ..Default::default()
    };
    for (name, line, text, start, end, occurrences, context_start, context) in
        rows.into_iter().take(ROWS)
    {
        if invalid_path(&name)
            || end < start
            || end > WIDTH
            || end > text.chars().count()
            || text.chars().count() > WIDTH
            || !(1..=COUNT_LIMIT + 1).contains(&occurrences)
            || context_start > line
            || line - context_start >= context.len()
            || !context[line - context_start].is_empty()
            || context.len() > CONTEXT_LINES
            || context
                .iter()
                .any(|row| row.len() > CONTEXT_BYTES || row.chars().count() > CONTEXT_WIDTH)
        {
            return Err("Invalid WSL search result".into());
        }
        let byte = |n| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
        results.hits.push(Hit {
            path: PathBuf::from(name),
            line,
            matched: byte(start)..byte(end),
            text,
            occurrences,
            context_start,
            context,
        });
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batches_filter_names_before_read_and_fail_closed() {
        let names = "中文 目录/a.txt\0../outside\0src/b.rs".as_bytes();
        let frame = [&(names.len() as u32).to_le_bytes()[..], names, &[0; 4]].concat();
        let mut out = Vec::new();
        let cancel = Cancel::default();
        filter_batches(
            &frame[..],
            &mut out,
            |p| p.ends_with("a.txt") || p.ends_with("outside"),
            &cancel,
        )
        .unwrap();
        assert_eq!(out, [1, 0, 0]);
        for bad in [&frame[..6], &[255u8; 4][..]] {
            assert!(filter_batches(bad, Vec::new(), |_| true, &cancel).is_err());
        }
        cancel.cancel();
        assert!(filter_batches(&frame[..], Vec::new(), |_| true, &cancel).is_err());
    }
    #[test]
    fn name_stream_rejects_unsafe_or_incomplete_responses() {
        let read =
            |bytes: &[u8]| read_names(bytes, names::Matcher::new("demo:2").unwrap(), |_| true);
        let found = read("中文/demo.rs\0src/demo\0\x002".as_bytes()).unwrap();
        assert_eq!(found.skipped, 2);
        assert_eq!(found.line, Some(1));
        assert_eq!(found.files[0].path, Path::new("src/demo"));
        for malformed in ["../demo\0\x000", "x/.git/demo\0\x000", "demo\0", "demo"] {
            assert!(read(malformed.as_bytes()).is_err());
        }
    }

    #[test]
    fn definition_paths_are_bounded_validated_and_have_no_previews() {
        let paths = (0..=ROWS)
            .map(|i| format!("中文/{i}.js"))
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&(paths, 3)).unwrap();
        let result = decode_definitions(&bytes).unwrap();
        assert!(result.truncated && result.hits.is_empty());
        assert_eq!(result.definition_paths.len(), ROWS);
        assert_eq!(result.definition_paths[0], Path::new("中文/0.js"));
        assert_eq!(result.skipped, 3);
        for bad in ["../escape", "/root", "src/.git/config", "C:stream", ""] {
            let data = serde_json::to_vec(&(vec![bad], 0)).unwrap();
            assert!(decode_definitions(&data).is_err());
        }
    }

    #[test]
    fn validates_linux_paths_and_converts_snippet_offsets() {
        let result =
            decode(r#"[[["中文 目录/file",2,"词 abc",2,5,1,1,["one","","three"]]],3]"#.as_bytes())
                .unwrap();
        assert_eq!(result.skipped, 3);
        assert!(!result.truncated);
        let hit = &result.hits[0];
        assert_eq!(&hit.text[hit.matched.clone()], "abc");
        for name in [
            "../escape",
            "/absolute",
            "C:stream",
            "a\\b",
            "a./b",
            ".git/index",
        ] {
            let data = serde_json::to_vec(&(vec![(name, 0, "x", 0, 1, 1, 0, [""])], 0)).unwrap();
            assert!(decode(&data).is_err());
        }
    }
}
