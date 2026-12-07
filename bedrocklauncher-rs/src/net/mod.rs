//! Remote data: catalogue downloads, HTTP fetching, and a deterministic offline cache.

pub mod cache;
pub mod http;
pub mod sources;

pub use cache::RemoteCache;
pub use http::{HttpResponse, Transport};
pub use sources::{
    NEWS_URL, PATCH_NOTES_URL, STORE_CATALOG_URL, GDK_LINKS_URL,
};
