//! Every route key in `testdata/routes.json`, called through the generated table, must send the
//! method and path it binds (each path parameter escaped like `encodeURIComponent`), and an
//! `Idempotency-Key` exactly where the document declares one.

use std::collections::BTreeSet;

use serde_json::Value;

use super::helpers::{ok, read_json, test_client, FakeApi};
use crate::generated::routes;
use crate::RequestOptions;

const VALUE: &str = "id 1/é";
const ESCAPED: &str = "id%201%2F%C3%A9";

#[tokio::test]
async fn every_route_sends_its_operation() {
    let table = read_json("routes.json");
    let rows = table["routes"].as_array().expect("routes");
    assert_eq!(
        routes::ROUTE_KEYS.len(),
        rows.len(),
        "the client has {} generated methods, routes.json {} rows",
        routes::ROUTE_KEYS.len(),
        rows.len()
    );
    let mut ran = 0;
    for row in rows {
        let key = row["key"].as_str().unwrap();
        let api = FakeApi::start(vec![ok("{}")]);
        let (client, _) = test_client(&api, |b| b);
        let options = Some(RequestOptions::new().idempotency_key("key-1"));
        let result = routes::call(&client, key, VALUE, options)
            .await
            .unwrap_or_else(|| panic!("no method for {key}"));
        assert!(result.is_ok(), "{key}: {result:?}");
        let requests = api.requests();
        assert_eq!(requests.len(), 1, "{key}: requests");
        let got = &requests[0];
        assert_eq!(got.method, row["method"].as_str().unwrap(), "{key}: method");
        let mut want = format!("/api/v1{}", row["path"].as_str().unwrap());
        for param in row["pathParams"].as_array().unwrap() {
            want = want.replacen(&format!("{{{}}}", param.as_str().unwrap()), ESCAPED, 1);
        }
        assert_eq!(got.path(), want, "{key}: path");
        let idempotent = row["idempotent"].as_bool().unwrap();
        assert_eq!(
            got.header("idempotency-key").is_some(),
            idempotent,
            "{key}: Idempotency-Key {:?} on a route that declares it: {idempotent}",
            got.header("idempotency-key")
        );
        let content_type = got.header("content-type").unwrap_or_default();
        match row["body"].as_str() {
            Some("multipart") => assert!(
                content_type.starts_with("multipart/form-data; boundary="),
                "{key}: {content_type}"
            ),
            Some(_) => assert!(
                content_type == "application/json"
                    || (content_type.is_empty() && got.body.is_empty()),
                "{key}: {content_type}"
            ),
            None => assert!(
                content_type.is_empty() && got.body.is_empty(),
                "{key}: a route without a body sent {content_type}"
            ),
        }
        ran += 1;
    }
    assert_eq!(ran, rows.len());
}

#[tokio::test]
async fn every_paging_route_has_a_walk() {
    let table = read_json("routes.json");
    let want: BTreeSet<&str> = table["routes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| !row["paginate"].is_null())
        .map(|row| row["key"].as_str().unwrap())
        .collect();
    let got: BTreeSet<&str> = routes::PAGINATED.iter().copied().collect();
    assert_eq!(got, want);
    assert!(!want.is_empty());
    for key in want {
        let api = FakeApi::start(vec![ok("{}")]);
        let (client, _) = test_client(&api, |b| b);
        let walked = routes::walk(&client, key, VALUE)
            .await
            .unwrap_or_else(|| panic!("no walk for {key}"));
        assert_eq!(walked.expect(key), 0, "{key}");
        assert_eq!(api.requests().len(), 1, "{key}");
    }
}

#[test]
fn the_hand_written_and_excluded_keys_are_named() {
    let table = read_json("routes.json");
    let names = |field: &str| -> Vec<String> {
        table[field]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(names("handWritten"), vec!["webhooks.verify"]);
    assert_eq!(names("excluded"), vec!["webhooks.events.replayMany"]);
    let client = crate::Client::new("rk_test").unwrap();
    let headers: [(&str, &str); 0] = [];
    let error = client
        .webhooks
        .verify(b"{}", &headers, "whsec_x")
        .expect_err("no headers");
    assert_eq!(error.reason.as_str(), "missing_id");
    let _: &Value = &table;
}
