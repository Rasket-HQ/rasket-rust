# rasket

[Rasket](https://www.rasket.com/) is one platform for transactional email, marketing email, SMS, sign-up forms, automations and free business email with Rasket Mail.

The `rasket` crate is its official Rust client: transactional sends, domains, contacts, segments,
broadcasts, webhooks and suppressions. Generated from the API's own OpenAPI document, async on
tokio, Rust 1.88+.

```sh
cargo add rasket
```

It depends on `reqwest` (rustls by default; the `native-tls` feature swaps in the platform's
TLS), `tokio` (timers), `serde`, `serde_json`, and `hmac`, `sha2` and `base64` for webhook
signatures. Calls need a tokio runtime.

```rust
use rasket::{Client, RequestOptions, SendEmailRequest};

#[tokio::main]
async fn main() -> Result<(), rasket::Error> {
    let client = Client::builder(std::env::var("RASKET_API_KEY").unwrap_or_default())
        .user_agent("acme-billing/1.0")
        .build()?;
    let sent = client
        .emails
        .send(
            &SendEmailRequest {
                from: Some("Acme <billing@acme.example>".into()),
                to: "ronald.williams@example.com".into(),
                subject: Some("Your receipt".into()),
                html: Some("<p>Thanks.</p>".into()),
                ..Default::default()
            },
            Some(RequestOptions::new().idempotency_key("receipt-1042")),
        )
        .await?;
    println!("{}", sent.body.id);
    Ok(())
}
```

Docs: [rasket.com/docs/sdk/rust](https://www.rasket.com/docs/sdk/rust).

## What every call returns

`Result<rasket::Response<T>, rasket::Error>`:

```rust
let result = client.emails.get(&email_id, None).await?;

result.body                // the parsed body, typed per route (rasket::Email here)
result.rate_limit          // Some(RateLimit { limit: 10, remaining: 9, reset_seconds: 1, .. })
result.request_id          // the x-request-id to quote when asking about a request
result.idempotent_replayed // true when this answers an earlier request with the same key
```

## The surface

`client.emails`, `client.batch`, `client.domains`, `client.contacts`, `client.segments`,
`client.broadcasts`, `client.webhooks` and `client.suppressions`, with the Node client's methods
in snake_case: `client.webhooks.rotate_secret`, `client.emails.receiving.attachments.list`. Every
method takes path parameters as `&str`, then the body (`&T`) or the query (`Option<&T>`), then
`Option<RequestOptions>`.

Optional fields are `Option`s. A field the API lets you clear is a `rasket::Nullable<T>`: leave it
`Nullable::Unset` (the default) to leave it alone, `Nullable::Null` to send `null`,
`Nullable::Value(v)` (or `v.into()`) to set it:

```rust
let body = rasket::UpdateContactOptions {
    phone: rasket::Nullable::Null,
    ..Default::default()
};
client.contacts.update(&contact_id, &body, None).await?;
```

Every list method that pages has an `_all` twin that walks every page:

```rust
let mut domains = client.domains.list_all(None, None);
while let Some(domain) = domains.next().await {
    println!("{}", domain?.name);
}
```

## Errors

`rasket::Error` is `#[non_exhaustive]`:

- `Error::Api(ApiError)`: the API refused (`source: ErrorSource::Server`), answered with a body
  that was not ours (`name == "unknown_error"`), or this client refused before sending
  (`source: ErrorSource::Client`: an idempotency key outside 1-256 characters, `before` on a
  paging walk). `name` is the API's stable vocabulary, in `rasket::error_names`.
- `Error::Connection(ConnectionError)`: no answer arrived; `reason` is `Network` or `Timeout`.
- `Error::Encode` and `Error::Config`: a body that could not be written, a client that could not
  be built.

```rust
use rasket::error_names::{RATE_LIMIT_EXCEEDED, VALIDATION_ERROR};

match client.emails.send(&email, None).await {
    Ok(sent) => println!("{}", sent.body.id),
    Err(rasket::Error::Api(error)) if error.name == VALIDATION_ERROR => {
        // error.errors: Some(vec![ValidationIssue { path, message }])
    }
    Err(rasket::Error::Api(error)) if error.name == RATE_LIMIT_EXCEEDED => {
        // error.rate_limit.and_then(|limit| limit.retry_after_seconds)
    }
    Err(rasket::Error::Connection(error)) => {
        // error.reason: Network or Timeout
    }
    Err(other) => return Err(other),
}
```

## Retries

Only what is safe to repeat is retried: a `GET`, or a send carrying an idempotency key. The client
retries a network error, a `429 rate_limit_exceeded` (never a quota), a `5xx` other than `501`, and
`409 concurrent_idempotent_requests`; it obeys `retry-after` up to the longest wait and otherwise
backs off with jitter. Three tries by default, 30 seconds per try, body included:

```rust
let client = rasket::Client::builder(api_key)
    .timeout(Duration::from_secs(30))
    .retry(3, Duration::from_millis(500), Duration::from_secs(8))
    .build()?;
```

## Webhooks

```rust
// headers: the request's http::HeaderMap; body: its raw bytes, before anything decodes them.
match rasket::webhook::verify(&body, &headers, &secret) {
    Ok(event) => handle(event),
    Err(error) => refuse(error.reason.as_str()),
}
```

`verify` takes an `http::HeaderMap` (axum, hyper, reqwest), a `HashMap<String, String>`, a
`BTreeMap` or a list of pairs, looked up in any casing. `verify_at` measures the five-minute window
against a time you pass.

Documentation: <https://www.rasket.com/docs/sdk/rust>. MIT licensed.
