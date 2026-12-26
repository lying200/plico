//! Presentation classification only; Git diagnostics remain intact for details.
const MISSING_GIT: &str = "Git executable not found: ";

pub(crate) fn start_error(error: std::io::Error, directory: &std::path::Path) -> String {
    // A missing working directory also produces NotFound on some platforms.
    if error.kind() == std::io::ErrorKind::NotFound && directory.is_dir() {
        format!("{MISSING_GIT}{error}")
    } else {
        format!("Cannot start Git: {error}")
    }
}

pub fn is_missing_git(error: &str) -> bool {
    error.starts_with(MISSING_GIT)
}

pub fn is_ownership_error(error: &str) -> bool {
    error
        .lines()
        .any(|line| line.contains("fatal: detected dubious ownership in repository at "))
}

pub fn summary(error: &str) -> &'static str {
    if is_missing_git(error) {
        "Git not found. Install Git or check your PATH."
    } else if is_ownership_error(error) {
        "Git blocked this repository because its owner differs"
    } else {
        "Could not load repository data"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_git_is_distinct_from_an_unavailable_worktree_or_access_denied() {
        use std::{io::ErrorKind, path::Path};
        let missing = || std::io::Error::new(ErrorKind::NotFound, "process diagnostic");
        let message = super::start_error(missing(), Path::new("."));
        assert!(super::is_missing_git(&message));
        assert!(message.contains("process diagnostic"));
        assert!(super::summary(&message).contains("PATH"));
        for other in [
            super::start_error(missing(), Path::new("Cargo.toml")),
            super::start_error(ErrorKind::PermissionDenied.into(), Path::new(".")),
        ] {
            assert!(!super::is_missing_git(&other));
            assert_eq!(super::summary(&other), "Could not load repository data");
        }
    }
    #[test]
    fn ownership_diagnostic_is_classified_without_extracting_or_executing_commands() {
        let error = "fatal: detected dubious ownership in repository at '//wsl.localhost/host/home/user/repo'\nTo add an exception for this directory, call:\n\ngit config --global --add safe.directory 'repo'";
        assert!(super::is_ownership_error(error));
        assert!(!super::is_ownership_error("fatal: not a git repository"));
        assert!(!super::is_ownership_error(
            "commit mentions dubious ownership"
        ));
    }
}
