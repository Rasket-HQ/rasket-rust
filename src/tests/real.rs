//! Sends one email through the real API and reads it back. It runs only when
//! `RASKET_REAL_API_KEY`, `RASKET_REAL_FROM` (an address on a verified domain) and
//! `RASKET_REAL_TO` (an address the key's project may send to) are all set, and passes without
//! doing anything everywhere else, CI included. `RASKET_REAL_BASE_URL` points it at another
//! deployment.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Client, RequestOptions, SendEmailRequest};

#[tokio::test]
async fn real_send() {
    let (Ok(key), Ok(from), Ok(to)) = (
        std::env::var("RASKET_REAL_API_KEY"),
        std::env::var("RASKET_REAL_FROM"),
        std::env::var("RASKET_REAL_TO"),
    ) else {
        eprintln!("skipped: set RASKET_REAL_API_KEY, RASKET_REAL_FROM and RASKET_REAL_TO");
        return;
    };
    let mut builder = Client::builder(key).user_agent("rasket-rust-real-test");
    if let Ok(base) = std::env::var("RASKET_REAL_BASE_URL") {
        builder = builder.base_url(base);
    }
    let client = builder.build().expect("client");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let sent = client
        .emails
        .send(
            &SendEmailRequest {
                from: Some(from),
                to: to.into(),
                subject: Some("rasket-rust real test".into()),
                text: Some("Sent by the Rust client's gated real test.".into()),
                ..Default::default()
            },
            Some(RequestOptions::new().idempotency_key(format!("rasket-rust-real-{stamp}"))),
        )
        .await
        .expect("sent");
    let got = client
        .emails
        .get(&sent.body.id, None)
        .await
        .expect("read back");
    assert_eq!(got.body.id, sent.body.id);
}
