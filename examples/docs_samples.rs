//! Every code sample on https://www.rasket.com/docs/sdk/rust, compiled. Each line of the page's
//! samples (`apps/web/app/(docs)/docs/sdk/rust/samples.ts`) appears here as a line, which a web
//! test checks, and `cargo clippy --all-targets` builds this file, so the page cannot show code
//! that does not compile. `main` sends only when RASKET_API_KEY is set.

use std::time::Duration;

use rasket::{Client, RequestOptions, SendEmailRequest};

#[tokio::main]
async fn main() -> Result<(), rasket::Error> {
    if std::env::var("RASKET_API_KEY").is_err() {
        return Ok(());
    }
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

/// The "What every call returns" sample.
#[allow(dead_code)]
async fn result(client: &Client, email_id: String) -> Result<(), rasket::Error> {
    let result = client.emails.get(&email_id, None).await?;

    let body = result.body; // the parsed body, typed per route (rasket::Email here)
    let rate_limit = result.rate_limit; // Some(RateLimit { limit: 10, remaining: .., reset_seconds: .. })
    let request_id = result.request_id; // the x-request-id to quote
    let replayed = result.idempotent_replayed; // true on a replay of an earlier keyed request
    println!("{body:?} {rate_limit:?} {request_id:?} {replayed}");
    Ok(())
}

/// The "Every page of a list" sample.
#[allow(dead_code)]
async fn paging(client: &Client) -> Result<(), rasket::Error> {
    let query = rasket::DomainsListQuery {
        limit: Some(100),
        ..Default::default()
    };
    let mut domains = client.domains.list_all(Some(&query), None);
    while let Some(domain) = domains.next().await {
        println!("{}", domain?.name);
    }
    Ok(())
}

fn reject(issues: Vec<rasket::ValidationIssue>) {
    eprintln!("{issues:?}");
}

fn later(seconds: Option<i64>) {
    eprintln!("retry in {seconds:?} s");
}

fn unreachable_api(reason: rasket::ConnectionFailure) {
    eprintln!("{reason:?}");
}

/// The "Errors" sample.
#[allow(dead_code)]
async fn errors(client: &Client, email: SendEmailRequest) -> Result<(), rasket::Error> {
    use rasket::error_names::{RATE_LIMIT_EXCEEDED, VALIDATION_ERROR};

    match client.emails.send(&email, None).await {
        Ok(sent) => println!("{}", sent.body.id),
        Err(rasket::Error::Api(error)) if error.name == VALIDATION_ERROR => {
            reject(error.errors.unwrap_or_default()); // Vec<rasket::ValidationIssue>
        }
        Err(rasket::Error::Api(error)) if error.name == RATE_LIMIT_EXCEEDED => {
            later(error.rate_limit.and_then(|limit| limit.retry_after_seconds));
        }
        // error.reason is Network or Timeout: no answer arrived
        Err(rasket::Error::Connection(error)) => unreachable_api(error.reason),
        Err(other) => return Err(other),
    }
    Ok(())
}

/// The "Retries" sample.
#[allow(dead_code)]
fn retry(api_key: String) -> Result<Client, rasket::Error> {
    let client = rasket::Client::builder(api_key)
        .timeout(Duration::from_secs(30))
        .retry(3, Duration::from_millis(500), Duration::from_secs(8))
        .build()?;
    Ok(client)
}

fn handle(event: serde_json::Value) {
    println!("{}", event["type"]);
}

fn refuse(reason: &str) {
    eprintln!("refused: {reason}");
}

/// The "Verify a webhook" sample.
#[allow(dead_code)]
fn verify(body: Vec<u8>, headers: reqwest::header::HeaderMap) {
    // headers: the request's http::HeaderMap; body: its raw bytes, before anything decodes them.
    let secret = std::env::var("RASKET_WEBHOOK_SECRET").unwrap_or_default();
    match rasket::webhook::verify(&body, &headers, &secret) {
        Ok(event) => handle(event),
        Err(error) => refuse(error.reason.as_str()),
    }
}
