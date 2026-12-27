//! Rebased ce76b45 GitCherryPickProcess.applyChanges uses -x for a whole
//! sequencer batch only if every commit has been published.
use super::*;
use std::collections::HashSet;

pub(super) fn validate_targets(
    repo: &Repository,
    ids: &[String],
    token: &Cancel,
) -> Result<(), String> {
    if ids.is_empty() || ids.iter().any(|id| !is_oid(id)) {
        return Err("Select commits to cherry-pick".into());
    }
    let mut expected = HashSet::with_capacity(ids.len());
    if ids
        .iter()
        .any(|id| !expected.insert(id.to_ascii_lowercase()))
    {
        return Err("Duplicate cherry-pick commit".into());
    }
    // Use stdin to avoid Windows command-line limits. Verify the returned
    // identities too, since rev-list can omit a non-commit object.
    let rows = repo.read_with_input(
        &[
            "rev-list",
            "--parents",
            "--no-walk=unsorted",
            "--stdin",
            "--",
        ]
        .map(OsStr::new),
        revisions(ids),
        token,
    )?;
    let malformed = "Could not verify all cherry-pick commits";
    for row in std::str::from_utf8(&rows).map_err(|_| malformed)?.lines() {
        let mut fields = row.split_ascii_whitespace();
        if !expected.remove(fields.next().ok_or(malformed)?) {
            return Err(malformed.into());
        }
        if fields.next().is_some_and(|parent| !is_oid(parent)) {
            return Err(malformed.into());
        }
        if fields.next().is_some() {
            return Err("Cherry-picking a merge commit requires a mainline parent".into());
        }
    }
    if !expected.is_empty() {
        return Err(malformed.into());
    }
    Ok(())
}

pub(super) fn revisions(ids: &[String]) -> Vec<u8> {
    let mut input = ids.join("\n").into_bytes();
    input.push(b'\n');
    input
}

impl Prepared {
    pub(super) fn all_published(&self, repo: &Repository, token: &Cancel) -> Result<bool, String> {
        if self.targets.is_empty() || self.targets.iter().any(|id| !is_oid(id)) {
            return Err("Select commits to cherry-pick".into());
        }
        if self.protected_refs.as_ref().is_some_and(Vec::is_empty) {
            return Ok(false);
        }
        let mut args = vec![
            "for-each-ref",
            "--format=%(refname)%09%(symref)%09%(objectname)",
        ];
        if let [id] = self.targets.as_slice() {
            args.extend(["--contains", id.as_str()]);
        }
        if self.protected_refs.is_some() {
            args.push("refs/remotes/");
        } else {
            args.extend(["refs/remotes/**/main", "refs/remotes/**/master"]);
        }
        let refs = repo.text(&args, token)?;
        let mut remotes = None;
        let mut tips = HashSet::new();
        for row in refs.lines() {
            let (name, rest) = row.split_once('\t').ok_or("Invalid remote ref")?;
            let (symref, tip) = rest.split_once('\t').ok_or("Invalid remote ref")?;
            let protected = if let Some(explicit) = &self.protected_refs {
                explicit.iter().any(|p| p == name)
            } else {
                if !symref.is_empty() {
                    continue;
                }
                // Match Pull's configured remote prefixes, including names
                // with slashes. Skip config entirely when no candidate exists.
                if remotes.is_none() {
                    remotes = Some(
                        repo.fetch_specs(token)?
                            .into_iter()
                            .map(|r| r.remote().to_owned())
                            .collect::<Vec<_>>(),
                    );
                }
                crate::pull::parse_remote_ref(name, remotes.as_deref().unwrap())
                    .is_some_and(|target| crate::published_commits::default_protected(&target))
            };
            if protected {
                if !is_oid(tip) {
                    return Err("Invalid protected remote tip".into());
                }
                if self.targets.len() == 1 {
                    return Ok(true); // for-each-ref already checked --contains
                }
                tips.insert(tip);
            }
        }
        if tips.is_empty() {
            return Ok(false);
        }
        // The union of selected histories minus the union of protected
        // histories is empty iff every selected commit is published.
        let mut input = revisions(&self.targets);
        for tip in tips {
            input.push(b'^');
            input.extend_from_slice(tip.as_bytes());
            input.push(b'\n');
        }
        let unpublished = repo.read_with_input(
            &["rev-list", "--max-count=1", "--stdin", "--"].map(OsStr::new),
            input,
            token,
        )?;
        Ok(unpublished.is_empty())
    }
}
