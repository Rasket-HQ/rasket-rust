use std::collections::HashMap;

use serde_json::Value;

use super::helpers::{answer, ok, read_json, test_client, FakeApi};
use crate::webhook::{verify_at, WebhookHeaders};
use crate::{ContactsListQuery, DomainsListQuery, ErrorSource};

#[test]
fn webhook_vectors() {
    let vectors = read_json("vectors.json");
    let webhooks = &vectors["webhooks"];
    let cases = webhooks["cases"].as_array().expect("cases");
    let mut ran = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let headers: HashMap<String, String> = case["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect();
        let secret = case
            .get("secret")
            .and_then(Value::as_str)
            .or_else(|| webhooks["secret"].as_str())
            .unwrap();
        let body = case["body"].as_str().unwrap();
        let now = case["nowSeconds"].as_i64().unwrap();
        let result = verify_at(body.as_bytes(), &headers, secret, now);
        match case["expect"].as_str().unwrap() {
            "ok" => {
                let payload = result.unwrap_or_else(|e| panic!("{name}: {e:?}"));
                assert_eq!(
                    payload,
                    serde_json::from_str::<Value>(body).unwrap(),
                    "{name}"
                );
            }
            reason => {
                let error = result.expect_err(name);
                assert_eq!(error.reason.as_str(), reason, "{name}");
            }
        }
        ran += 1;
    }
    assert_eq!(ran, cases.len());
    assert!(ran > 0);
}

#[test]
fn headers_are_found_in_any_casing_and_any_container() {
    let pairs = [("Svix-Id", "a")];
    assert_eq!(pairs.header("svix-id").as_deref(), Some("a"));
    let mut map = reqwest::header::HeaderMap::new();
    map.insert("Svix-Id", "b".parse().unwrap());
    assert_eq!(map.header("svix-id").as_deref(), Some("b"));
    let owned = vec![("SVIX-ID".to_owned(), "c".to_owned())];
    assert_eq!(owned.header("svix-id").as_deref(), Some("c"));
}

#[tokio::test]
async fn paging_with_has_more() {
    let api = FakeApi::start(vec![
        ok(r#"{"object":"list","has_more":true,"data":[{"id":"d1"},{"id":"d2"}]}"#),
        ok(r#"{"object":"list","has_more":false,"data":[{"id":"d3"}]}"#),
    ]);
    let (client, _) = test_client(&api, |b| b);
    let query = DomainsListQuery {
        limit: Some(2),
        ..Default::default()
    };
    let mut walk = client.domains.list_all(Some(&query), None);
    let mut ids = Vec::new();
    while let Some(domain) = walk.next().await {
        ids.push(domain.expect("domain").id);
    }
    assert_eq!(ids, ["d1", "d2", "d3"]);
    let requests = api.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].uri, "/api/v1/domains?after=d2&limit=2");
}

#[tokio::test]
async fn paging_until_an_empty_page() {
    let api = FakeApi::start(vec![
        ok(r#"{"object":"list","data":[{"id":"c1"}]}"#),
        ok(r#"{"object":"list","data":[]}"#),
    ]);
    let (client, _) = test_client(&api, |b| b);
    let mut walk = client.contacts.list_all(None::<&ContactsListQuery>, None);
    let mut count = 0;
    while let Some(contact) = walk.next().await {
        contact.expect("contact");
        count += 1;
    }
    assert_eq!(count, 1);
    assert_eq!(api.requests().len(), 2);
}

#[tokio::test]
async fn paging_refuses_before_and_stops_on_an_error() {
    let api = FakeApi::start(vec![answer(
        404,
        r#"{"statusCode":404,"name":"not_found","message":"Gone."}"#,
    )]);
    let (client, _) = test_client(&api, |b| b);
    let query = DomainsListQuery {
        before: Some("d9".to_owned()),
        ..Default::default()
    };
    let mut refused = client.domains.list_all(Some(&query), None);
    let error = refused
        .next()
        .await
        .expect("one item")
        .expect_err("refused");
    assert_eq!(error.as_api().unwrap().source, ErrorSource::Client);
    assert!(refused.next().await.is_none());
    assert!(api.requests().is_empty());

    let mut walk = client.domains.list_all(None, None);
    let mut errors = 0;
    while let Some(item) = walk.next().await {
        if item.is_err() {
            errors += 1;
        }
    }
    assert_eq!(errors, 1);
    assert_eq!(api.requests().len(), 1);
}

#[tokio::test]
async fn paging_stops_at_an_item_without_an_id() {
    let api = FakeApi::start(vec![ok(
        r#"{"object":"list","has_more":true,"data":[{"id":"d1"},{"name":"no id"}]}"#,
    )]);
    let (client, _) = test_client(&api, |b| b);
    let mut walk = client.domains.list_all(None, None);
    assert!(walk.next().await.unwrap().is_ok());
    assert!(walk.next().await.unwrap().is_ok());
    let error = walk.next().await.unwrap().expect_err("no id");
    assert_eq!(error.as_api().unwrap().source, ErrorSource::Client);
    assert!(walk.next().await.is_none());
    assert_eq!(api.requests().len(), 1);
}
