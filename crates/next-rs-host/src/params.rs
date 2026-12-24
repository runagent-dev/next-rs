//! The parameters of a dynamic route (`getRouteMatcher` in `shared/lib/router/utils/route-matcher.ts`).

use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};

/// A parameter is not UTF-8 (`DecodeError`). The answer is 400.
#[derive(Debug, PartialEq, Eq)]
pub struct NotText;

/// The parameters of `path` for `route`, for example `/shop/[id]`. `None` when the route has none, or
/// when the path does not fit: then the handler decides.
pub fn of(route: &str, path: &str) -> Option<Result<Value, NotText>> {
    if !route.contains('[') {
        return None;
    }
    let mut out = Map::new();
    let mut rest = segments(path);
    for segment in segments(route) {
        let optional = segment
            .strip_prefix("[[...")
            .and_then(|s| s.strip_suffix("]]"));
        let all = segment
            .strip_prefix("[...")
            .and_then(|s| s.strip_suffix(']'));
        if let Some(name) = optional.or(all) {
            let values: Result<Vec<Value>, NotText> =
                rest.map(|s| decode(s).map(Value::from)).collect();
            let values = match values {
                Ok(values) => values,
                Err(e) => return Some(Err(e)),
            };
            // Nothing comes after it.
            if !values.is_empty() {
                out.insert(name.to_owned(), values.into());
                return Some(Ok(out.into()));
            }
            return optional.map(|_| Ok(out.into()));
        }
        let given = rest.next()?;
        if let Some(name) = segment.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            match decode(given) {
                Ok(value) => out.insert(name.to_owned(), value.into()),
                Err(e) => return Some(Err(e)),
            };
        } else if segment.contains('[') || !same(segment, given) {
            // An interception route, for example `(.)[id]`.
            return None;
        }
    }
    rest.next().is_none().then(|| Ok(out.into()))
}

fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|s| !s.is_empty())
}

fn decode(segment: &str) -> Result<String, NotText> {
    let text = percent_decode_str(segment).decode_utf8();
    text.map(Into::into).map_err(|_| NotText)
}

fn same(segment: &str, given: &str) -> bool {
    segment.eq_ignore_ascii_case(given)
        || decode(given).is_ok_and(|given| segment.eq_ignore_ascii_case(&given))
}

#[cfg(test)]
mod tests {
    use super::{NotText, of};
    use serde_json::json;

    #[test]
    fn rte_1_parameters_of_a_dynamic_route() {
        for (route, path, params) in [
            ("/shop/[id]", "/shop/a%2Fb/", json!({"id": "a/b"})),
            ("/[a]/x/[b]", "/1/x/2", json!({"a": "1", "b": "2"})),
            ("/p/[...id]", "/p/a/b%20c", json!({"id": ["a", "b c"]})),
            ("/p/[[...id]]", "/p/a", json!({"id": ["a"]})),
            ("/p/[[...id]]", "/p", json!({})),
        ] {
            assert_eq!(of(route, path), Some(Ok(params)), "{route} {path}");
        }
        for (route, path) in [
            ("/shop", "/shop"),
            ("/shop/[id]", "/shop"),
            ("/shop/[id]", "/other/1"),
            ("/shop/[id]", "/shop/1/2"),
            ("/p/[...id]", "/p"),
            ("/feed/(.)[id]", "/feed/1"),
        ] {
            assert_eq!(of(route, path), None, "{route} {path}");
        }
        assert_eq!(of("/shop/[id]", "/shop/%ff"), Some(Err(NotText)));
    }
}
