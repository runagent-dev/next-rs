//! RTE-1: every request of `fixtures/router/<case>/input.json` resolves as `@next/routing` 16.5.3
//! resolves it (`expected.resolve.json`, written by `scripts/oracle.sh regen`).

use std::path::Path;

use http::{HeaderMap, HeaderName, HeaderValue};
use next_rs_router::{Resolution, Router, RouterConfig};
use serde_json::{Map, Value, json};
use url::Url;

fn read(case: &str, file: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/router")
        .join(case)
        .join(file);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run scripts/oracle.sh regen", path.display()));
    serde_json::from_str(&text).expect("JSON")
}

/// The query as JavaScript's `toResolvedQuery` gives it: a repeated key becomes a list.
fn query(url: &Url) -> Value {
    let mut out = Map::new();
    for (k, v) in url.query_pairs() {
        match out.get_mut(&*k) {
            None => {
                out.insert(k.into_owned(), json!(v));
            }
            Some(Value::Array(list)) => list.push(json!(v)),
            Some(one) => *one = json!([one.clone(), v]),
        }
    }
    Value::Object(out)
}

/// In the shape that `compat/oracle/resolve-routes.mjs` prints.
fn to_json(r: &Resolution) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(url) = &r.external_rewrite {
        out.insert("externalRewrite".into(), json!(url.as_str()));
    }
    if let Some((url, status)) = &r.redirect {
        out.insert(
            "redirect".into(),
            json!({"url": url.as_str(), "status": status}),
        );
    }
    if let Some(target) = &r.target {
        out.insert("resolvedPathname".into(), json!(target.pathname));
        out.insert("invocationPathname".into(), json!(target.url_pathname));
        out.insert("query".into(), query(&target.url));
        if let Some(matches) = &target.route_matches {
            out.insert("routeMatches".into(), json!(matches));
        }
    }
    if let Some(status) = r.status {
        out.insert("status".into(), json!(status));
    }
    let headers: Map<String, Value> = r
        .headers
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v.to_str().expect("text"))))
        .collect();
    out.insert("headers".into(), Value::Object(headers));
    out
}

fn check(case: &str) {
    let input = read(case, "input.json");
    let config: RouterConfig = serde_json::from_value(input).expect("router config");
    let router = Router::new(config).expect("router");
    let golden = read(case, "expected.resolve.json");
    let mut wrong = Vec::new();
    for want in golden["results"].as_array().expect("results") {
        let mut want = want.as_object().expect("object").clone();
        let request = want.remove("request").expect("request");
        let url = Url::parse("http://app.test")
            .and_then(|base| base.join(request["url"].as_str().expect("url")))
            .expect("URL");
        let mut headers = HeaderMap::new();
        for (k, v) in request["headers"].as_object().expect("headers") {
            headers.insert(
                k.parse::<HeaderName>().expect("name"),
                HeaderValue::from_str(v.as_str().expect("text")).expect("value"),
            );
        }
        let got = to_json(&router.resolve(&url, &headers));
        if got != want {
            wrong.push(format!(
                "{request}\n   ours: {}\n oracle: {}",
                Value::Object(got),
                Value::Object(want)
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{case}: differs from @next/routing:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn rte_1_dynamic_catch_all_and_optional_routes() {
    check("dynamic");
}

#[test]
fn rte_1_rewrites_redirects_headers_and_conditions() {
    check("rules");
}

#[test]
fn rte_3_pages_router_data_urls() {
    check("next-data");
}

#[test]
fn rte_1_unsupported_routing_is_refused_not_ignored() {
    let config = |extra: Value| -> RouterConfig {
        let mut input = read("dynamic", "input.json");
        for (k, v) in extra.as_object().expect("object") {
            input["routes"][k] = v.clone();
        }
        serde_json::from_value(input).expect("config")
    };
    // Skipping middleware could skip a login check.
    let error = Router::new(config(
        json!({"middlewareMatchers": [{"sourceRegex": "^/.*$"}]}),
    ));
    assert!(
        error
            .err()
            .expect("refused")
            .to_string()
            .contains("middleware")
    );
    let error = Router::new(config(json!({"beforeFiles": [{"sourceRegex": "^/(?<a$"}]})));
    assert!(
        error
            .err()
            .expect("refused")
            .to_string()
            .contains("^/(?<a$")
    );
}
