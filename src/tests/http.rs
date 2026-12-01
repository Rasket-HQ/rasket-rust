use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

use super::helpers::{answer, ok, read_json, test_client, Answer, FakeApi, Stall};
use crate::http::{json, Call, Payload};
use crate::{
    ConnectionFailure, DomainsListQuery, Error, ErrorDetails, ErrorSource, Nullable,
    RequestOptions, SendEmailRequest, UpdateContactOptions,
};

fn to_answer(response: &Value) -> Answer {
    let body = match response.get("raw").and_then(Value::as_str) {
        Some(raw) => raw.to_owned(),
        None => response
            .get("body")
            .map(Value::to_string)
            .unwrap_or_default(),
    };
    let mut reply = answer(response["status"].as_u64().expect("status") as u16, &body);
    if let Some(headers) = response.get("headers").and_then(Value::as_object) {
        for (name, value) in headers {
            reply
                .headers
                .push((name.clone(), value.as_str().unwrap_or_default().to_owned()));
        }
    }
    reply
}

#[tokio::test]
async fn retry_vectors() {
    let vectors = read_json("vectors.json");
    let cases = vectors["retry"].as_array().expect("retry");
    let mut ran = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let answers = case["responses"]
            .as_array()
            .expect("responses")
            .iter()
            .map(to_answer)
            .collect();
        let api = FakeApi::start(answers);
        let (client, sleeps) = test_client(&api, |b| b);
        let method = case["method"].as_str().unwrap_or_default();
        let options = case["keyed"]
            .as_bool()
            .unwrap_or(false)
            .then(|| RequestOptions::new().idempotency_key("key-1"));
        let payload = if method == "GET" {
            Payload::Empty
        } else {
            json(&serde_json::json!({"subject": "Hello"})).expect("json")
        };
        let call = Call {
            method: Method::from_bytes(method.as_bytes()).expect("method"),
            path: "/emails".to_owned(),
            query: Vec::new(),
            payload,
            idempotent: true,
        };
        let result = client.inner.send::<Value>(call, options).await;
        let requests = api.requests();
        assert_eq!(
            requests.len() as u64,
            case["attempts"].as_u64().unwrap(),
            "{name}: attempts"
        );
        let want: Vec<Duration> = case["sleepsMs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|ms| Duration::from_millis(ms.as_u64().unwrap()))
            .collect();
        assert_eq!(*sleeps.lock().unwrap(), want, "{name}: sleeps");
        for request in &requests[1..] {
            assert_eq!(
                request.body, requests[0].body,
                "{name}: a retry sent different bytes"
            );
        }
        if case["outcome"] == "ok" {
            assert!(result.is_ok(), "{name}: {result:?}");
        } else {
            let error = result.expect_err(name);
            let api_error = error
                .as_api()
                .unwrap_or_else(|| panic!("{name}: {error:?}"));
            assert_eq!(
                api_error.name,
                case["errorName"].as_str().unwrap(),
                "{name}"
            );
            if let Some(status) = case.get("statusCode").and_then(Value::as_u64) {
                assert_eq!(u64::from(api_error.status_code), status, "{name}");
            }
        }
        ran += 1;
    }
    assert_eq!(ran, cases.len());
    assert!(ran > 0);
}

#[tokio::test]
async fn error_vectors() {
    let vectors = read_json("vectors.json");
    let cases = vectors["errors"].as_array().expect("errors");
    let mut ran = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let mut reply = answer(
            case["status"].as_u64().unwrap() as u16,
            &case["body"].to_string(),
        );
        for (header, value) in [
            ("x-request-id", "req_1"),
            ("ratelimit-limit", "10"),
            ("ratelimit-remaining", "9"),
            ("ratelimit-reset", "1"),
        ] {
            reply.headers.push((header.to_owned(), value.to_owned()));
        }
        let api = FakeApi::start(vec![reply]);
        let (client, _) = test_client(&api, |b| b);
        let error = client.emails.get("e1", None).await.expect_err(name);
        let got = error
            .as_api()
            .unwrap_or_else(|| panic!("{name}: {error:?}"));
        let expect = &case["expect"];
        assert_eq!(
            u64::from(got.status_code),
            expect["statusCode"].as_u64().unwrap(),
            "{name}"
        );
        assert_eq!(got.name, expect["name"].as_str().unwrap(), "{name}");
        assert_eq!(got.message, expect["message"].as_str().unwrap(), "{name}");
        assert_eq!(got.source, ErrorSource::Server, "{name}");
        assert_eq!(got.request_id.as_deref(), Some("req_1"), "{name}");
        assert_eq!(got.rate_limit.map(|r| r.remaining), Some(9), "{name}");
        assert_eq!(
            got.code,
            expect.get("code").and_then(Value::as_i64),
            "{name}"
        );
        assert_eq!(
            got.claimable,
            expect.get("claimable").and_then(Value::as_bool),
            "{name}"
        );
        if let Some(issues) = expect.get("errors").and_then(Value::as_array) {
            let got_issues = got.errors.as_ref().expect("issues");
            assert_eq!(got_issues.len(), issues.len(), "{name}");
            assert_eq!(
                got_issues[0].path,
                issues[0]["path"].as_str().unwrap(),
                "{name}"
            );
            assert_eq!(
                got_issues[0].message,
                issues[0]["message"].as_str().unwrap(),
                "{name}"
            );
        }
        match (&got.details, expect.get("details").and_then(Value::as_str)) {
            (Some(ErrorDetails::Sandbox(sandbox)), Some("sandbox")) => {
                assert_eq!(
                    sandbox.recipient,
                    expect["recipient"].as_str().unwrap(),
                    "{name}"
                );
            }
            (Some(ErrorDetails::Checks(checks)), Some("checks")) => {
                assert_eq!(
                    checks.checks.len() as u64,
                    expect["checks"].as_u64().unwrap(),
                    "{name}"
                );
            }
            (Some(ErrorDetails::NextStep(next)), Some("checkout")) => {
                assert_eq!(next.next, "checkout", "{name}");
            }
            (None, None) => {}
            (got, want) => panic!("{name}: details {got:?}, want {want:?}"),
        }
        ran += 1;
    }
    assert_eq!(ran, cases.len());
    assert!(ran > 0);
}

#[tokio::test]
async fn idempotency_key_vectors() {
    let vectors = read_json("vectors.json");
    let cases = vectors["idempotencyKey"].as_array().expect("keys");
    let mut ran = 0;
    for case in cases {
        let key = case["key"].as_str().unwrap();
        let api = FakeApi::start(vec![ok(r#"{"id":"e1"}"#)]);
        let (client, _) = test_client(&api, |b| b);
        let body = SendEmailRequest {
            to: "a@example.com".into(),
            ..Default::default()
        };
        let result = client
            .emails
            .send(&body, Some(RequestOptions::new().idempotency_key(key)))
            .await;
        if case["valid"].as_bool().unwrap() {
            assert!(
                result.is_ok(),
                "key of {} units: {result:?}",
                key.encode_utf16().count()
            );
            assert_eq!(api.requests()[0].header("idempotency-key"), Some(key));
        } else {
            let error = result.expect_err("refused");
            let api_error = error.as_api().expect("api error");
            assert_eq!(api_error.name, "invalid_idempotency_key");
            assert_eq!(api_error.source, ErrorSource::Client);
            assert!(api.requests().is_empty(), "a request was spent");
        }
        ran += 1;
    }
    assert_eq!(ran, cases.len());
    assert!(ran > 0);
}

#[tokio::test]
async fn a_key_is_ignored_on_a_route_that_does_not_declare_one() {
    let api = FakeApi::start(vec![ok(r#"{"id":"e1"}"#)]);
    let (client, _) = test_client(&api, |b| b);
    let result = client
        .emails
        .get("e1", Some(RequestOptions::new().idempotency_key("")))
        .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(api.requests()[0].header("idempotency-key"), None);
}

#[tokio::test]
async fn request_headers_and_response() {
    let mut reply = ok(r#"{"id":"e1"}"#);
    for (name, value) in [
        ("x-request-id", "req_9"),
        ("idempotent-replayed", "true"),
        ("etag", "\"v2\""),
        ("ratelimit-limit", "10"),
        ("ratelimit-remaining", "8"),
        ("ratelimit-reset", "1"),
    ] {
        reply.headers.push((name.to_owned(), value.to_owned()));
    }
    let api = FakeApi::start(vec![reply]);
    let (client, _) = test_client(&api, |b| b.user_agent("acme-billing/1.0"));
    let body = SendEmailRequest {
        from: Some("a@acme.example".into()),
        to: "b@example.com".into(),
        ..Default::default()
    };
    let sent = client
        .emails
        .send(
            &body,
            Some(RequestOptions::new().idempotency_key("receipt-1")),
        )
        .await
        .expect("sent");
    let got = &api.requests()[0];
    assert_eq!(got.header("authorization"), Some("Bearer rk_test"));
    assert_eq!(
        got.header("user-agent").map(str::to_owned),
        Some(format!("rasket-rust/{} acme-billing/1.0", crate::VERSION))
    );
    assert_eq!(got.header("content-type"), Some("application/json"));
    assert_eq!(
        String::from_utf8_lossy(&got.body),
        r#"{"from":"a@acme.example","to":["b@example.com"]}"#
    );
    assert_eq!(sent.body.id, "e1");
    assert_eq!(sent.request_id.as_deref(), Some("req_9"));
    assert!(sent.idempotent_replayed);
    assert_eq!(sent.etag.as_deref(), Some("\"v2\""));
    assert_eq!(sent.rate_limit.map(|r| r.remaining), Some(8));
}

#[tokio::test]
async fn the_query_leaves_out_what_is_unset() {
    let api = FakeApi::start(vec![ok(r#"{"object":"list","data":[],"has_more":false}"#)]);
    let (client, _) = test_client(&api, |b| b);
    let query = DomainsListQuery {
        limit: Some(5),
        ..Default::default()
    };
    client.domains.list(Some(&query), None).await.expect("list");
    assert_eq!(api.requests()[0].uri, "/api/v1/domains?limit=5");
    let pairs = vec![
        ("unsubscribed", false.to_string()),
        ("search", "a b&c".to_owned()),
    ];
    assert_eq!(
        crate::http::encode_query(&pairs),
        "search=a+b%26c&unsubscribed=false"
    );
}

#[tokio::test]
async fn null_reaches_the_wire() {
    let api = FakeApi::start(vec![ok(r#"{"object":"contact","id":"c1"}"#)]);
    let (client, _) = test_client(&api, |b| b);
    let body = UpdateContactOptions {
        phone: Nullable::Null,
        ..Default::default()
    };
    client
        .contacts
        .update("c1", &body, None)
        .await
        .expect("update");
    assert_eq!(
        String::from_utf8_lossy(&api.requests()[0].body),
        r#"{"phone":null}"#
    );
}

#[tokio::test]
async fn a_timeout_is_a_connection_error() {
    for stall in [Stall::Headers, Stall::Body] {
        let mut reply = ok("{}");
        reply.stall = stall;
        let api = FakeApi::start(vec![reply]);
        let (client, _) = test_client(&api, |b| {
            b.timeout(Duration::from_millis(100))
                .retry(1, Duration::ZERO, Duration::ZERO)
        });
        let error = client.emails.get("e1", None).await.expect_err("timeout");
        match error {
            Error::Connection(connection) => {
                assert_eq!(connection.reason, ConnectionFailure::Timeout, "{stall:?}")
            }
            other => panic!("{stall:?}: want a timeout, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn an_unreachable_api_is_a_network_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let client = crate::Client::builder("rk_test")
        .base_url(format!("http://{addr}"))
        .retry(1, Duration::ZERO, Duration::ZERO)
        .build()
        .unwrap();
    match client.emails.get("e1", None).await {
        Err(Error::Connection(connection)) => {
            assert_eq!(connection.reason, ConnectionFailure::Network)
        }
        other => panic!("want a network error, got {other:?}"),
    }
}

#[test]
fn a_missing_key_or_bad_base_url_is_refused() {
    assert!(
        matches!(crate::Client::new(""), Err(Error::Config(message)) if message.contains("API key"))
    );
    assert!(matches!(
        crate::Client::builder("rk_test")
            .base_url("api.rasket.com")
            .build(),
        Err(Error::Config(_))
    ));
}
