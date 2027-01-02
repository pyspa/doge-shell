//! Destination identities for batch renames, including not-yet-created parents.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The caller has matched two names to one non-directory inode with more
/// than one link. Compare the names returned by the filesystem itself so a
/// case or normalization change on APFS still refers to the original entry.
/// Never follow a final symlink: distinct links can share the same referent.
pub(super) fn distinct_hard_link(
    source: &Path,
    target: &Path,
    meta: &std::fs::Metadata,
) -> Result<bool, String> {
    if meta.is_symlink() {
        return Ok(true);
    }
    let real_name = |path: &Path| {
        path.canonicalize()
            .map_err(|err| format!("Cannot resolve {}: {err}", path.display()))
    };
    Ok(real_name(source)? != real_name(target)?)
}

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
    sources: &super::Sources<'_>,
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
            let metadata = match entry.symlink_metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("Cannot inspect {}: {e}", entry.display())),
            };
            if sources.contains_key(&(metadata.dev(), metadata.ino())) {
                return Err(format!(
                    "Source is a parent of a target: {}",
                    entry.display()
                ));
            }
            if metadata.is_symlink() {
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
    fn unrelated_hard_link_allows_case_change_but_not_a_second_entry() {
        for (from, to) in [("a.txt", "A.txt"), ("aσ", "AΣ"), ("é.txt", "E\u{301}.TXT")] {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(from);
            let target = dir.path().join(to);
            let backup = dir.path().join("backup");
            fs::write(&source, "data").unwrap();
            fs::hard_link(&source, &backup).unwrap();
            let plan = [(source.clone(), target.clone())];
            assert!(
                check_rename_conflicts(&plan, true).is_ok(),
                "{from} -> {to}"
            );
            assert!(check_rename_conflicts(&[(source.clone(), backup)], true).is_err());
            if !target.exists() {
                // On a case-sensitive volume these two names can be distinct links.
                fs::hard_link(&source, &target).unwrap();
                assert!(check_rename_conflicts(&plan, true).is_err());
            }
        }
    }

    #[test]
    fn hard_linked_symlinks_are_compared_without_following_them() {
        use nix::fcntl::{AT_FDCWD, AtFlags};

        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let target = dir.path().join("target");
        fs::write(dir.path().join("file"), "data").unwrap();
        std::os::unix::fs::symlink("file", &source).unwrap();
        nix::unistd::linkat(AT_FDCWD, &source, AT_FDCWD, &target, AtFlags::empty()).unwrap();
        assert!(target.is_symlink());
        assert!(check_rename_conflicts(&[(source, target)], true).is_err());
    }

    #[test]
    fn targets_cannot_depend_on_a_directory_or_link_moved_in_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("folder")).unwrap();
        std::os::unix::fs::symlink("folder", at("link")).unwrap();
        fs::write(at("file"), "").unwrap();
        for force in [false, true] {
            for source in ["folder", "link"] {
                let ops = [
                    (at(source), at("moved")),
                    (at("file"), at("link/new/result")),
                ];
                assert!(check_rename_conflicts(&ops, force).is_err(), "{source}");
            }
            assert!(
                check_rename_conflicts(&[(at("folder"), at("folder/sub/new"))], force).is_err()
            );
            assert!(check_rename_conflicts(&[(at("folder"), at("other/new"))], force).is_ok());
        }
    }

    #[test]
    fn force_cannot_replace_a_directory_with_a_file_or_the_reverse() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        let file = dir.path().join("file");
        fs::create_dir(&folder).unwrap();
        fs::write(&file, "").unwrap();
        for (from, to) in [(&folder, &file), (&file, &folder)] {
            assert!(check_rename_conflicts(&[(from.clone(), to.clone())], true).is_err());
        }
    }

    #[test]
    fn force_can_only_replace_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("from");
        let target = dir.path().join("to");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        let ops = [(source, target.clone())];
        assert!(check_rename_conflicts(&ops, true).is_ok());
        fs::write(target.join("child"), "").unwrap();
        assert!(check_rename_conflicts(&ops, true).is_err());
    }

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
