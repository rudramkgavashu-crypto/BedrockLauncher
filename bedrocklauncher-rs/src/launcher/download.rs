//! Download planning and resumable transfers.
//!
//! A download is described by a [`DownloadJob`] whose [`DownloadProgress`] report can be
//! captured for the UI. Transfers are resumable (`.part` file + byte offset) and verify the final
//! size, which is what the launcher relies on for multi-gigabyte GDK packages.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::util::fs;

/// Bytes transferred so far, and where to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DownloadProgress {
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub file_name: String,
    pub url: String,
}

impl DownloadProgress {
    /// Completion in the range `0.0..=1.0`. Unknown totals report `0.0`.
    pub fn fraction(&self) -> f64 {
        if self.bytes_total == 0 {
            0.0
        } else {
            (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0)
        }
    }

    pub fn percent(&self) -> f64 {
        self.fraction() * 100.0
    }

    /// For the progress bar: `42% (1.20 GB / 2.80 GB)`.
    pub fn describe(&self) -> String {
        let size = |bytes: u64| crate::util::fs::format_size(bytes);
        format!(
            "{:.0}% ({} / {}) {}",
            self.percent(),
            size(self.bytes_done),
            size(self.bytes_total),
            self.file_name
        )
    }

    pub fn is_complete(&self) -> bool {
        self.bytes_total > 0 && self.bytes_done >= self.bytes_total
    }
}

/// Receives progress updates.
pub trait ProgressSink: Send + Sync {
    fn update(&self, progress: &DownloadProgress);
}

/// Ignores progress (tests and headless operations).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn update(&self, _progress: &DownloadProgress) {}
}

/// Keeps every update in a vector.
#[derive(Debug, Default)]
pub struct RecordingProgress {
    updates: std::sync::Mutex<Vec<DownloadProgress>>,
}

impl RecordingProgress {
    pub fn new() -> RecordingProgress {
        RecordingProgress::default()
    }

    pub fn updates(&self) -> Vec<DownloadProgress> {
        self.updates
            .lock()
            .map(|updates| updates.clone())
            .unwrap_or_default()
    }

    pub fn last(&self) -> Option<DownloadProgress> {
        self.updates().last().cloned()
    }
}

impl ProgressSink for RecordingProgress {
    fn update(&self, progress: &DownloadProgress) {
        if let Ok(mut updates) = self.updates.lock() {
            updates.push(progress.clone());
        }
    }
}

/// One chunk of a transfer, produced by a [`ChunkSource`].
#[derive(Debug)]
pub struct Chunk {
    pub bytes: Vec<u8>,
    /// Total size when known.
    pub total: Option<u64>,
}

/// Supplies the bytes of a transfer.
///
/// The binary implements this over its HTTP transport. Tests use [`memory_source`].
pub trait ChunkSource {
    /// Bytes starting at `offset`; returns `None` when the transfer is complete.
    fn chunk(&self, offset: u64, max: usize) -> Result<Option<Chunk>>;
}

/// A `ChunkSource` over an in-memory buffer.
#[derive(Debug)]
pub struct MemorySource {
    bytes: Vec<u8>,
    chunk_size: usize,
}

impl ChunkSource for MemorySource {
    fn chunk(&self, offset: u64, max: usize) -> Result<Option<Chunk>> {
        let start = offset as usize;
        if start >= self.bytes.len() {
            return Ok(None);
        }
        let end = (start + max.min(self.chunk_size)).min(self.bytes.len());
        Ok(Some(Chunk {
            bytes: self.bytes[start..end].to_vec(),
            total: Some(self.bytes.len() as u64),
        }))
    }
}

/// In-memory chunk source of `bytes`, handing out `chunk_size` bytes at a time.
pub fn memory_source(bytes: impl Into<Vec<u8>>, chunk_size: usize) -> MemorySource {
    MemorySource {
        bytes: bytes.into(),
        chunk_size: chunk_size.max(1),
    }
}

/// A chunk source that fails after `ok_chunks` successful reads.
#[derive(Debug)]
pub struct FlakySource {
    inner: MemorySource,
    remaining_chunks: std::sync::Mutex<usize>,
}

impl FlakySource {
    pub fn new(inner: MemorySource, ok_chunks: usize) -> FlakySource {
        FlakySource {
            inner,
            remaining_chunks: std::sync::Mutex::new(ok_chunks),
        }
    }
}

impl ChunkSource for FlakySource {
    fn chunk(&self, offset: u64, max: usize) -> Result<Option<Chunk>> {
        let mut remaining = self
            .remaining_chunks
            .lock()
            .map_err(|_| Error::network("the flaky source is poisoned"))?;
        if *remaining == 0 {
            return Err(Error::network("the connection was reset"));
        }
        *remaining -= 1;
        self.inner.chunk(offset, max)
    }
}

/// Describes a download destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadJob {
    pub url: String,
    pub destination: PathBuf,
    /// Expected size when known; mismatches are reported after transfer.
    pub expected_size: Option<u64>,
    /// Keep the `.part` file if the transfer is interrupted so it can resume.
    pub resumable: bool,
}

impl DownloadJob {
    pub fn new(url: impl Into<String>, destination: impl Into<PathBuf>) -> DownloadJob {
        DownloadJob {
            url: url.into(),
            destination: destination.into(),
            expected_size: None,
            resumable: true,
        }
    }

    pub fn with_size(mut self, size: u64) -> DownloadJob {
        self.expected_size = Some(size);
        self
    }

    /// `file.part` next to the destination.
    pub fn part_path(&self) -> PathBuf {
        let mut name = self
            .destination
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(".part");
        self.destination.with_file_name(name)
    }

    /// Bytes already on disk from a previous attempt.
    pub fn resume_offset(&self) -> u64 {
        if !self.resumable {
            return 0;
        }
        match std::fs::metadata(self.part_path()) {
            Ok(metadata) => metadata.len(),
            Err(_) => 0,
        }
    }
}

/// Outcome of a completed transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub bytes: u64,
    pub destination: PathBuf,
    pub resumed_from: u64,
    pub elapsed: Duration,
}

impl DownloadOutcome {
    pub fn bytes_per_second(&self) -> f64 {
        let seconds = self.elapsed.as_secs_f64();
        if seconds <= 0.0 {
            0.0
        } else {
            self.bytes as f64 / seconds
        }
    }

    /// `Downloaded 2.80 GB in 1 min 3 s (45.0 MB/s)`.
    pub fn describe(&self) -> String {
        format!(
            "Downloaded {} in {} ({})",
            crate::util::fs::format_size(self.bytes),
            crate::net::http::format_elapsed(self.elapsed.as_secs_f64()),
            crate::net::http::format_speed(self.bytes_per_second())
        )
    }
}

/// Downloads `job` from `source` into `job.destination`, resuming a `.part` file when present.
pub fn download(
    job: &DownloadJob,
    source: &dyn ChunkSource,
    progress: &dyn ProgressSink,
    chunk_size: usize,
    max_chunks: usize,
) -> Result<DownloadOutcome> {
    let started = Instant::now();
    let resumed_from = job.resume_offset();

    if let Some(parent) = job.destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let part_path = job.part_path();
    let mut file = if resumed_from > 0 {
        OpenOptions::new()
            .append(true)
            .open(&part_path)
            .map_err(|error| {
                Error::io(format!("could not resume {}", part_path.display()), error)
            })?
    } else {
        File::create(&part_path).map_err(|error| {
            Error::io(format!("could not create {}", part_path.display()), error)
        })?
    };

    let mut offset = resumed_from;
    let mut total = job.expected_size.unwrap_or(0);
    let file_name = job
        .destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();

    progress.update(&DownloadProgress {
        bytes_done: offset,
        bytes_total: total,
        file_name: file_name.clone(),
        url: job.url.clone(),
    });

    let mut chunks = 0usize;
    loop {
        let chunk = source
            .chunk(offset, chunk_size)
            .map_err(|error| error.context(format!("could not download {}", job.url)))?;
        let chunk = match chunk {
            Some(chunk) => chunk,
            None => break,
        };
        if chunk.bytes.is_empty() {
            break;
        }
        if let Some(reported) = chunk.total {
            total = reported;
        }
        file.write_all(&chunk.bytes).map_err(|error| {
            Error::io(format!("could not write {}", part_path.display()), error)
        })?;
        offset += chunk.bytes.len() as u64;
        chunks += 1;

        progress.update(&DownloadProgress {
            bytes_done: offset,
            bytes_total: total,
            file_name: file_name.clone(),
            url: job.url.clone(),
        });

        if chunks >= max_chunks {
            return Err(Error::network(format!(
                "{} exceeded the download chunk limit",
                job.url
            )));
        }
    }

    file.flush()
        .map_err(|error| Error::io(format!("could not flush {}", part_path.display()), error))?;
    drop(file);

    if total > 0 && offset < total {
        return Err(Error::network(format!(
            "{} ended after {} of {} bytes; the partial file is kept for resuming",
            job.url, offset, total
        )));
    }
    if let Some(expected) = job.expected_size {
        if offset != expected {
            return Err(Error::network(format!(
                "{} has {} bytes but {} were expected",
                job.url, offset, expected
            )));
        }
    }

    // Move the finished file into place. Windows refuses to rename over an existing file, so a
    // previous (possibly partial) destination is removed first.
    fs::remove_file_if_exists(&job.destination)?;
    std::fs::rename(&part_path, &job.destination).map_err(|error| {
        Error::io(
            format!(
                "could not move {} to {}",
                part_path.display(),
                job.destination.display()
            ),
            error,
        )
    })?;

    Ok(DownloadOutcome {
        bytes: offset,
        destination: job.destination.clone(),
        resumed_from,
        elapsed: started.elapsed(),
    })
}

/// Verifies that `path` has the expected size (when given) and returns it.
pub fn verify_file(path: &Path, expected_size: Option<u64>) -> Result<u64> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| Error::io(format!("could not inspect {}", path.display()), error))?;
    let length = metadata.len();
    if let Some(expected) = expected_size {
        if length != expected {
            return Err(Error::state(format!(
                "{} is {} bytes but {} were expected",
                path.display(),
                length,
                expected
            )));
        }
    }
    Ok(length)
}

/// Copies a file with progress reporting (used for the "keep appx" backup step).
pub fn copy_with_progress(
    source: &Path,
    destination: &Path,
    progress: &dyn ProgressSink,
    chunk_size: usize,
) -> Result<u64> {
    let mut input = File::open(source)
        .map_err(|error| Error::io(format!("could not open {}", source.display()), error))?;
    let total = input.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut output = File::create(destination)
        .map_err(|error| Error::io(format!("could not create {}", destination.display()), error))?;

    let mut buffer = vec![0u8; chunk_size.max(1)];
    let mut done = 0u64;
    let file_name = destination
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(|error| Error::io(format!("could not read {}", source.display()), error))?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read]).map_err(|error| {
            Error::io(format!("could not write {}", destination.display()), error)
        })?;
        done += read as u64;
        progress.update(&DownloadProgress {
            bytes_done: done,
            bytes_total: total,
            file_name: file_name.clone(),
            url: String::new(),
        });
    }
    output
        .flush()
        .map_err(|error| Error::io(format!("could not flush {}", destination.display()), error))?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "bedrocklauncher-download-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn downloads_write_the_destination() {
        let root = scratch("basic");
        let job = DownloadJob::new("https://example.com/a.bin", root.join("a.bin"));
        let progress = RecordingProgress::new();
        let source = memory_source(b"hello world".to_vec(), 4);

        let outcome = download(&job, &source, &progress, 4, 100).unwrap();
        assert_eq!(outcome.bytes, 11);
        assert_eq!(outcome.resumed_from, 0);
        assert_eq!(
            std::fs::read_to_string(root.join("a.bin")).unwrap(),
            "hello world"
        );
        assert!(!job.part_path().exists());

        let updates = progress.updates();
        assert!(updates.len() >= 3);
        assert!(updates.last().unwrap().is_complete());
        assert_eq!(updates.last().unwrap().fraction(), 1.0);
        assert!(outcome.describe().contains("Downloaded"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn interrupted_downloads_resume() {
        let root = scratch("resume");
        let job = DownloadJob::new("https://example.com/b.bin", root.join("b.bin"));
        let payload = b"0123456789".to_vec();

        let flaky = FlakySource::new(memory_source(payload.clone(), 4), 1);
        let error = download(&job, &flaky, &NoProgress, 4, 100).unwrap_err();
        assert!(error.to_string().contains("could not download"));
        assert!(job.part_path().exists());
        assert_eq!(job.resume_offset(), 4);

        // `memory_source` already honours the offset it is given, which is 4 after the resume.
        let source = memory_source(payload.clone(), 4);
        let outcome = download(&job, &source, &NoProgress, 4, 100).unwrap();
        assert_eq!(outcome.resumed_from, 4);
        assert_eq!(
            std::fs::read_to_string(root.join("b.bin")).unwrap(),
            "0123456789"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn truncation_is_reported_and_partial_files_kept() {
        let root = scratch("truncated");
        let job = DownloadJob::new("https://example.com/c.bin", root.join("c.bin")).with_size(100);
        let source = memory_source(b"short".to_vec(), 16);
        let error = download(&job, &source, &NoProgress, 16, 100).unwrap_err();
        assert!(
            error.to_string().contains("expected") || error.to_string().contains("ended after")
        );
        assert!(job.part_path().exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn size_verification() {
        let root = scratch("verify");
        let file = root.join("f.bin");
        crate::util::fs::write_atomic(&file, "abc").unwrap();
        assert_eq!(verify_file(&file, Some(3)).unwrap(), 3);
        assert!(verify_file(&file, Some(4)).is_err());
        assert!(verify_file(&root.join("absent"), None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copies_report_progress() {
        let root = scratch("copy");
        let source = root.join("src.bin");
        let destination = root.join("nested/dst.bin");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&source, vec![7u8; 100]).unwrap();
        let progress = RecordingProgress::new();
        assert_eq!(
            copy_with_progress(&source, &destination, &progress, 16).unwrap(),
            100
        );
        assert_eq!(std::fs::read(&destination).unwrap().len(), 100);
        assert_eq!(progress.last().unwrap().bytes_done, 100);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn progress_rendering() {
        let progress = DownloadProgress {
            bytes_done: 512,
            bytes_total: 1024,
            file_name: "a.msixvc".to_owned(),
            url: String::new(),
        };
        assert_eq!(progress.percent(), 50.0);
        assert!(progress.describe().starts_with("50%"));
        let unknown = DownloadProgress::default();
        assert_eq!(unknown.fraction(), 0.0);
        assert!(!unknown.is_complete());
    }
}
