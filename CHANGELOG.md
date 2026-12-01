# Changelog

All notable changes to the rasket crate (the Rust client for the Rasket API) are recorded here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/).

## Unreleased

## 0.1.0

### Added

- The first release: emails (send, get, list, update, cancel, share, metrics, events, diagnose,
  shares, attachments and received mail), batch sends, domains, contacts, segments, broadcasts,
  webhooks with a local signature check, and suppressions. Generated from the API's OpenAPI
  document; async on tokio; retries only what is safe to repeat; a `Paginator` walks every page of
  a list.
- The README opens with what Rasket is and links the docs. The crate's keywords are now `email`,
  `email-api`, `transactional-email`, `smtp` and `sms`.
