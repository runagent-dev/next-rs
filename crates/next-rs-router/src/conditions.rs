//! `has` and `missing` conditions (`matchers.ts`), in the `'first-value'` mode that rewrites,
//! redirects and headers use. The `'every-value'` mode is for middleware (RTE-6).

use std::collections::BTreeMap;

use http::HeaderMap;
use regress::Regex;
use url::Url;

use crate::{Condition, ConditionKind};

pub type Captures = BTreeMap<String, String>;

pub struct Compiled {
    condition: Condition,
    /// The value as `^(?:value)$` and as it is; `None` when either is not a valid pattern, and
    /// then the value is compared as text.
    regexes: Option<(Regex, Regex)>,
}

impl Compiled {
    pub fn new(condition: Condition) -> Self {
        Self::with_flags(condition, "")
    }

    pub fn with_flags(condition: Condition, flags: &str) -> Self {
        let regexes = condition.value.as_ref().and_then(|value| {
            let compile = |pattern: &str| Regex::with_flags(pattern, flags).ok();
            Some((compile(&format!("^(?:{value})$"))?, compile(value)?))
        });
        Self { condition, regexes }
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
    fn value(&self, url: &Url, headers: &HeaderMap) -> Option<String> {
        let key = self.condition.key.as_deref().unwrap_or_default();
        let value = match self.condition.kind {
            ConditionKind::Header => header(headers, key),
            // The last cookie of a name wins, and an empty one is present.
            ConditionKind::Cookie => {
                return header(headers, "cookie")?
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

/// `Headers.get`: the values of a repeated header joined with `, `.
fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<_> = headers
        .get_all(name)
        .iter()
        .map(|v| String::from_utf8_lossy(v.as_bytes()))
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// `checkHasConditions`: the captures when every condition holds.
pub fn check_has(has: &[Compiled], url: &Url, headers: &HeaderMap) -> Option<Captures> {
    let mut captures = Captures::new();
    for condition in has {
        let value = condition.value(url, headers);
        let (text, named) = condition.matches(value.as_deref())?;
        captures.extend(named);
        if condition.condition.kind != ConditionKind::Host {
            // `normalizeCaptureKey`
            let key = condition.condition.key.as_deref().unwrap_or_default();
            let key = key.chars().filter(char::is_ascii_alphabetic).collect();
            captures.insert(key, text);
        }
    }
    Some(captures)
}

/// `checkMissingConditions`: true when no condition holds.
pub fn check_missing(missing: &[Compiled], url: &Url, headers: &HeaderMap) -> bool {
    missing
        .iter()
        .all(|c| c.matches(c.value(url, headers).as_deref()).is_none())
}
