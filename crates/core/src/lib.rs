//! Domain logic for Flipa.
//!
//! Everything in this crate is pure (no network, no UI): catalog parsing and
//! search, `.ipa` metadata, library scanning, path resolution, secret
//! scrubbing and version comparison. The HTTP layer lives in `flipa-app`.

pub mod catalog;
pub mod ipa;
pub mod library;
pub mod paths;
pub mod report;
pub mod search;
pub mod secret;
pub mod version;
