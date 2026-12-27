//! Rebased GitInteractiveRebaseEntriesProvider / GitInteractiveRebaseUsingLog
//! (ce76b45). Offer a read-only plan for a bounded, verified linear history.
//! Git still generates the authoritative todo after the user accepts.
use super::{
    model::{
        Model,
        conversion::{self, Item},
    },
    prepare::Prepared,
    todo::{Command, Entry},
};
use crate::git::{Cancel, Repository, is_oid};
use std::sync::Arc;

pub struct Preview(pub(super) Model<Arc<Item>>);

/// Repositories with custom todo generation or message encoding keep the
/// existing sequence-editor path. Only query the keys relevant to the plan.
fn standard_config(repo: &Repository, token: &Cancel) -> bool {
    repo.text(
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^(core\.repositoryformatversion|rebase\.(updaterefs|rebasemerges|instructionformat)|i18n\.(commitencoding|logoutputencoding))$",
        ],
        token,
    )
    .is_ok_and(|config| {
        config.strip_suffix('\0').is_some_and(|entries| {
            entries.split('\0').all(|entry| {
                let Some((key, value)) = entry.split_once('\n') else {
                    return false;
                };
                match key {
                    "core.repositoryformatversion" => true,
                    "rebase.updaterefs" | "rebase.rebasemerges" => {
                        matches!(value.to_ascii_lowercase().as_str(), "false" | "off" | "0" | "no")
                    }
                    "i18n.commitencoding" | "i18n.logoutputencoding" => {
                        value.eq_ignore_ascii_case("utf-8") || value.eq_ignore_ascii_case("utf8")
                    }
                    _ => false,
                }
            })
        })
    })
}

impl Preview {
    /// None means use Git's editor, never permission to start a cancelled job.
    pub fn load(prepared: &Prepared, token: &Cancel) -> Option<Self> {
        // Root has a separate confirmation. Never skip that prompt.
        let base = prepared.base()?;
        let repo = prepared.repository();
        if token.cancelled() || !standard_config(&repo, token) {
            return None;
        }
        let log = repo
            .text(
                &[
                    "log",
                    "--no-decorate",
                    "--no-patch",
                    "--no-notes",
                    "--no-show-signature",
                    "--encoding=UTF-8",
                    "-z",
                    "--format=%H%x00%P%x00%s%x00%B",
                    "--max-count=256",
                    &format!("{base}..{}", prepared.head()),
                    "--",
                ],
                token,
            )
            .ok()?;
        let mut entries = Vec::new();
        let mut expected = prepared.head();
        let mut fields = log.strip_suffix('\0')?.split('\0');
        while let Some(id) = fields.next() {
            let parent = fields.next()?;
            let subject = fields.next()?;
            let message = fields.next()?;
            // Multiple parents, missing objects, and an incomplete walk must
            // never be interpreted as a shorter plan.
            if id != expected
                || !is_oid(parent)
                || ["fixup! ", "squash! ", "amend! "]
                    .iter()
                    .any(|p| subject.starts_with(p))
            {
                return None;
            }
            entries.push(Arc::new(Item {
                entry: Entry {
                    command: Command::Pick,
                    target: id.into(),
                    subject: subject.into(),
                },
                message: Some(message.into()),
            }));
            expected = parent;
        }
        if expected != base
            || entries.last()?.entry.target != prepared.target()
            || token.cancelled()
        {
            return None;
        }
        entries.reverse();
        Some(Self(conversion::from_entries(entries).ok()?))
    }
}
