//! The turn of middleware (`resolve-routes.ts`, the route `middleware`).

use http::HeaderMap;
use percent_encoding::percent_decode_str;
use url::Url;

use crate::conditions::{check_has, check_missing};
use crate::resolve::{About, REWRITTEN_QUERY, State};
use crate::{Locale, Router};

/// A request that waits for middleware.
#[derive(Debug)]
pub struct Paused {
    pub(crate) state: State,
    pub(crate) about: About,
}

impl Paused {
    /// What middleware sees: the address of a page, also when the request is for its data.
    #[must_use]
    pub fn url(&self) -> &Url {
        &self.state.url
    }

    /// The locale of the request, for the page for an error.
    #[must_use]
    pub fn locale(&self) -> Option<&Locale> {
        self.state.locale.as_ref().map(|asked| &asked.locale)
    }

    /// The headers for the response. Middleware adds to those of next.config.
    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.state.headers
    }
}

impl Router {
    /// Whether the build has middleware, for whatever request.
    #[must_use]
    pub fn has_middleware(&self) -> bool {
        !self.middleware.is_empty()
    }

    /// Middleware rewrote the address to the path and the query of `to`.
    /// `inferred`: Next.js added the locale to it.
    pub fn middleware_rewrite(&self, paused: &mut Paused, to: &Url, inferred: bool) {
        let url = &mut paused.state.url;
        url.set_path(to.path());
        url.set_query(to.query());
        if self.is_data_url(url) {
            self.normalize_data(url);
            paused.about.is_data = true;
        }
        self.enter_middleware_rewrite(&mut paused.state, inferred);
        if let Some(search) = &mut paused.about.rsc {
            to.query().unwrap_or_default().clone_into(search);
            paused.about.keeps_query = paused.state.headers.contains_key(REWRITTEN_QUERY);
        }
    }

    /// `getMiddlewareRouteMatcher`, for the path as it is and decoded.
    pub(crate) fn wants_middleware(&self, url: &Url, headers: &HeaderMap) -> bool {
        let path = url.path();
        let decoded = percent_decode_str(path).decode_utf8();
        let decoded = decoded.unwrap_or(path.into());
        self.middleware.iter().any(|matcher| {
            (matcher.regex.find(path).is_some() || matcher.regex.find(&decoded).is_some())
                && check_has(&matcher.has, url, headers).is_some()
                && check_missing(&matcher.missing, url, headers)
        })
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, HeaderValue};
    use serde_json::{Value, json};
    use url::Url;

    use crate::{Router, Step};

    fn router(matcher: &Value, more: &Value) -> Router {
        let mut routes =
            json!({ "shouldNormalizeNextData": true, "middlewareMatchers": [matcher] });
        for (key, value) in more.as_object().expect("object") {
            routes[key] = value.clone();
        }
        let config = json!({
            "buildId": "b", "basePath": "", "likeNextStart": true, "pathnames": ["/a", "/new"], "routes": routes,
        });
        Router::new(serde_json::from_value(config).expect("config")).expect("router")
    }

    fn wants(router: &Router, address: &str, headers: &HeaderMap) -> bool {
        let url = Url::parse(&format!("http://h{address}")).expect("url");
        matches!(router.start(&url, headers), Step::Middleware(_))
    }

    /// `getMiddlewareRouteMatcher` and the mode `'every-value'` of `matchHas`.
    #[test]
    fn rte_6_one_more_value_does_not_hide_a_parameter_from_a_matcher() {
        let has = |value: &Value| {
            router(
                &json!({ "sourceRegex": "^/a$", "has": [value] }),
                &json!({}),
            )
        };
        let missing = |value: &Value| {
            router(
                &json!({ "sourceRegex": "^/a$", "missing": [value] }),
                &json!({}),
            )
        };
        let is_x = json!({ "type": "query", "key": "q", "value": "x" });
        let any = json!({ "type": "query", "key": "q" });
        for (address, [has_x, has_any, no_x, no_any]) in [
            ("/a", [false, false, true, true]),
            ("/a?q=x", [true, true, false, false]),
            ("/a?q=y", [false, true, true, false]),
            ("/a?q=", [false, false, true, true]),
            ("/a?q=x&q=y", [true, true, true, false]),
            ("/a?q=y&q=x", [true, true, true, false]),
            ("/a?q=x&q=", [true, true, true, true]),
            ("/a?q=x&q=x", [true, true, false, false]),
        ] {
            let none = HeaderMap::new();
            let got = [has(&is_x), has(&any), missing(&is_x), missing(&any)];
            let got = got.map(|router| wants(&router, address, &none));
            assert_eq!(got, [has_x, has_any, no_x, no_any], "{address}");
        }
    }

    #[test]
    fn rte_6_a_matcher_sees_the_path_as_it_is_and_decoded() {
        let router = router(&json!({ "sourceRegex": "^/a$" }), &json!({}));
        let none = HeaderMap::new();
        for (address, wanted) in [
            ("/a", true),
            ("/%61", true),
            ("/_next/data/b/a.json", true),
            // Its case counts, and `next start` knows only the data of its own build.
            ("/A", false),
            ("/_next/data/other/a.json", false),
            ("/_next/data/b/a.json/", true),
            ("/_next/data/other/a.json/", false),
            ("/_next/data/b/a", false),
            ("/_next/data/b/a/", false),
            ("/%ff", false),
        ] {
            assert_eq!(wants(&router, address, &none), wanted, "{address}");
        }
    }

    #[test]
    fn rte_6_routing_goes_on_with_what_middleware_changed() {
        let user = json!([{ "type": "header", "key": "x-user" }]);
        let rules = json!({
            "beforeMiddleware": [{ "sourceRegex": "^/a$", "headers": { "x-config": "1" } }],
            "beforeFiles": [{ "sourceRegex": "^/b$", "destination": "/new?from=b", "has": user }],
        });
        let router = router(&json!({ "sourceRegex": "^/a$" }), &rules);
        let url = Url::parse("http://h/a?q=1").expect("url");
        let mut headers = HeaderMap::new();
        let Step::Middleware(mut paused) = router.start(&url, &headers) else {
            panic!("it must stop");
        };
        assert_eq!(paused.headers_mut().len(), 1);
        router.middleware_rewrite(
            &mut paused,
            &Url::parse("http://other/b?z=2").expect("url"),
            false,
        );
        headers.insert("x-user", HeaderValue::from_static("me"));
        let target = router.resume(paused, &headers).target.expect("target");
        assert_eq!(target.pathname, "/new");
        assert_eq!(target.url.as_str(), "http://h/new?z=2&from=b");
    }

    /// Going on without it could skip a login check.
    #[test]
    #[should_panic(expected = "must go through middleware")]
    fn rte_6_nothing_skips_middleware() {
        let router = router(&json!({ "sourceRegex": "^/a$" }), &json!({}));
        let _ = router.resolve(&Url::parse("http://h/a").expect("url"), &HeaderMap::new());
    }
}
