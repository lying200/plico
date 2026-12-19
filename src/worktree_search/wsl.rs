//! Separate from the reusable Git session. No project commands, shell or UNC walk.
use super::*;
use crate::process_tree::ProcessTree;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    time::Instant,
};

pub(super) fn search(
    distro: &str,
    path: &str,
    query: &str,
    masks: &[String],
    cancel: &Cancel,
    target: Target,
) -> Result<Results, String> {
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
            include_str!("scan.py"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut process = ProcessTree::spawn(&mut command).map_err(|e| e.to_string())?;
    let input = serde_json::to_string(&(
        path,
        query,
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
    ))
    .map_err(|e| e.to_string())?;
    let mut writer = process.child.stdin.take().unwrap();
    let reader = process.child.stdout.take().unwrap();
    let worker = std::thread::spawn(move || -> Result<Results, String> {
        writeln!(writer, "{input}").map_err(|e| e.to_string())?;
        if let Target::Files(matcher) = target {
            return read_names(BufReader::new(reader), matcher);
        }
        let mut bytes = Vec::new();
        reader
            .take(8 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        decode(&bytes)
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

fn invalid_path(name: &str) -> bool {
    name.contains(['\\', ':', '\0'])
        || name
            .split('/')
            .any(|p| p.is_empty() || p.ends_with(['.', ' ']) || p.eq_ignore_ascii_case(".git"))
}

// Linux enumerates and stats locally. Read NUL-delimited names in batches without
// storing a full directory listing. A final empty record precedes the skip count.
fn read_names(mut pipe: impl BufRead, mut matcher: names::Matcher) -> Result<Results, String> {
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
        matcher.consider(Path::new(name));
    }
    let mut count = String::new();
    pipe.take(32)
        .read_to_string(&mut count)
        .map_err(|e| e.to_string())?;
    Ok(matcher.finish(count.trim().parse().map_err(|_| WSL_FAILED)?))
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
    fn name_stream_rejects_unsafe_or_incomplete_responses() {
        let read = |bytes: &[u8]| read_names(bytes, names::Matcher::new("demo:2").unwrap());
        let found = read("中文/demo.rs\0src/demo\0\x002".as_bytes()).unwrap();
        assert_eq!(found.skipped, 2);
        assert_eq!(found.line, Some(1));
        assert_eq!(found.files[0].path, Path::new("src/demo"));
        for malformed in ["../demo\0\x000", "x/.git/demo\0\x000", "demo\0", "demo"] {
            assert!(read(malformed.as_bytes()).is_err());
        }
    }

    #[test]
    fn validates_linux_paths_and_converts_snippet_offsets() {
        let result =
            decode(r#"[[["中文 目录/file",2,"词 abc",2,5,1,1,["one","","three"]]],0]"#.as_bytes())
                .unwrap();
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
