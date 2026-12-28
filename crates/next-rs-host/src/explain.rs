//! What the cache has for an address, and why (OBS-2). The question takes the way of a visit, through the rules of
//! next.config and the middleware, but nothing is rendered, sent to another server or refreshed for it.

use std::time::{Duration, SystemTime};

use http::{Response, header};
use next_rs_protocol::Prerender;
use serde::{Deserialize, Serialize};

use crate::body::{self, Body};
use crate::headers::text;

/// In the extensions of a request: it is only a question.
#[derive(Debug, Clone, Copy)]
pub struct Question {
    pub is_https: bool,
}

/// What the next visit gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Found {
    Hit,
    /// The old version, and a new one is made meanwhile.
    Stale,
    /// It waits until the app made a new version.
    Miss,
    /// No cache has a part in it.
    None,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Explained {
    pub result: Found,
    pub reason: String,
    /// The route of the app, such as `/blog/[slug]`.
    pub page: Option<String>,
    pub age_seconds: Option<u64>,
    /// After this time the page is made again.
    pub revalidate_seconds: Option<u64>,
    /// Also those that Next.js gives, which start with `_N_T_`.
    pub tags: Vec<String>,
}

/// What the worker says (`explainCache` in `packages/worker/next-internals.mjs`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    result: Found,
    /// Milliseconds since 1970, with a fraction.
    last_modified: Option<f64>,
    revalidate: Option<f64>,
    expire: Option<f64>,
    #[serde(default)]
    tags: Vec<String>,
    /// The tag that made it old.
    tag: Option<String>,
}

fn seconds(count: u64) -> String {
    match count {
        1 => "1 second".to_owned(),
        _ => format!("{count} seconds"),
    }
}

impl Explained {
    pub fn none(reason: impl Into<String>) -> Self {
        Self {
            result: Found::None,
            reason: reason.into(),
            page: None,
            age_seconds: None,
            revalidate_seconds: None,
            tags: vec![],
        }
    }

    /// The version of the build answers. `made` is the time of its file.
    pub fn of_build(
        page: &Prerender,
        name: &str,
        tags: Vec<String>,
        made: Option<SystemTime>,
    ) -> Self {
        let age = made.and_then(|made| made.elapsed().ok());
        let age = age.map(|age| age.as_secs());
        let reason = match (page.revalidate, age) {
            (Some(time), Some(age)) => format!(
                "The build made it, and it is new for another {}",
                seconds(time.saturating_sub(age))
            ),
            _ => "The build made it, and nothing made it old since".to_owned(),
        };
        Self {
            result: Found::Hit,
            reason,
            page: Some(name.to_owned()),
            age_seconds: age,
            revalidate_seconds: page.revalidate,
            tags,
        }
    }

    pub fn of_worker(entry: Entry, name: &str) -> Self {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.unwrap_or_default().as_secs_f64();
        let whole =
            |time: f64| Duration::try_from_secs_f64(time.max(0.0)).map_or(0, |t| t.as_secs());
        let age = entry.last_modified.map(|made| whole(now - made / 1000.0));
        let revalidate = entry.revalidate.map(whole);
        let is_over = |time: Option<u64>| time.zip(age).filter(|(time, age)| age >= time);
        let why = || {
            if let Some(tag) = &entry.tag {
                return format!("The app or a purge made `{tag}` new after this version");
            }
            if let Some((time, _)) = is_over(entry.expire.map(whole)).or(is_over(revalidate)) {
                return format!(
                    "The page is new for {}, and that time is over",
                    seconds(time)
                );
            }
            "The cache says that this version is old".to_owned()
        };
        let reason = match (entry.result, age) {
            (Found::None, _) => "The app makes this page for each visit".to_owned(),
            (Found::Hit, Some(age)) if let Some(time) = revalidate => format!(
                "The app made it, and it is new for another {}",
                seconds(time.saturating_sub(age))
            ),
            (Found::Hit, _) => "The app made it, and nothing made it old since".to_owned(),
            (Found::Stale, _) => {
                why() + ". The next visit gets it once more, and a new one is made"
            }
            (Found::Miss, None) => {
                "The cache has no version of it. The next visit waits for one".to_owned()
            }
            (Found::Miss, _) => why() + ". The next visit waits for a new one",
        };
        Self {
            result: entry.result,
            reason,
            page: Some(name.to_owned()),
            age_seconds: age,
            revalidate_seconds: revalidate,
            tags: entry.tags,
        }
    }

    /// Of an answer that did not come from a page.
    pub fn of_answer(answer: &Response<Body>) -> Self {
        let status = answer.status().as_u16();
        Self::none(match text(answer.headers(), header::LOCATION.as_str()) {
            Some(to) => format!("A rule or the middleware answers with {status} and leads to {to}"),
            None => format!("No page answers, and the visitor gets status {status}"),
        })
    }

    /// As the answer to the question.
    pub fn into_answer(self) -> Response<Body> {
        let mut answer = Response::new(body::empty());
        answer.extensions_mut().insert(self);
        answer
    }
}

pub fn is_question(extensions: &http::Extensions) -> bool {
    extensions.get::<Question>().is_some()
}

/// For a question about an address with TLS, the request looks as behind the proxy that has it.
pub fn pretend<T>(request: &mut http::Request<T>) {
    if let Some(Question { is_https: true }) = request.extensions().get() {
        let https = http::HeaderValue::from_static("https");
        request.headers_mut().insert("x-forwarded-proto", https);
    }
}

/// Where somebody would go.
#[derive(Debug, PartialEq, Eq)]
pub struct Address {
    /// A proxy in front of the server speaks TLS.
    pub is_https: bool,
    /// With its port.
    pub host: String,
    /// With the query.
    pub path: String,
}

pub fn address(text: &str) -> Option<Address> {
    use url::Position::{AfterPort, AfterQuery, BeforeHost, BeforePath};
    let url = url::Url::parse(text).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| Address {
        is_https: url.scheme() == "https",
        host: url[BeforeHost..AfterPort].to_owned(),
        path: url[BeforePath..AfterQuery].to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(result: Found, age: Option<f64>, more: impl FnOnce(&mut Entry)) -> Explained {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let now = now.expect("after 1970").as_secs_f64();
        let mut entry = Entry {
            result,
            last_modified: age.map(|age| (now - age) * 1000.0),
            revalidate: None,
            expire: None,
            tags: vec![],
            tag: None,
        };
        more(&mut entry);
        Explained::of_worker(entry, "/")
    }

    #[test]
    fn obs_2_says_why_a_page_is_old() {
        let timed = |entry: &mut Entry| entry.revalidate = Some(60.0);
        assert!(
            told(Found::Hit, Some(10.5), timed)
                .reason
                .contains("another 50 seconds")
        );
        assert!(
            told(Found::Stale, Some(61.5), timed)
                .reason
                .contains("new for 60 seconds")
        );
        let tagged = |entry: &mut Entry| entry.tag = Some("posts".to_owned());
        assert!(
            told(Found::Miss, Some(5.0), tagged)
                .reason
                .contains("`posts`")
        );
        let expired = told(Found::Miss, Some(100.5), |entry| {
            entry.revalidate = Some(10.0);
            entry.expire = Some(90.0);
        });
        assert!(expired.reason.contains("90 seconds"), "{}", expired.reason);
        assert_eq!(told(Found::Miss, None, |_| {}).age_seconds, None);
        // The clock of another server can be a bit ahead.
        assert_eq!(told(Found::Hit, Some(-5.0), |_| {}).age_seconds, Some(0));
    }

    #[test]
    fn obs_2_the_parts_of_an_address() {
        let is = |text: &str, is_https, host: &str, path: &str| {
            let (host, path) = (host.to_owned(), path.to_owned());
            let expected = Address {
                is_https,
                host,
                path,
            };
            assert_eq!(address(text), Some(expected), "{text}");
        };
        is("https://a.test:8080/b?c=d#e", true, "a.test:8080", "/b?c=d");
        is("http://A.test", false, "a.test", "/");
        is("http://u:p@a.test/é", false, "a.test", "/%C3%A9");
        assert_eq!((address("/b"), address("ftp://a.test/")), (None, None));
    }
}
