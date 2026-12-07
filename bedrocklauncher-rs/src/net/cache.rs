//! A persistent cache for remote documents.
//!
//! The launcher must start even when the network is down: catalogue refreshes fall back to the
//! last good copy. Each document is stored under a hashed file name next to a small JSON metadata
//! record so the age of the copy can be reported to the user.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::net::http::{HttpResponse, Transport};
use crate::util::json::Json;
use crate::util::{fs, hash, Timestamp};

/// One cached document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedDocument {
    pub url: String,
    pub body: String,
    pub fetched_at: Timestamp,
    /// HTTP validators from the original response, used by [`RemoteCache::fetch`].
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl CachedDocument {
    pub fn age_seconds(&self) -> i64 {
        Timestamp::now()
            .seconds()
            .saturating_sub(self.fetched_at.seconds())
    }

    /// True when the copy is older than `max_age_seconds`.
    pub fn is_stale(&self, max_age_seconds: i64) -> bool {
        self.age_seconds() > max_age_seconds
    }
}

/// Directory-backed cache.
#[derive(Debug, Clone)]
pub struct RemoteCache {
    root: PathBuf,
}

impl RemoteCache {
    pub fn new(root: impl Into<PathBuf>) -> RemoteCache {
        RemoteCache { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn file_stem(url: &str) -> String {
        hash::stable_uuid(url).replace('-', "")
    }

    fn document_path(&self, url: &str) -> PathBuf {
        self.root.join(format!("{}.cache", Self::file_stem(url)))
    }

    /// Reads a cached document, or `None` when it is absent or corrupt.
    ///
    /// The file starts with the byte length of the metadata JSON, so the body can contain any
    /// bytes at all (a newline or even invalid UTF-8) without ambiguity.
    pub fn get(&self, url: &str) -> Option<CachedDocument> {
        let raw = std::fs::read(self.document_path(url)).ok()?;
        decode(&raw)
    }

    /// Stores a document.
    pub fn put(&self, document: &CachedDocument) -> Result<()> {
        fs::create_dir_all(&self.root)?;
        let meta = crate::util::json::object([
            ("url", Json::from(document.url.as_str())),
            ("fetchedAt", Json::from(document.fetched_at.to_iso8601())),
            ("etag", Json::from(document.etag.clone())),
            ("lastModified", Json::from(document.last_modified.clone())),
        ]);
        let encoded = encode(&meta.to_compact(), &document.body);
        fs::create_dir_all(&self.root)?;
        let path = self.document_path(&document.url);
        let temporary = path.with_extension("cache.tmp");
        std::fs::write(&temporary, encoded).map_err(|error| {
            crate::error::Error::io(format!("could not write {}", temporary.display()), error)
        })?;
        std::fs::rename(&temporary, &path).map_err(|error| {
            crate::error::Error::io(format!("could not replace {}", path.display()), error)
        })
    }

    pub fn remove(&self, url: &str) -> Result<()> {
        fs::remove_file_if_exists(self.document_path(url))?;
        Ok(())
    }

    /// Fetches `url` through `transport`, caching successful responses.
    ///
    /// Returns the document and whether it came from the cache because the network failed. A
    /// transport error with a cached copy is not an error: the launcher keeps working offline and
    /// reports the copy as stale. Only when nothing is cached is the transport error returned.
    pub fn fetch(&self, transport: &dyn Transport, url: &str) -> Result<(CachedDocument, bool)> {
        match transport.fetch(url) {
            Ok(response) => {
                if response.status == 304 {
                    // Not modified: the cached body is still current, just re-date it.
                    if let Some(mut cached) = self.get(url) {
                        cached.fetched_at = Timestamp::now();
                        let _ = self.put(&cached);
                        return Ok((cached, false));
                    }
                    return Err(crate::error::Error::network(format!(
                        "{url} answered 304 but nothing is cached"
                    )));
                }
                let document = from_response(url, &response)
                    .map_err(|error| error.context(format!("reading {url}")))?;
                // A cache failure must not fail the request: the document is already in memory.
                let _ = self.put(&document);
                Ok((document, false))
            }
            Err(error) => match self.get(url) {
                Some(cached) => {
                    crate::log::warn(format!(
                        "{url} is unavailable ({error}); using the cached copy"
                    ));
                    Ok((cached, true))
                }
                None => Err(error.context(format!("fetching {url}"))),
            },
        }
    }
}

/// Encodes a document: a 4-byte little-endian metadata length, the metadata, then the body.
fn encode(meta: &str, body: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + meta.len() + body.len());
    out.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    out.extend_from_slice(meta.as_bytes());
    out.extend_from_slice(body.as_bytes());
    out
}

/// Decodes a document written by [`encode`].
fn decode(raw: &[u8]) -> Option<CachedDocument> {
    if raw.len() < 4 {
        return None;
    }
    let meta_len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
    let meta_end = 4usize.checked_add(meta_len)?;
    let meta_text = std::str::from_utf8(raw.get(4..meta_end)?).ok()?;
    let body = std::str::from_utf8(raw.get(meta_end..)?).ok()?;
    let meta = Json::parse(meta_text).ok()?;
    Some(CachedDocument {
        url: meta.str_or("url", "").ok()?.to_owned(),
        fetched_at: meta
            .opt_str("fetchedAt")
            .ok()
            .flatten()
            .and_then(Timestamp::parse_iso8601)
            .unwrap_or(Timestamp::EPOCH),
        etag: meta.opt_str("etag").ok().flatten().map(str::to_owned),
        last_modified: meta
            .opt_str("lastModified")
            .ok()
            .flatten()
            .map(str::to_owned),
        body: body.to_owned(),
    })
}

/// Convenience: wrap a plain body in a document (used by tests and the offline catalogue).
pub fn document(url: &str, body: impl Into<String>) -> CachedDocument {
    CachedDocument {
        url: url.to_owned(),
        body: body.into(),
        fetched_at: Timestamp::now(),
        etag: None,
        last_modified: None,
    }
}

/// Turns a raw transport response into a document without touching the disk.
pub fn from_response(url: &str, response: &HttpResponse) -> Result<CachedDocument> {
    Ok(CachedDocument {
        url: url.to_owned(),
        body: response.body_text()?,
        fetched_at: Timestamp::now(),
        etag: response.header("etag").map(str::to_owned),
        last_modified: response.header("last-modified").map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::http::ScriptedTransport;

    fn scratch(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "bedrocklauncher-cache-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&path);
        path
    }

    #[test]
    fn stores_and_reads_documents() {
        let root = scratch("store");
        let cache = RemoteCache::new(&root);
        let doc = document("https://example.com/news.json", "{\"a\":1}");
        cache.put(&doc).unwrap();
        let loaded = cache.get("https://example.com/news.json").unwrap();
        assert_eq!(loaded.body, "{\"a\":1}");
        assert_eq!(loaded.url, doc.url);
        assert!(!loaded.is_stale(60));
        assert!(loaded.is_stale(-1));
        cache.remove("https://example.com/news.json").unwrap();
        assert!(cache.get("https://example.com/news.json").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fetch_caches_and_falls_back() {
        let root = scratch("fetch");
        let cache = RemoteCache::new(&root);
        let transport = ScriptedTransport::new();
        let url = "https://example.com/v.json";
        transport.ok(url, "first");
        let (doc, stale) = cache.fetch(&transport, url).unwrap();
        assert_eq!(doc.body, "first");
        assert!(!stale);

        // The transport now fails; the cached copy is served instead.
        transport.fail(url, "offline");
        let (doc, stale) = cache.fetch(&transport, url).unwrap();
        assert_eq!(doc.body, "first");
        assert!(stale);

        // Nothing cached and no transport -> error.
        assert!(cache
            .fetch(&transport, "https://example.com/other")
            .is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn not_modified_refreshes_the_copy() {
        let root = scratch("304");
        let cache = RemoteCache::new(&root);
        let transport = ScriptedTransport::new();
        let url = "https://example.com/x.json";
        transport.ok(url, "body");
        cache.fetch(&transport, url).unwrap();
        transport.respond(url, Ok(HttpResponse::new(304, Vec::new())));
        let (doc, stale) = cache.fetch(&transport, url).unwrap();
        assert_eq!(doc.body, "body");
        assert!(!stale);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_metadata_reads_as_missing() {
        let root = scratch("corrupt");
        let cache = RemoteCache::new(&root);
        let doc = document("https://example.com/y", "data");
        cache.put(&doc).unwrap();
        std::fs::write(cache.document_path(doc.url.as_str()), b"{").unwrap();
        assert!(cache.get(&doc.url).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
