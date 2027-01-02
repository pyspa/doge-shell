//! Bounded fan-out for background PATH scans. Foreground lookups stay synchronous.
use super::{ExecutableScanFailure, scan_executables};
use std::collections::HashSet;

fn unique_paths(paths: &[String]) -> Vec<&String> {
    // Only identical spellings are redundant. Do not canonicalize through
    // symlinks or turn a failed directory into a successful one.
    let mut seen = HashSet::new();
    paths.iter().filter(|p| seen.insert(p.as_str())).collect()
}

pub(super) fn refresh_cached(paths: &[String]) -> anyhow::Result<Vec<String>> {
    scan_executables(&unique_paths(paths), true).map_err(Into::into)
}

pub(super) fn scan(paths: &[String]) -> Result<Vec<String>, ExecutableScanFailure> {
    let unique = unique_paths(paths);
    if unique.len() < 8 {
        return scan_executables(&unique, true);
    }
    // A large scan can still be running when the first key arrives. Keep
    // small PATHs at four lanes and bound larger scans by available CPUs.
    let limit = if unique.len() >= 32 { 8 } else { 4 };
    let lanes = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(limit);
    if lanes == 1 {
        return scan_executables(&unique, true);
    }
    std::thread::scope(|scope| {
        let mut chunks = unique.chunks(unique.len().div_ceil(lanes));
        let first = chunks.next().unwrap();
        let workers: Vec<_> = chunks
            .map(|chunk| {
                let handle = std::thread::Builder::new()
                    .spawn_scoped(scope, move || scan_executables(chunk, true));
                (chunk, handle)
            })
            .collect();
        let mut names = Vec::new();
        let mut failure = None;
        let others = workers.into_iter().map(|(chunk, handle)| match handle {
            Ok(worker) => worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            Err(_) => scan_executables(chunk, true),
        });
        for result in std::iter::once(scan_executables(first, true)).chain(others) {
            match result {
                Ok(part) => names.extend(part),
                Err(partial) => {
                    names.extend(partial.names);
                    failure.get_or_insert(partial.error);
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        match failure {
            Some(error) => Err(ExecutableScanFailure { names, error }),
            None => Ok(names),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn repeated_paths_are_scanned_once_in_first_seen_order() {
        let mut paths = vec![String::from("/bin"); 64];
        paths.insert(1, "/bin/".into());
        paths.insert(2, "/usr/bin".into());
        assert_eq!(unique_paths(&paths), vec![&paths[0], &paths[1], &paths[2]]);
    }

    #[test]
    fn parallel_scan_keeps_sorted_partial_results_and_first_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for i in 0..36 {
            let bin = dir.path().join(i.to_string());
            std::fs::create_dir(&bin).unwrap();
            let file = bin.join(format!("command-{}", i % 7));
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
            paths.push(bin.to_string_lossy().into_owned());
        }
        paths.push(paths[0].clone());
        assert_eq!(
            scan(&paths).unwrap(),
            scan_executables(&paths, true).unwrap()
        );
        assert_eq!(refresh_cached(&paths).unwrap(), scan(&paths).unwrap());
        paths.insert(1, "bad\0path".into());
        let cached = refresh_cached(&paths)
            .unwrap_err()
            .downcast::<ExecutableScanFailure>()
            .unwrap();
        let actual = scan(&paths).unwrap_err();
        let expected = scan_executables(&paths, true).unwrap_err();
        assert_eq!(cached.names, expected.names);
        assert_eq!(cached.error.kind(), expected.error.kind());
        assert_eq!(actual.names, expected.names);
        assert_eq!(actual.error.kind(), expected.error.kind());
    }
}
