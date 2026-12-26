use super::*;
use std::collections::VecDeque;

// Bound a single recursive action even when all directories are empty.
const MAX_READS: usize = 256;

impl Project {
    /// Only inspect the first visible child. Errors leave the expander available
    /// so an explicit open can report them through the normal directory loader.
    pub fn is_empty_directory(&self, relative: &Path, cancel: &Cancel) -> Result<bool> {
        for item in fs::read_dir(self.resolve(relative, cancel)?)? {
            check_cancel(cancel)?;
            if !hidden_in_project(&item?.file_name()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Read disjoint, closed branches. Never consume a continuation on behalf
    /// of the user or replace pages already visible in the tree.
    pub fn expand_folders(
        &self,
        closed: Vec<PathBuf>,
        recursive: bool,
        mut remaining: usize,
        cancel: &Cancel,
    ) -> Result<RefreshedTree> {
        let mut tree = RefreshedTree::default();
        let mut queue = VecDeque::from(closed);
        let mut reads = 0;
        while let Some(path) = queue.pop_front() {
            check_cancel(cancel)?;
            if reads == MAX_READS {
                tree.paused = true;
                break;
            }
            reads += 1;
            let page = match self.children_page(&path, None, cancel) {
                Ok(page) => page,
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    tree.error.get_or_insert(error);
                    continue;
                }
            };
            if page.entries.len() > remaining {
                tree.limited = true;
                break;
            }
            remaining -= page.entries.len();
            let sole = page.next.is_none() && page.entries.len() == 1;
            for entry in &page.entries {
                let name = entry.path.file_name().unwrap_or_default();
                let follow = recursive || (sole && !name.as_encoded_bytes().starts_with(b"."));
                if entry.kind == Kind::Directory && follow {
                    queue.push_back(entry.path.clone());
                }
            }
            if let Some(cursor) = page.next {
                tree.cursors.insert(path.clone(), cursor);
            }
            tree.directories.insert(path, page.entries);
        }
        check_cancel(cancel)?;
        Ok(tree)
    }
}
