//! Reads an `env_file`: the variables of one app.
//!
//! The format is that of the `.env` files of Next.js (`parse` of dotenv, in `@next/env`), with three
//! differences. A `$` is only a `$`, because a password can have one. A line that is not a variable is
//! an error, where dotenv leaves it out. And so is a value that begins with a quote and has no end of it
//! or more text after it, where dotenv makes the quote a part of the value.

/// The variables in the order of the file. An error names the line and never its text, which can be
/// a secret (SEC-1).
pub fn parse(text: &str) -> Result<Vec<(String, String)>, String> {
    // Editors on Windows can begin a file with this mark.
    let text = text.trim_start_matches('\u{feff}');
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut rest = text.as_str();
    let mut all = vec![];
    while !rest.is_empty() {
        let line = text[..text.len() - rest.len()].matches('\n').count() + 1;
        let wrong = |what: &str| format!("line {line} {what}");
        let end = rest.find('\n').unwrap_or(rest.len());
        let this = rest[..end].trim_start();
        if this.is_empty() || this.starts_with('#') {
            rest = rest.get(end + 1..).unwrap_or_default();
            continue;
        }
        let whole = &rest[..end];
        // Also `name: value`, with any space after the colon and none before it.
        let is_colon = |at: usize| {
            whole[at + 1..].starts_with(char::is_whitespace)
                && !whole[..at].ends_with(char::is_whitespace)
        };
        let (at, _) = whole
            .char_indices()
            .find(|(at, c)| *c == '=' || *c == ':' && is_colon(*at))
            .ok_or_else(|| wrong("has no `=`"))?;
        let (name, plain) = (&whole[..at], &whole[at + 1..]);
        let name = name.trim();
        let name = match name.split_once(char::is_whitespace) {
            Some(("export", name)) => name.trim_start(),
            _ => name,
        };
        let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
        if name.is_empty() || !name.chars().all(is_part) {
            return Err(wrong("does not start with the name of a variable"));
        }
        // A value in quotes can have more lines, so it is not only `plain`.
        let from_value = &rest[end - plain.trim_start().len()..];
        let quote = from_value
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\'' | '`'));
        let value;
        (value, rest) = if let Some(quote) = quote {
            let inside = &from_value[1..];
            let (value, after) = match closing(inside, quote) {
                Ok(close) => (&inside[..close], &inside[close + 1..]),
                Err(why) => {
                    let value = with_quotes_inside(plain, quote).ok_or_else(|| wrong(why))?;
                    (value, &rest[end..])
                }
            };
            let end = after.find('\n').unwrap_or(after.len());
            let mut value = value.to_owned();
            if quote == '"' {
                value = value.replace("\\n", "\n").replace("\\r", "\r");
            }
            (value, after.get(end + 1..).unwrap_or_default())
        } else {
            let value = plain.split('#').next().unwrap_or_default();
            let next = rest.get(end + 1..).unwrap_or_default();
            (value.trim().to_owned(), next)
        };
        if value.contains('\0') {
            return Err(wrong("has a zero byte"));
        }
        all.push((name.to_owned(), value));
    }
    Ok(all)
}

/// Where the quote ends that began before `text`. As in the pattern of dotenv, a quote after a backslash is
/// a part of the value, unless the line cannot be read that way: `"C:\dir\"`. The backslash stays.
fn closing(text: &str, quote: char) -> Result<usize, &'static str> {
    let mut quotes = vec![];
    for (at, _) in text.match_indices(quote) {
        quotes.push(at);
        if !text[..at].ends_with('\\') {
            break;
        }
    }
    if quotes.is_empty() {
        return Err("has a quote without its end");
    }
    let is_end = |at: &usize| {
        let after = text[at + 1..].lines().next().unwrap_or_default();
        let after = after.trim_start();
        after.is_empty() || after.starts_with('#')
    };
    let end = quotes.into_iter().rev().find(is_end);
    end.ok_or("has more text after its value")
}

/// The value of `"say "hi" now"`. dotenv reads such a line as one without quotes, up to a `#`, and then takes the
/// outer ones away. Where that leaves the first quote in the value, we say that something is wrong.
fn with_quotes_inside(plain: &str, quote: char) -> Option<&str> {
    let value = plain.split('#').next().unwrap_or_default().trim();
    value.strip_prefix(quote)?.strip_suffix(quote)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn app_1_an_env_file_reads_as_in_next_js() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/env/basic");
        let read = |name: &str| std::fs::read_to_string(format!("{folder}/{name}")).expect("reads");
        let ours = parse(&read("app.env")).expect("parses");
        let ours: BTreeMap<_, _> = ours.into_iter().collect();
        let golden: BTreeMap<String, String> =
            serde_json::from_str(&read("expected.env.json")).expect("golden");
        assert_eq!(ours, golden);
    }

    #[test]
    fn sec_1_an_error_in_an_env_file_does_not_show_its_text() {
        for (text, line) in [
            ("A=1\nhunter2\n", 2),
            ("A=1\n\nB=\"hunter2\nx\n", 3),
            ("A=\"1\n2\"\nB='x' hunter2", 3),
            ("hunter2 x=1", 1),
            ("=hunter2", 1),
            // Not a variable for dotenv either.
            ("A : hunter2", 1),
            ("A=hunter2\0", 1),
        ] {
            let error = parse(text).expect_err(text);
            assert!(error.starts_with(&format!("line {line} ")), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
        }
    }

    #[test]
    fn app_1_a_dollar_is_only_a_dollar() {
        let all = parse("A=pa$$word$HOME\r\nB='$A'").expect("parses");
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(all, [pair("A", "pa$$word$HOME"), pair("B", "$A")]);
    }
}
