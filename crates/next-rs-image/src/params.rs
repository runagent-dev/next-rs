//! `ImageOptimizerCache.validateParams`: which images a request may ask for.

use next_rs_protocol::{ImagePattern, ImageSettings};
use percent_encoding::percent_decode_str;
use regress::Regex;
use url::{Position, Url};

use crate::{Format, accept};

/// The settings of an app, ready to check requests.
pub struct Rules {
    settings: ImageSettings,
    formats: Vec<Format>,
    local: Option<Vec<Pattern>>,
    remote: Vec<Pattern>,
    base_path: String,
}

struct Pattern {
    source: ImagePattern,
    /// `None` when a pattern does not compile. It then matches nothing.
    hostname: Option<Regex>,
    pathname: Option<Regex>,
}

/// An address that a request or a redirect may use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub href: String,
    /// On another server.
    pub is_absolute: bool,
}

/// What to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Params {
    pub source: Checked,
    /// The name of the source has a hash of its content.
    pub is_static: bool,
    pub width: u32,
    pub quality: u8,
    /// `None`: the format of the source.
    pub format: Option<Format>,
}

impl Pattern {
    fn new(source: &ImagePattern) -> Self {
        let compile = |pattern: &str| Regex::new(pattern).ok();
        Self {
            hostname: source.hostname.as_deref().and_then(compile),
            pathname: compile(&source.pathname),
            source: source.clone(),
        }
    }

    /// `matchLocalPattern`
    fn matches_path(&self, url: &Url) -> bool {
        let same_search = self
            .source
            .search
            .as_ref()
            .is_none_or(|s| *s == search(url));
        let matches = |regex: &Regex| regex.find(url.path()).is_some();
        same_search && self.pathname.as_ref().is_some_and(matches)
    }

    /// `matchRemotePattern`
    fn matches(&self, url: &Url) -> bool {
        let port = url.port().map_or_default(|p| p.to_string());
        let host = url.host_str().unwrap_or_default();
        self.source
            .protocol
            .as_deref()
            .is_none_or(|p| p == url.scheme())
            && self.source.port.as_ref().is_none_or(|p| *p == port)
            && self
                .hostname
                .as_ref()
                .is_some_and(|h| h.find(host).is_some())
            && self.matches_path(url)
    }
}

/// `URL.search`
fn search(url: &Url) -> &str {
    match &url[Position::AfterPath..Position::AfterQuery] {
        "?" => "",
        search => search,
    }
}

/// The one value of a parameter.
fn one<'a>(query: &'a [(String, String)], name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = query.iter().filter(|(key, _)| key == name);
    let first = values.next();
    if values.next().is_some() {
        return Err(());
    }
    Ok(first
        .map(|(_, value)| value.as_str())
        .filter(|v| !v.is_empty()))
}

/// `parseInt` of digits, and the number as JavaScript prints it.
fn digits(text: &str) -> Option<(Option<u32>, String)> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number: f64 = text.parse().ok()?;
    let shown = if number < 1e21 {
        format!("{number}")
    } else {
        format!("{number:e}").replace('e', "e+")
    };
    // Larger than any width or quality.
    Some((text.parse().ok(), shown))
}

/// `decodeURIComponent`
fn decode(text: &str) -> Option<String> {
    let mut parts = text.split('%').skip(1);
    let is_valid = parts.all(|part| {
        let code = part.as_bytes().get(..2);
        code.is_some_and(|code| code.iter().all(u8::is_ascii_hexdigit))
    });
    let decoded = is_valid.then(|| percent_decode_str(text).decode_utf8().ok())??;
    Some(decoded.into_owned())
}

/// `/\/_next\/image($|\/)/`
fn is_recursive(path: &str) -> bool {
    path.match_indices("/_next/image")
        .any(|(at, name)| matches!(path.as_bytes().get(at + name.len()), None | Some(b'/')))
}

impl Rules {
    #[must_use]
    pub fn new(settings: ImageSettings, base_path: &str) -> Self {
        let compile = |patterns: &[ImagePattern]| patterns.iter().map(Pattern::new).collect();
        Self {
            formats: settings
                .formats
                .iter()
                .filter_map(|mime| Format::from_mime(mime))
                .collect(),
            local: settings.local_patterns.as_deref().map(compile),
            remote: compile(&settings.remote_patterns),
            base_path: base_path.to_owned(),
            settings,
        }
    }

    #[must_use]
    pub fn settings(&self) -> &ImageSettings {
        &self.settings
    }

    /// Checks a request with these parameters and this `accept` header.
    ///
    /// # Errors
    ///
    /// Returns what to tell the client.
    pub fn check(&self, query: &[(String, String)], accept: &str) -> Result<Params, String> {
        let error = |text: &str| Err(text.to_owned());
        let source = match one(query, "url") {
            Err(()) => return error("\"url\" parameter cannot be an array"),
            Ok(None) => return error("\"url\" parameter is required"),
            Ok(Some(url)) => self.source(url, false)?,
        };
        let not_a_width = "\"w\" parameter (width) must be an integer greater than 0";
        let (width, shown) = match one(query, "w") {
            Err(()) => return error("\"w\" parameter (width) cannot be an array"),
            Ok(None) => return error("\"w\" parameter (width) is required"),
            Ok(Some(w)) => digits(w).ok_or(not_a_width)?,
        };
        let not_a_quality = "\"q\" parameter (quality) must be an integer between 1 and 100";
        let (quality, q) = match one(query, "q") {
            Err(()) => return error("\"q\" parameter (quality) cannot be an array"),
            Ok(None) => return error("\"q\" parameter (quality) is required"),
            Ok(Some(q)) => (digits(q).ok_or(not_a_quality)?.0, q),
        };
        if width == Some(0) {
            return error(not_a_width);
        }
        let Some(width) = width.filter(|w| self.settings.widths.contains(w)) else {
            return Err(format!("\"w\" parameter (width) of {shown} is not allowed"));
        };
        let quality = quality.and_then(|q| u8::try_from(q).ok());
        let quality = quality
            .filter(|q| (1..=100).contains(q))
            .ok_or(not_a_quality)?;
        let allowed = self.settings.qualities.as_ref();
        if allowed.is_some_and(|all| !all.contains(&quality)) {
            return Err(format!("\"q\" parameter (quality) of {q} is not allowed"));
        }
        let is_static = ["/_next/static/media", "/_next/static/immutable/media"]
            .iter()
            .any(|folder| {
                let path = source.href.strip_prefix(self.base_path.as_str());
                path.is_some_and(|path| path.starts_with(folder))
            });
        Ok(Params {
            source,
            is_static,
            width,
            quality,
            format: accept::choose(&self.formats, accept),
        })
    }

    /// `validateUrlParam`. The patterns do not cover where a redirect leads, as in Next.js: many sites
    /// send images from another host. The server still refuses private addresses there.
    ///
    /// # Errors
    ///
    /// Returns what to tell the client.
    pub fn source(&self, url: &str, is_redirect: bool) -> Result<Checked, String> {
        let error = |text: &str| Err(format!("\"url\" parameter {text}"));
        if url.encode_utf16().count() > 3072 {
            return error("is too long");
        }
        if url.starts_with("//") {
            return error("cannot be a protocol-relative URL (//)");
        }
        if url.starts_with('/') {
            let Ok(parsed) = Url::parse("http://n").and_then(|base| base.join(url)) else {
                return error("is invalid");
            };
            // Next.js throws here, and answers 500.
            let Some(path) = decode(parsed.path()) else {
                return error("is invalid");
            };
            if is_recursive(&path) {
                return error("cannot be recursive");
            }
            let matches = |all: &Vec<Pattern>| all.iter().any(|p| p.matches_path(&parsed));
            if !is_redirect && !self.local.as_ref().is_none_or(matches) {
                return error("is not allowed");
            }
            return Ok(Checked {
                href: url.to_owned(),
                is_absolute: false,
            });
        }
        let parsed = Url::parse(url).ok();
        let Some(parsed) = parsed.filter(|url| matches!(url.scheme(), "http" | "https")) else {
            return error("is invalid");
        };
        let host = parsed.host_str().unwrap_or_default();
        let is_allowed = self.settings.domains.iter().any(|domain| domain == host)
            || self.remote.iter().any(|pattern| pattern.matches(&parsed));
        if !is_redirect && !is_allowed {
            return error("is not allowed");
        }
        Ok(Checked {
            href: parsed.into(),
            is_absolute: true,
        })
    }
}
