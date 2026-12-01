//! The Rust client for the Rasket email API.
//!
//! The types and the resource methods are generated from the API's own OpenAPI document; the
//! request path (`http.rs`) is written once, with the same rules as the Node, Python and Go
//! clients: Bearer authentication, a `User-Agent` on every request, an `Idempotency-Key` passed
//! through on the routes that take one, typed errors, and bounded retries that repeat only what is
//! safe to repeat.
//!
//! ```no_run
//! # async fn run() -> Result<(), rasket::Error> {
//! use rasket::{Client, RequestOptions, SendEmailRequest};
//!
//! let client = Client::builder(std::env::var("RASKET_API_KEY").unwrap_or_default())
//!     .user_agent("acme-billing/1.0")
//!     .build()?;
//! let sent = client
//!     .emails
//!     .send(
//!         &SendEmailRequest {
//!             from: Some("Acme <billing@acme.example>".into()),
//!             to: "ronald.williams@example.com".into(),
//!             subject: Some("Your receipt".into()),
//!             html: Some("<p>Thanks.</p>".into()),
//!             ..Default::default()
//!         },
//!         Some(RequestOptions::new().idempotency_key("receipt-1042")),
//!     )
//!     .await?;
//! println!("{}", sent.body.id);
//! # Ok(())
//! # }
//! ```
//!
//! The client runs on tokio (through reqwest), and is cheap to clone: every clone shares one
//! connection pool.

mod client;
mod error;
mod generated;
mod http;
mod pagination;
mod values;
pub mod webhook;

#[cfg(test)]
mod tests;

pub use client::{Client, ClientBuilder, RequestOptions, Response};
pub use error::{
    ApiError, ChecksRefusal, ConnectionError, ConnectionFailure, EmailCheckResult, Error,
    ErrorDetails, ErrorSource, NextStepRefusal, RateLimit, SandboxRefusal, ValidationIssue,
    UNKNOWN_ERROR_NAME,
};
pub use generated::types::*;
pub use pagination::Paginator;
pub use values::{Nullable, Recipients};

/// The error names the API sends, from the `Error` schema. Compare [`ApiError::name`] with these;
/// a name newer than this list still arrives unchanged.
pub mod error_names {
    pub use crate::generated::error_names::*;
}

/// The namespace types behind `client.emails`, `client.domains`, and so on.
pub mod resources {
    pub use crate::generated::resources::*;
}

/// This client's version. It is sent in the `User-Agent` and is the tag it is released under
/// (`rasket-rust-v<VERSION>`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The documented public origin.
pub const DEFAULT_BASE_URL: &str = "https://api.rasket.com";
