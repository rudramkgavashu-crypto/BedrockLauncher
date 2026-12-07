//! File system helpers shared by the settings, profile and cache layers.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Reads a UTF-8 text file, mapping the failure into a [`Error`] with context.
pub fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    fs::read_to_string(path)
        .map_err(|error| Error::io(format!("could not read {}", path.display()), error))
}

/// Reads a UTF-8 text file, returning `None` when it does not exist.
pub fn read_to_string_if_exists(path: impl AsRef<Path>) -> Result<Option<String>> {
    let path = path.as_ref();
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(
            format!("could not read {}", path.display()),
            error,
        )),
    }
}

/// Creates a directory and every missing parent.
pub fn create_dir_all(path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    fs::create_dir_all(path)
        .map_err(|error| Error::io(format!("could not create {}", path.display()), error))
}

/// Writes a file atomically: the content goes to `<path>.tmp` first and is then renamed, so a
/// crash never leaves a half-written settings or profile file behind.
pub fn write_atomic(path: impl AsRef<Path>, contents: &str) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all(parent)?;
        }
    }

    let temporary = temporary_path(path);
    {
        let mut file = fs::File::create(&temporary).map_err(|error| {
            Error::io(format!("could not create {}", temporary.display()), error)
        })?;
        file.write_all(contents.as_bytes()).map_err(|error| {
            Error::io(format!("could not write {}", temporary.display()), error)
        })?;
        file.sync_all().map_err(|error| {
            Error::io(format!("could not flush {}", temporary.display()), error)
        })?;
    }

    // Windows `rename` refuses to replace an existing file, so the destination is removed first.
    // The window in which the file is absent is a single syscall wide; the content itself was
    // already flushed to the temporary file, so a crash cannot lose data.
    if path.exists() {
        if let Err(error) = fs::remove_file(path) {
            let _ = fs::remove_file(&temporary);
            return Err(Error::io(
                format!("could not replace {}", path.display()),
                error,
            ));
        }
    }

    fs::rename(&temporary, path).map_err(|error| {
        // Best effort cleanup; the original error is what matters.
        let _ = fs::remove_file(&temporary);
        Error::io(format!("could not replace {}", path.display()), error)
    })
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Deletes a file if it exists. Missing files are not an error.
pub fn remove_file_if_exists(path: impl AsRef<Path>) -> Result<bool> {
    let path = path.as_ref();
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::io(
            format!("could not delete {}", path.display()),
            error,
        )),
    }
}

/// Copies a file, creating the destination directory if needed.
pub fn copy(source: impl AsRef<Path>, destination: impl AsRef<Path>) -> Result<()> {
    let source = source.as_ref();
    let destination = destination.as_ref();
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            create_dir_all(parent)?;
        }
    }
    fs::copy(source, destination).map(|_| ()).map_err(|error| {
        Error::io(
            format!(
                "could not copy {} to {}",
                source.display(),
                destination.display()
            ),
            error,
        )
    })
}

/// Total size of all regular files below `path`, in bytes. Missing directories report `0`.
pub fn directory_size(path: impl AsRef<Path>) -> u64 {
    fn walk(path: &Path, total: &mut u64) {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => continue,
            };
            if file_type.is_dir() {
                walk(&entry.path(), total);
            } else if file_type.is_file() {
                if let Ok(metadata) = entry.metadata() {
                    *total = total.saturating_add(metadata.len());
                }
            }
        }
    }

    let mut total = 0;
    walk(path.as_ref(), &mut total);
    total
}

/// Formats a byte count the way the launcher UI shows installation sizes.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if value.fract() == 0.0 {
        format!("{}", value as u64)
    } else {
        format!("{value:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    };
    format!("{} {}", text, UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn scratch(name: &str) -> PathBuf {
        let mut path = env::temp_dir();
        path.push(format!(
            "bedrocklauncher-test-{}-{}",
            std::process::id(),
            name
        ));
        let _ = fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn writes_and_reads_atomically() {
        let root = scratch("atomic");
        let file = root.join("nested/settings.json");
        write_atomic(&file, "{\"a\":1}").unwrap();
        assert_eq!(read_to_string(&file).unwrap(), "{\"a\":1}");
        assert!(!root.join("nested/settings.json.tmp").exists());
        write_atomic(&file, "{\"a\":2}").unwrap();
        assert_eq!(read_to_string(&file).unwrap(), "{\"a\":2}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_files_are_reported_as_none() {
        let root = scratch("missing");
        assert_eq!(read_to_string_if_exists(root.join("nope")).unwrap(), None);
        assert!(!remove_file_if_exists(root.join("nope")).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn directory_size_walks_children() {
        let root = scratch("size");
        write_atomic(root.join("a.txt"), "12345").unwrap();
        write_atomic(root.join("sub/b.txt"), "123").unwrap();
        assert_eq!(directory_size(&root), 8);
        assert_eq!(directory_size(root.join("absent")), 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5 MB");
        assert_eq!(
            format_size(3 * 1024 * 1024 * 1024 + 512 * 1024 * 1024),
            "3.5 GB"
        );
    }
}
