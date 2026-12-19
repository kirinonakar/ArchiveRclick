//! Shared path validation, filesystem safety, and temporary-output handling.

use super::*;

pub(super) fn build_path(display: &str) -> ArchiveResult<PathBuf> {
    // Preserve roots and prefixes so extraction can reject absolute paths.
    let path = PathBuf::from(display.replace('\\', "/"));
    if path.as_os_str().is_empty() {
        return Err(ArchiveError::UnsafeEntryPath(display.to_owned()));
    }
    Ok(path)
}

pub(super) fn check_cancel(cancel: &CancellationToken) -> ArchiveResult<()> {
    if cancel.is_cancelled() {
        Err(ArchiveError::Cancelled)
    } else {
        Ok(())
    }
}

pub(super) fn checked_add_with_limit(
    total: u64,
    add: u64,
    limit: u64,
    subject: &str,
) -> ArchiveResult<u64> {
    let next = total
        .checked_add(add)
        .ok_or_else(|| ArchiveError::LimitExceeded(format!("{subject} overflow")))?;
    if next > limit {
        return Err(ArchiveError::LimitExceeded(format!(
            "{subject} exceeds the configured limit"
        )));
    }
    Ok(next)
}

pub(super) fn file_length(path: &Path) -> ArchiveResult<u64> {
    if let Some(paths) = split_volume_paths(path) {
        let mut total = 0u64;
        for part in paths {
            let length = fs::metadata(&part)
                .map(|metadata| metadata.len())
                .map_err(|error| ArchiveError::io(&part, error))?;
            total = total.checked_add(length).ok_or_else(|| {
                ArchiveError::LimitExceeded("split archive size overflow".to_owned())
            })?;
        }
        Ok(total)
    } else {
        fs::metadata(path)
            .map(|metadata| metadata.len())
            .map_err(|error| ArchiveError::io(path, error))
    }
}

pub(super) fn is_reparse(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub(super) fn same_windows_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

pub(super) fn stream_buffer_size(file_size: u64) -> usize {
    usize::try_from(file_size.min(STREAM_BUFFER_SIZE as u64))
        .unwrap_or(STREAM_BUFFER_SIZE)
        .max(MIN_STREAM_BUFFER_SIZE)
}

pub(super) fn temporary_path(parent: &Path, target: &Path) -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("output");
    parent.join(format!(
        ".{name}.archive-rclick-{}-{nonce}.tmp",
        std::process::id()
    ))
}

/// Moves `temp` onto `target`, replacing an existing file when present.
pub(super) fn install_temporary(root: &Path, temp: &Path, target: &Path) -> ArchiveResult<()> {
    crate::archive::libarchive::output::install_temporary(root, temp, target)
}

#[cfg(test)]
mod replacement_tests {
    use super::*;

    #[test]
    fn split_conflicts_preserve_base_and_isolated_parts() {
        let work = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(work.path()).unwrap();
        let target = root.join("out.zip");
        let temp = root.join("stage");
        fs::write(&temp, b"new").unwrap();
        for name in ["OUT.zip.002", "out.zip.1000", "out.zip"] {
            let original = root.join(name);
            fs::write(&original, b"original").unwrap();
            assert!(
                install_temporary_volumes(&root, std::slice::from_ref(&temp), &target).is_err()
            );
            assert_eq!(fs::read(&original).unwrap(), b"original");
            assert_eq!(fs::read(&temp).unwrap(), b"new");
            assert!(!root.join("out.zip.001").exists());
            fs::remove_file(original).unwrap();
        }
    }

    #[test]
    fn failed_split_publication_rolls_back_later_parts() {
        let work = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(work.path()).unwrap();
        let stage = root.join("stage");
        fs::create_dir(&stage).unwrap();
        let parts = [
            stage.join("missing"),
            stage.join("second"),
            stage.join("third"),
        ];
        for part in &parts[1..] {
            fs::write(part, b"new").unwrap();
        }
        let target = root.join("out.7z");
        assert!(install_temporary_volumes(&root, &parts, &target).is_err());
        for i in 1..=3 {
            assert!(!volume_part_path(&target, i).exists());
        }
        for part in &parts[1..] {
            assert_eq!(fs::read(part).unwrap(), b"new");
        }
    }

    #[test]
    fn replacement_retries_a_temporary_exclusive_lock() {
        use std::os::windows::fs::OpenOptionsExt;
        let work = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(work.path()).unwrap();
        let target = root.join("locked");
        let temp = root.join("new");
        fs::write(&target, b"before").unwrap();
        fs::write(&temp, b"after").unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&target)
            .unwrap();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(40));
            drop(lock);
        });
        install_temporary(&root, &temp, &target).unwrap();
        worker.join().unwrap();
        assert_eq!(fs::read(target).unwrap(), b"after");
    }

    #[test]
    fn failed_install_preserves_existing_file_and_success_replaces_it() {
        let work = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(work.path()).unwrap();
        let target = root.join("existing.txt");
        let temporary = root.join("temporary.txt");
        fs::write(&target, b"original").unwrap();
        // The original fallback deleted target even for a missing source.
        assert!(install_temporary(&root, &temporary, &target).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        fs::write(&temporary, b"replacement").unwrap();
        install_temporary(&root, &temporary, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"replacement");
        assert!(!temporary.exists());
    }
}

/// Even a lone .002 may be the user's only remaining copy. Never infer ownership
/// from a suffix. Check before compression and again just before publication.
pub(super) fn check_split_destination(root: &Path, target: &Path) -> ArchiveResult<()> {
    let conflict = |path: &Path| {
        ArchiveError::InvalidInput(format!(
            "Split archive output already exists: {}. Choose a new name.",
            path.display()
        ))
    };
    match fs::symlink_metadata(target) {
        Ok(_) => return Err(conflict(target)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(ArchiveError::io(target, e)),
    }
    let base = target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    for entry in fs::read_dir(root).map_err(|e| ArchiveError::io(root, e))? {
        let entry = entry.map_err(|e| ArchiveError::io(root, e))?;
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if let Some((stem, suffix)) = text.rsplit_once('.')
            && suffix.len() >= 3
            && suffix.bytes().all(|b| b.is_ascii_digit())
            && stem.to_lowercase() == base
        {
            return Err(conflict(&entry.path()));
        }
    }
    Ok(())
}

pub(super) fn install_temporary_volumes(
    root: &Path,
    temporary_paths: &[PathBuf],
    target: &Path,
) -> ArchiveResult<()> {
    use crate::archive::libarchive::output::move_output;
    if temporary_paths.is_empty() || temporary_paths.len() > u16::MAX as usize {
        return Err(ArchiveError::InvalidInput(
            "Invalid output volume count".into(),
        ));
    }
    check_split_destination(root, target)?;
    // Publish .001 last. No-replace moves also protect files appearing after
    // preflight. Roll back into the caller's staging area for normal cleanup.
    for i in (0..temporary_paths.len()).rev() {
        let destination = volume_part_path(target, i as u32 + 1);
        if let Err(error) = move_output(root, &temporary_paths[i], &destination, false) {
            let mut failures = Vec::new();
            for (j, temp) in temporary_paths.iter().enumerate().skip(i + 1) {
                let installed = volume_part_path(target, j as u32 + 1);
                if let Err(e) = move_output(root, &installed, temp, false) {
                    failures.push(format!("{} ({e})", installed.display()));
                }
            }
            if !failures.is_empty() {
                return Err(ArchiveError::SevenZip(format!(
                    "{error}. Could not roll back: {}",
                    failures.join(", ")
                )));
            }
            return Err(error);
        }
    }
    Ok(())
}
