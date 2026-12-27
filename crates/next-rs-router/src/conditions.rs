//! `has` and `missing` conditions (`matchers.ts`), in the `'first-value'` mode that rewrites,
//! redirects and headers use, and in the `'every-value'` mode of middleware.

use std::collections::{BTreeMap, BTreeSet};

use http::{HeaderMap, header};
use percent_encoding::percent_decode_str;
use regress::Regex;
use url::Url;

use crate::{Condition, ConditionKind};

/// By name. A repeated query parameter that a condition without a value found has all values under its name,
/// with slashes between them as `:name*` gives them, and each of them as `<name>.0`, `<name>.1` and so on: no name has a point.
pub type Captures = BTreeMap<String, String>;

pub struct Compiled {
    condition: Condition,
    /// The value as `^(?:value)$` and as it is; `None` when either is not a valid pattern, and
    /// then the value is compared as text.
    regexes: Option<(Regex, Regex)>,
    like_next_start: bool,
    /// Looks at each value of a repeated query parameter, not only at the last.
    every_value: bool,
}

/// What a request has for the key of a condition.
enum Actual {
    None,
    One(String),
    /// A repeated query parameter, or a list that an earlier rewrite put there.
    Many(Vec<String>),
}

impl Compiled {
    pub fn new(condition: Condition) -> Self {
        Self::with_flags(condition, "")
    }

    /// Matches as `matchHas` does, which `next start` uses for the rules of next.config.
    pub fn like_next_start(condition: Condition) -> Self {
        let pattern = condition.value.as_ref().map(|v| format!("^{v}$"));
        // `next build` refuses a pattern that does not compile. Such a condition never holds.
        let regex = pattern.and_then(|p| Regex::new(&p).ok());
        Self {
            condition,
            regexes: regex.map(|r| (r.clone(), r)),
            like_next_start: true,
            every_value: false,
        }
    }

    /// The same for a matcher of middleware.
    pub fn of_middleware(condition: Condition) -> Self {
        Self {
            every_value: true,
            ..Self::like_next_start(condition)
        }
    }

    pub fn with_flags(condition: Condition, flags: &str) -> Self {
        let regexes = condition.value.as_ref().and_then(|value| {
            let compile = |pattern: &str| Regex::with_flags(pattern, flags).ok();
            Some((compile(&format!("^(?:{value})$"))?, compile(value)?))
        });
        Self {
            condition,
            regexes,
            like_next_start: false,
            every_value: false,
        }
    }

    /// `hasMatch` in `matchHas`
    fn holds(&self, url: &Url, sent: Sent<'_>, is_missing: bool) -> Option<Captures> {
        // `normalizeCaptureKey`, `getSafeParamName`
        let key = self.condition.key.as_deref().unwrap_or_default();
        let key: String = key.chars().filter(char::is_ascii_alphabetic).collect();
        let is_host = self.condition.kind == ConditionKind::Host;
        if !self.like_next_start {
            let (text, mut captures) = self.matches(self.value(url, sent).as_deref())?;
            if !is_host {
                captures.insert(key, text);
            }
            return Some(captures);
        }
        let mut values = vec![];
        let last = match self.actual(url, sent) {
            Actual::One(value) if !value.is_empty() => value,
            Actual::Many(values) if self.every_value => {
                // A handler may read any of them, so one more value must not hide the parameter.
                let passes = |value: &String| !value.is_empty() && self.fits(value);
                let holds = if is_missing {
                    values.iter().all(passes)
                } else {
                    values.iter().any(passes)
                };
                return holds.then(Captures::new);
            }
            Actual::Many(all) => {
                let last = all.last()?.clone();
                values = all;
                last
            }
            _ => return None,
        };
        let Some(pattern) = self.condition.value.as_deref().filter(|v| !v.is_empty()) else {
            let each = values.iter().enumerate();
            let mut captures: Captures = each
                .map(|(i, v)| (format!("{key}.{i}"), v.clone()))
                .collect();
            let text = if values.is_empty() {
                last
            } else {
                values.join("/")
            };
            captures.insert(key, text);
            return Some(captures);
        };
        let m = self.regexes.as_ref()?.0.find(&last)?;
        let mut captures: Captures = m
            .named_groups()
            .filter_map(|(name, range)| Some((name.to_owned(), last[range?].to_owned())))
            .collect();
        if is_host && !pattern.contains("(?<") {
            captures.insert("host".to_owned(), last[m.range()].to_owned());
        }
        Some(captures)
    }

    /// Whether the pattern, if there is one, matches the value.
    fn fits(&self, value: &str) -> bool {
        let has_pattern = self.condition.value.as_ref().is_some_and(|v| !v.is_empty());
        let regex = self.regexes.as_ref();
        !has_pattern || regex.is_some_and(|(regex, _)| regex.find(value).is_some())
    }

    fn actual(&self, url: &Url, sent: Sent<'_>) -> Actual {
        let key = self.condition.key.as_deref().unwrap_or_default();
        let one = |value: Option<String>| value.map_or(Actual::None, Actual::One);
        match self.condition.kind {
            ConditionKind::Header => one(node_header(sent.headers, key)),
            ConditionKind::Cookie => one(first_cookie(sent.cookies, key)),
            ConditionKind::Query => {
                let values = url.query_pairs().filter(|(k, _)| k == key);
                let mut values: Vec<_> = values.map(|(_, v)| v.into_owned()).collect();
                if sent.lists.contains(key) && !values.is_empty() {
                    let parts = values.iter().flat_map(|value| value.split('/'));
                    // Also one part is a list.
                    return Actual::Many(parts.map(str::to_owned).collect());
                }
                match values.len() {
                    0 => Actual::None,
                    1 => one(values.pop()),
                    _ => Actual::Many(values),
                }
            }
            ConditionKind::Host => one(node_header(sent.headers, "host").map(|host| {
                let name = host.split(':').next().unwrap_or_default();
                name.to_lowercase()
            })),
        }
    }

    /// `matchesCondition`: the matched text and the named groups that are not empty.
    fn matches(&self, actual: Option<&str>) -> Option<(String, Captures)> {
        let actual = actual?;
        let Some(value) = &self.condition.value else {
            return Some((actual.to_owned(), Captures::new()));
        };
        if let Some((exact, anywhere)) = &self.regexes
            && let Some(m) = exact.find(actual).or_else(|| anywhere.find(actual))
        {
            let named = m
                .named_groups()
                .filter_map(|(name, range)| Some((name.to_owned(), actual[range?].to_owned())))
                .filter(|(_, text)| !text.is_empty())
                .collect();
            return Some((actual[m.range()].to_owned(), named));
        }
        (actual == value).then(|| (actual.to_owned(), Captures::new()))
    }

    /// `getConditionValue`. An empty value counts as absent.
    fn value(&self, url: &Url, sent: Sent<'_>) -> Option<String> {
        let key = self.condition.key.as_deref().unwrap_or_default();
        let value = match self.condition.kind {
            ConditionKind::Header => header(sent.headers, key),
            // The last cookie of a name wins, and an empty one is present.
            ConditionKind::Cookie => {
                return header(sent.cookies, "cookie")?
                    .split(';')
                    .filter_map(|c| {
                        let c = c.trim();
                        Some(c.split_once('=').unwrap_or((c, ""))).filter(|(k, _)| *k == key)
                    })
                    .next_back()
                    .map(|(_, v)| v.to_owned());
            }
            ConditionKind::Query => url
                .query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned()),
            ConditionKind::Host => return Some(url.host_str().unwrap_or_default().to_owned()),
        };
        value.filter(|v| !v.is_empty())
    }
}

/// `req.headers[name]` of Node: of some headers it keeps the first, and it joins the lines of others
/// (`matchKnownFields` in `lib/_http_incoming.js`).
pub fn node_header(headers: &HeaderMap, name: &str) -> Option<String> {
    const FIRST: [header::HeaderName; 17] = [
        header::AGE,
        header::AUTHORIZATION,
        header::CONTENT_LENGTH,
        header::CONTENT_TYPE,
        header::ETAG,
        header::EXPIRES,
        header::FROM,
        header::HOST,
        header::IF_MODIFIED_SINCE,
        header::IF_UNMODIFIED_SINCE,
        header::LAST_MODIFIED,
        header::LOCATION,
        header::MAX_FORWARDS,
        header::PROXY_AUTHORIZATION,
        header::REFERER,
        header::RETRY_AFTER,
        header::USER_AGENT,
    ];
    let lines = headers.get_all(name).iter();
    let mut lines = lines.map(|v| String::from_utf8_lossy(v.as_bytes()));
    let is = |known: &header::HeaderName| name.eq_ignore_ascii_case(known.as_str());
    if FIRST.iter().any(is) {
        return lines.next().map(Into::into);
    }
    let separator = if is(&header::COOKIE) { "; " } else { ", " };
    let lines: Vec<_> = lines.collect();
    (!lines.is_empty()).then(|| lines.join(separator))
}

/// `parse` of the `cookie` package, as `getCookieParser` uses it: the first cookie of a name wins.
pub fn first_cookie(headers: &HeaderMap, key: &str) -> Option<String> {
    let cookies = node_header(headers, "cookie")?;
    let mut pairs = cookies.split(';').filter_map(|c| c.split_once('='));
    let (_, value) = pairs.find(|(name, _)| name.trim() == key)?;
    let value = value.trim();
    let value = value.strip_prefix('"').map_or(value, |inner| {
        // It takes the last character off, whatever it is.
        let end = inner.char_indices().next_back().map_or(0, |(at, _)| at);
        &inner[..end]
    });
    let decoded = percent_decode_str(value).decode_utf8();
    Some(decoded.map_or_else(|_| value.to_owned(), Into::into))
}

/// `Headers.get`: the values of a repeated header joined with `, `.
fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<_> = headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// No earlier rewrite added a list.
pub static NONE: BTreeSet<String> = BTreeSet::new();

/// What conditions look at. `next start` reads the cookies once, so it does not see those that middleware
/// changed (`setLazyProp` in `server/api-utils/index.ts`).
#[derive(Clone, Copy)]
pub struct Sent<'a> {
    pub headers: &'a HeaderMap,
    pub cookies: &'a HeaderMap,
    /// The parameters that an earlier rewrite added as lists (`:path*`).
    pub lists: &'a BTreeSet<String>,
}

impl<'a> From<&'a HeaderMap> for Sent<'a> {
    fn from(headers: &'a HeaderMap) -> Self {
        Self {
            headers,
            cookies: headers,
            lists: &NONE,
        }
    }
}

/// `checkHasConditions`: the captures when every condition holds.
pub fn check_has<'a>(has: &[Compiled], url: &Url, sent: impl Into<Sent<'a>>) -> Option<Captures> {
    let sent = sent.into();
    let mut captures = Captures::new();
    for condition in has {
        captures.extend(condition.holds(url, sent, false)?);
    }
    Some(captures)
}

/// `checkMissingConditions`: true when no condition holds.
pub fn check_missing<'a>(missing: &[Compiled], url: &Url, sent: impl Into<Sent<'a>>) -> bool {
    let sent = sent.into();
    missing.iter().all(|c| c.holds(url, sent, true).is_none())
}
