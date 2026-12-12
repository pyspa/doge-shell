//! Destination identities for batch renames, including not-yet-created parents.

use std::path::{Path, PathBuf};

/// Resolve the longest existing directory prefix, leaving the final entry
/// alone: rename replaces a symlink itself, not the file it points to.
pub(super) fn resolve_parent(target: &Path) -> Result<PathBuf, String> {
    for prefix in target.ancestors().skip(1) {
        let directory = if prefix.as_os_str().is_empty() {
            Path::new(".")
        } else {
            prefix
        };
        match directory.canonicalize() {
            Ok(parent) => {
                let suffix = target.strip_prefix(prefix).expect("ancestor of target");
                return Ok(parent.join(suffix));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                // A dangling symlink may become live when a different move
                // creates a directory. It is not an ordinary missing parent.
                match directory.symlink_metadata() {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(format!("Cannot inspect {}: {e}", directory.display())),
                    Ok(_) => return Err(format!("Cannot resolve parent: {}", directory.display())),
                }
            }
            Err(err) => return Err(format!("Cannot resolve {}: {err}", directory.display())),
        }
    }
    Err(format!("Cannot resolve parent of {}", target.display()))
}

pub(super) fn check_ancestors(
    targets: &std::collections::HashMap<PathBuf, PathBuf>,
) -> Result<(), String> {
    let mut pending: Vec<_> = targets
        .keys()
        .filter_map(|target| target.parent().map(Path::to_owned))
        .collect();
    let mut seen = std::collections::HashSet::new();
    while let Some(path) = pending.pop() {
        for parent in path.ancestors() {
            if !seen.insert(parent.to_owned()) {
                break;
            }
            // An intermediate symlink can itself be overwritten through
            // another name for its directory. Check that entry before
            // following the link, even if the final destination is elsewhere.
            if parent.file_name().is_none() {
                continue;
            }
            let entry = resolve_parent(parent)?;
            if targets.contains_key(parent) || targets.contains_key(&entry) {
                return Err(format!(
                    "Target is also a parent of another target: {}",
                    parent.display()
                ));
            }
            // canonicalize skips intermediate links. Include each link's
            // own target and all its parents in the dependency check.
            if entry.is_symlink() {
                let link = entry
                    .read_link()
                    .map_err(|e| format!("Cannot read {}: {e}", entry.display()))?;
                pending.push(entry.parent().expect("entry has a filename").join(link));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::check_rename_conflicts;
    use std::fs;

    #[test]
    fn aliases_of_the_same_target_are_rejected_before_any_move() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("a")).unwrap();
        std::os::unix::fs::symlink("a", at("b")).unwrap();
        for name in ["a.txt", "b.txt", "a/result"] {
            fs::write(at(name), name).unwrap();
        }
        for suffix in ["result", "new/result"] {
            let ops = [
                (at("a.txt"), at("a").join(suffix)),
                (at("b.txt"), at("b").join(suffix)),
            ];
            assert!(
                check_rename_conflicts(&ops, true)
                    .unwrap_err()
                    .contains("Multiple files")
            );
        }
        assert!(!at("a/new").exists());
        let nested = [
            (at("a.txt"), at("a/new")),
            (at("b.txt"), at("b/new/result")),
        ];
        assert!(
            check_rename_conflicts(&nested, true)
                .unwrap_err()
                .contains("parent")
        );
    }

    #[test]
    fn dangling_parent_cannot_become_an_alias_during_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::os::unix::fs::symlink("a", at("b")).unwrap();
        fs::write(at("a.txt"), "").unwrap();
        fs::write(at("b.txt"), "").unwrap();
        let ops = [(at("a.txt"), at("a/result")), (at("b.txt"), at("b/result"))];
        assert!(check_rename_conflicts(&ops, true).is_err());
        assert!(!at("a").exists());
    }

    #[test]
    fn an_intermediate_link_may_be_a_target_through_another_alias() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("real")).unwrap();
        fs::create_dir(at("other")).unwrap();
        std::os::unix::fs::symlink("real", at("a")).unwrap();
        std::os::unix::fs::symlink("../other", at("real/link")).unwrap();
        fs::write(at("left"), "").unwrap();
        fs::write(at("right"), "").unwrap();
        let ops = [
            (at("left"), at("real/link")),
            (at("right"), at("a/link/result")),
        ];
        assert!(
            check_rename_conflicts(&ops, true)
                .unwrap_err()
                .contains("parent")
        );
    }

    #[test]
    fn a_target_cannot_replace_a_link_inside_another_links_destination() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("base")).unwrap();
        fs::create_dir(at("real")).unwrap();
        std::os::unix::fs::symlink("../real", at("base/a")).unwrap();
        std::os::unix::fs::symlink("base/a", at("b")).unwrap();
        fs::write(at("left"), "").unwrap();
        fs::write(at("right"), "").unwrap();
        let ops = [(at("left"), at("base/a")), (at("right"), at("b/result"))];
        assert!(
            check_rename_conflicts(&ops, true)
                .unwrap_err()
                .contains("parent")
        );
    }

    #[test]
    fn the_final_symlink_is_a_distinct_entry() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        fs::write(&target, "").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_ne!(
            super::resolve_parent(&link).unwrap(),
            super::resolve_parent(&target).unwrap()
        );
    }
}
