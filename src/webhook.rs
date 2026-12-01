//! Verify a Rasket webhook signature, the same five steps `@rasket/webhook-verify` and the other
//! clients run:
//!
//! 1. require `svix-id`, `svix-timestamp`, `svix-signature`
//! 2. reject if |now - timestamp| > 300 s
//! 3. expected = base64(hmac_sha256(base64decode(secret without `whsec_`), "{id}.{timestamp}.{body}"))
//! 4. for each `v1,<sig>` in `svix-signature`: constant-time compare
//! 5. any match: parse the body as JSON; none: an error
//!
//! The body must be the raw bytes the request carried: read them before anything decodes them.
//!
//! ```no_run
//! # fn run(body: &[u8], headers: &reqwest::header::HeaderMap) {
//! match rasket::webhook::verify(body, headers, "whsec_...") {
//!     Ok(event) => println!("{}", event["type"]),
//!     Err(error) => eprintln!("rejected: {}", error.reason.as_str()),
//! }
//! # }
//! ```

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Step 2's window: five minutes either side.
pub const REPLAY_TOLERANCE_SECONDS: i64 = 300;

const SECRET_PREFIX: &str = "whsec_";
const SIGNATURE_VERSION: &str = "v1";

/// The secret's key bytes: padding optional, trailing bits tolerated, as Node's `Buffer.from`.
const SECRET_ENGINE: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// A signature candidate: standard base64 with its padding.
const SIGNATURE_ENGINE: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(true),
);

/// Why a delivery did not verify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerificationFailure {
    /// No `svix-id` header.
    MissingId,
    /// No `svix-timestamp` header.
    MissingTimestamp,
    /// No `svix-signature` header.
    MissingSignature,
    /// `svix-timestamp` is not a Unix timestamp.
    InvalidTimestamp,
    /// `svix-timestamp` is older than the window.
    TimestampTooOld,
    /// `svix-timestamp` is further in the future than the window.
    TimestampTooNew,
    /// No signature matches the body.
    NoMatchingSignature,
    /// The signed body is not JSON.
    InvalidPayload,
}

impl VerificationFailure {
    /// The reason as the other clients spell it: `missing_id`, `timestamp_too_old`, ….
    pub fn as_str(self) -> &'static str {
        match self {
            VerificationFailure::MissingId => "missing_id",
            VerificationFailure::MissingTimestamp => "missing_timestamp",
            VerificationFailure::MissingSignature => "missing_signature",
            VerificationFailure::InvalidTimestamp => "invalid_timestamp",
            VerificationFailure::TimestampTooOld => "timestamp_too_old",
            VerificationFailure::TimestampTooNew => "timestamp_too_new",
            VerificationFailure::NoMatchingSignature => "no_matching_signature",
            VerificationFailure::InvalidPayload => "invalid_payload",
        }
    }
}

/// The only error [`verify`] returns. `reason` says why without parsing a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookVerificationError {
    /// Why.
    pub reason: VerificationFailure,
    /// A sentence for a person.
    pub message: &'static str,
}

impl fmt::Display for WebhookVerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "rasket: {}", self.message)
    }
}

impl std::error::Error for WebhookVerificationError {}

fn fail(reason: VerificationFailure, message: &'static str) -> WebhookVerificationError {
    WebhookVerificationError { reason, message }
}

/// A request's headers, looked up by name in any casing.
pub trait WebhookHeaders {
    /// The first value of the header `name` (lowercase), compared without regard to case.
    fn header(&self, name: &str) -> Option<String>;
}

impl WebhookHeaders for reqwest::header::HeaderMap {
    fn header(&self, name: &str) -> Option<String> {
        self.get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    }
}

fn find<'a, K: AsRef<str> + 'a, V: AsRef<str> + 'a>(
    pairs: impl Iterator<Item = (&'a K, &'a V)>,
    name: &str,
) -> Option<String> {
    let mut fallback = None;
    for (key, value) in pairs {
        if key.as_ref() == name {
            return Some(value.as_ref().to_owned());
        }
        if fallback.is_none() && key.as_ref().eq_ignore_ascii_case(name) {
            fallback = Some(value.as_ref().to_owned());
        }
    }
    fallback
}

impl<S: std::hash::BuildHasher> WebhookHeaders for HashMap<String, String, S> {
    fn header(&self, name: &str) -> Option<String> {
        find(self.iter(), name)
    }
}

impl WebhookHeaders for BTreeMap<String, String> {
    fn header(&self, name: &str) -> Option<String> {
        find(self.iter(), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for [(K, V)] {
    fn header(&self, name: &str) -> Option<String> {
        find(self.iter().map(|(k, v)| (k, v)), name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>, const N: usize> WebhookHeaders for [(K, V); N] {
    fn header(&self, name: &str) -> Option<String> {
        self.as_slice().header(name)
    }
}

impl<K: AsRef<str>, V: AsRef<str>> WebhookHeaders for Vec<(K, V)> {
    fn header(&self, name: &str) -> Option<String> {
        self.as_slice().header(name)
    }
}

fn signing_key(secret: &str) -> Vec<u8> {
    let body = secret.strip_prefix(SECRET_PREFIX).unwrap_or(secret);
    SECRET_ENGINE
        .decode(body.trim_end_matches('='))
        .unwrap_or_default()
}

/// Checks one delivery against the clock and returns its parsed payload.
pub fn verify<H: WebhookHeaders + ?Sized>(
    body: &[u8],
    headers: &H,
    secret: &str,
) -> Result<serde_json::Value, WebhookVerificationError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
    verify_at(body, headers, secret, now)
}

/// [`verify`], measuring the window against `now_unix_seconds` instead of the clock.
pub fn verify_at<H: WebhookHeaders + ?Sized>(
    body: &[u8],
    headers: &H,
    secret: &str,
    now_unix_seconds: i64,
) -> Result<serde_json::Value, WebhookVerificationError> {
    use VerificationFailure::*;
    let id = headers
        .header("svix-id")
        .ok_or_else(|| fail(MissingId, "Missing svix-id header."))?;
    let timestamp = headers
        .header("svix-timestamp")
        .ok_or_else(|| fail(MissingTimestamp, "Missing svix-timestamp header."))?;
    let signature = headers
        .header("svix-signature")
        .ok_or_else(|| fail(MissingSignature, "Missing svix-signature header."))?;

    let sent_at: f64 = timestamp
        .trim()
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite())
        .ok_or_else(|| fail(InvalidTimestamp, "svix-timestamp is not a Unix timestamp."))?;
    let now = now_unix_seconds as f64;
    let tolerance = REPLAY_TOLERANCE_SECONDS as f64;
    if now - sent_at > tolerance {
        return Err(fail(
            TimestampTooOld,
            "svix-timestamp is outside the window.",
        ));
    }
    if sent_at - now > tolerance {
        return Err(fail(TimestampTooNew, "svix-timestamp is in the future."));
    }

    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&signing_key(secret))
        .expect("HMAC takes a key of any length");
    mac.update(format!("{id}.{timestamp}.").as_bytes());
    mac.update(body);
    // Every candidate of the right length is compared, and the loop does not stop at the first
    // match, so the number of comparisons does not depend on which one matched.
    let mut matched = false;
    for part in signature.split(' ') {
        let Some((version, value)) = part.split_once(',') else {
            continue;
        };
        if version != SIGNATURE_VERSION || value.is_empty() {
            continue;
        }
        let Ok(candidate) = SIGNATURE_ENGINE.decode(value) else {
            continue;
        };
        if candidate.len() != 32 {
            continue;
        }
        if mac.clone().verify_slice(&candidate).is_ok() {
            matched = true;
        }
    }
    if !matched {
        return Err(fail(
            NoMatchingSignature,
            "No signature in svix-signature matches the body.",
        ));
    }
    serde_json::from_slice(body)
        .map_err(|_| fail(InvalidPayload, "The signed body is not valid JSON."))
}
