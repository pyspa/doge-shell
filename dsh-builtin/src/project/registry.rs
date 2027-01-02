//! Serialize project registry writers across shell sessions. Readers see the
//! previous or the new complete JSON file without waiting for a writer.
use anyhow::{Context, Result};
use dsh_types::Project;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(super) fn read(path: &Path) -> Result<Vec<Project>> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err.into()),
    }
}

pub(super) struct RegistryUpdate {
    path: PathBuf,
    _lock: File,
}

impl RegistryUpdate {
    pub(super) fn begin(path: &Path) -> Result<(Self, Vec<Project>)> {
        // Follow an existing config symlink before replacing its target.
        // A dangling link must not be silently replaced by a new registry.
        let path = if path.is_symlink() {
            path.canonicalize()
                .context("Cannot resolve project registry link")?
        } else {
            path.to_owned()
        };
        fs::create_dir_all(
            path.parent()
                .context("Missing project registry directory")?,
        )?;
        // The registry inode changes on every save. Keep the lock file stable.
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.lock().context("Cannot lock project registry")?;
        let projects = read(&path)?;
        Ok((Self { path, _lock: lock }, projects))
    }

    // Consume the lock before the caller emits output or runs chpwd hooks.
    pub(super) fn save(self, projects: &[Project]) -> Result<()> {
        // Atomic replacement only needs directory access. Keep the original
        // requirement that the caller can also write the existing registry.
        match File::options().write(true).open(&self.path) {
            Ok(file) => anyhow::ensure!(
                !file.metadata()?.permissions().readonly(),
                "Project registry is read-only"
            ),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        crate::atomic_write::write_atomic(
            &self.path,
            &serde_json::to_string_pretty(projects)?,
            true,
            "project registry",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_updates_preserve_all_successful_writes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("new/projects.json");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for i in 0..4 {
                let (path, barrier) = (&path, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    let (update, mut projects) = RegistryUpdate::begin(path).unwrap();
                    projects.push(Project::new(
                        i.to_string(),
                        path.with_file_name(i.to_string()),
                    ));
                    update.save(&projects).unwrap();
                });
            }
        });
        let mut names: Vec<_> = read(&path).unwrap().into_iter().map(|p| p.name).collect();
        names.sort();
        assert_eq!(names, ["0", "1", "2", "3"]);
    }

    #[test]
    fn lock_survives_replacement_and_readers_keep_a_complete_snapshot() {
        use std::io::Read;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("projects.json");
        fs::write(&path, "[]").unwrap();
        let mut previous = File::open(&path).unwrap();
        let (update, mut projects) = RegistryUpdate::begin(&path).unwrap();
        let contender = File::options()
            .write(true)
            .open(root.path().join("projects.json.lock"))
            .unwrap();
        assert!(matches!(
            contender.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        projects.push(Project::new("test".into(), root.path().to_owned()));
        update.save(&projects).unwrap();
        contender.try_lock().unwrap();
        let mut content = String::new();
        previous.read_to_string(&mut content).unwrap();
        assert_eq!(content, "[]");
        assert_eq!(read(&path).unwrap(), projects);
    }

    #[test]
    fn read_only_registry_cannot_be_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("projects.json");
        fs::write(&path, "[]").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let (update, mut projects) = RegistryUpdate::begin(&path).unwrap();
        projects.push(Project::new("test".into(), root.path().to_owned()));
        assert!(update.save(&projects).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[]");
        assert!(path.metadata().unwrap().permissions().readonly());
    }

    #[test]
    fn registry_links_and_invalid_data_are_preserved() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("projects.json");
        let target = root.path().join("real.json");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(RegistryUpdate::begin(&path).is_err());
        fs::write(&target, "broken").unwrap();
        assert!(RegistryUpdate::begin(&path).is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "broken");
        fs::write(&target, "[]").unwrap();
        let (update, mut projects) = RegistryUpdate::begin(&path).unwrap();
        projects.push(Project::new("test".into(), root.path().to_owned()));
        update.save(&projects).unwrap();
        assert!(path.is_symlink());
        assert_eq!(read(&target).unwrap(), projects);
    }
}
