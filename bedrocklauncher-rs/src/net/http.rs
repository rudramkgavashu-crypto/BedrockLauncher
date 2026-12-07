//! HTTP access behind a trait.
//!
//! The launcher needs to download version catalogues, patch notes and news feeds. Rather than
//! embedding a TLS stack, this module defines a small [`Transport`] trait. The binary installs a
//! transport backed by the platform tools (see `cli`), and tests can use [`offline`] or a scripted
//! fake. The crate itself only depends on `std`, so `cargo test` never needs the network.

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::error::{Error, Result};

/// A fetched response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> HttpResponse {
        HttpResponse {
            status,
            headers: BTreeMap::new(),
            body: body.into(),
        }
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn body_text(&self) -> Result<String> {
        String::from_utf8(self.body.clone())
            .map_err(|_| Error::network("the response body is not valid UTF-8"))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(name)
            .or_else(|| {
                self.headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value)
            })
            .map(String::as_str)
    }
}

/// Something that can fetch a URL.
pub trait Transport: Send + Sync {
    /// Fetches `url`. Implementations should follow redirects and fail with
    /// [`Error::network`](crate::error::ErrorKind) on transport errors.
    fn fetch(&self, url: &str) -> Result<HttpResponse>;
}

/// A transport that always fails, used when the launcher runs without a downloader helper.
#[derive(Debug, Default, Clone, Copy)]
pub struct Offline;

impl Transport for Offline {
    fn fetch(&self, url: &str) -> Result<HttpResponse> {
        Err(Error::network(format!(
            "no transport is available to fetch {url} (offline mode)"
        )))
    }
}

/// Returns the offline transport (convenience for tests and `--offline`).
pub fn offline() -> Offline {
    Offline
}

/// A transport that replays canned responses - used by the tests and by `--cache-only`.
#[derive(Debug, Default)]
pub struct ScriptedTransport {
    responses: Mutex<BTreeMap<String, std::result::Result<HttpResponse, String>>>,
}

impl ScriptedTransport {
    pub fn new() -> ScriptedTransport {
        ScriptedTransport::default()
    }

    /// Registers a successful response for `url`.
    pub fn ok(&self, url: &str, body: impl Into<Vec<u8>>) {
        self.respond(url, Ok(HttpResponse::new(200, body)));
    }

    /// Registers a raw response.
    pub fn respond(&self, url: &str, response: Result<HttpResponse>) {
        let stored = response.map_err(|error| error.to_string());
        if let Ok(mut responses) = self.responses.lock() {
            responses.insert(url.to_owned(), stored);
        }
    }

    pub fn fail(&self, url: &str, message: &str) {
        if let Ok(mut responses) = self.responses.lock() {
            responses.insert(url.to_owned(), Err(message.to_owned()));
        }
    }
}

impl Transport for ScriptedTransport {
    fn fetch(&self, url: &str) -> Result<HttpResponse> {
        let responses = self
            .responses
            .lock()
            .map_err(|_| Error::network("the scripted transport is poisoned"))?;
        match responses.get(url) {
            Some(Ok(response)) => Ok(response.clone()),
            Some(Err(message)) => Err(Error::network(message.clone())),
            None => Err(Error::network(format!("no scripted response for {url}"))),
        }
    }
}

/// Formats a duration in seconds as a short human readable string (`1.5 s`, `2 min 5 s`).
pub fn format_elapsed(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0 s".to_owned();
    }
    if seconds < 60.0 {
        return format!("{seconds:.1} s");
    }
    let total = seconds.round() as u64;
    if total < 3600 {
        return format!("{} min {} s", total / 60, total % 60);
    }
    format!("{} h {} min", total / 3600, (total % 3600) / 60)
}

/// Formats an average transfer speed (`1.2 MB/s`).
pub fn format_speed(bytes_per_second: f64) -> String {
    if !bytes_per_second.is_finite() || bytes_per_second <= 0.0 {
        return "0 B/s".to_owned();
    }
    crate::util::fs::format_size(bytes_per_second.round() as u64) + "/s"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_expose_headers_and_status() {
        let mut response = HttpResponse::new(200, b"hello".to_vec());
        response
            .headers
            .insert("Content-Type".to_owned(), "text/plain".to_owned());
        assert!(response.is_success());
        assert_eq!(response.header("content-type"), Some("text/plain"));
        assert_eq!(response.body_text().unwrap(), "hello");
        assert!(!HttpResponse::new(404, "").is_success());
        assert!(HttpResponse::new(200, [0xff, 0xfe]).body_text().is_err());
    }

    #[test]
    fn scripted_transport_answers_registered_urls() {
        let transport = ScriptedTransport::new();
        transport.ok("https://example.com/a", "body");
        transport.fail("https://example.com/b", "boom");
        assert_eq!(
            transport
                .fetch("https://example.com/a")
                .unwrap()
                .body_text()
                .unwrap(),
            "body"
        );
        assert!(transport.fetch("https://example.com/b").is_err());
        assert!(transport.fetch("https://example.com/c").is_err());
    }

    #[test]
    fn offline_transport_always_fails() {
        let error = Offline.fetch("https://example.com").unwrap_err();
        assert_eq!(error.kind(), crate::error::ErrorKind::Network);
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(format_elapsed(1.25), "1.2 s");
        assert_eq!(format_elapsed(125.0), "2 min 5 s");
        assert_eq!(format_elapsed(7300.0), "2 h 1 min");
        assert_eq!(format_elapsed(-1.0), "0 s");
        assert_eq!(format_speed(2.5 * 1024.0 * 1024.0), "2.5 MB/s");
        assert_eq!(format_speed(0.0), "0 B/s");
    }
}
