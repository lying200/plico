//! Separate from the reusable Git session. No project commands, shell or UNC walk.
use super::*;
use crate::process_tree::ProcessTree;
use std::{
    io::Write,
    process::{Command, Stdio},
    time::Instant,
};

pub(super) fn search(
    distro: &str,
    path: &str,
    query: &str,
    masks: &[String],
    cancel: &Cancel,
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
    ))
    .map_err(|e| e.to_string())?;
    let mut writer = process.child.stdin.take().unwrap();
    let reader = process.child.stdout.take().unwrap();
    let worker = std::thread::spawn(move || -> io::Result<_> {
        writeln!(writer, "{input}")?;
        let mut bytes = Vec::new();
        reader.take(8 * 1024 * 1024).read_to_end(&mut bytes)?;
        Ok(bytes)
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
    let output = worker
        .join()
        .map_err(|_| "WSL reader failed")?
        .map_err(|e| e.to_string())?;
    decode(&output)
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
        if name.contains(['\\', ':', '\0'])
            || name
                .split('/')
                .any(|p| p.is_empty() || p.ends_with(['.', ' ']) || p.eq_ignore_ascii_case(".git"))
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
