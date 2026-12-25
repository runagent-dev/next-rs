//! CAC-7: the rules of the image optimizer say what those of Next.js 16.5.3 say
//! (`fixtures/images/<case>/expected.images.json`, written by `scripts/oracle.sh regen`).

use std::path::Path;

use next_rs_image::{Format, Rules, content_disposition, is_animated, max_age};
use serde_json::{Value, json};
use url::form_urlencoded;

fn golden() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/images/rules/expected.images.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{}: {e}; run scripts/oracle.sh regen", path.display()));
    serde_json::from_str(&text).expect("JSON")
}

fn list<'a>(value: &'a Value, name: &str) -> &'a [Value] {
    let list = value[name].as_array().expect("a list");
    assert_ne!(list.len(), 0);
    list
}

fn bytes(hex: &str) -> Vec<u8> {
    let digits = hex.as_bytes().chunks(2);
    digits
        .map(|two| {
            let two = std::str::from_utf8(two).expect("ASCII");
            u8::from_str_radix(two, 16).expect("hex")
        })
        .collect()
}

#[test]
fn cac_7_the_parameters_of_a_request() {
    let mut wrong = vec![];
    for case in list(&golden(), "params") {
        let settings = serde_json::from_value(case["settings"].clone()).expect("settings");
        let rules = Rules::new(settings, case["basePath"].as_str().expect("text"));
        for expected in list(case, "results") {
            let query = expected["query"].as_str().expect("text");
            let accept = expected["accept"].as_str().unwrap_or_default();
            let pairs: Vec<_> = form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
            let mut want = expected.clone();
            let mut got = json!({ "query": query });
            if !expected["accept"].is_null() {
                got["accept"] = json!(accept);
            }
            match rules.check(&pairs, accept) {
                Ok(params) => {
                    got["href"] = json!(params.source.href);
                    got["isAbsolute"] = json!(params.source.is_absolute);
                    got["isStatic"] = json!(params.is_static);
                    got["width"] = json!(params.width);
                    got["quality"] = json!(params.quality);
                    got["mimeType"] = json!(params.format.map_or("", Format::mime));
                }
                Err(e) => got["errorMessage"] = json!(e),
            }
            // Reviewed differences. An address that cannot be decoded throws in Next.js, which
            // answers 500: it is the client's error.
            if want["throws"] == "URIError" {
                want.as_object_mut().expect("object").remove("throws");
                want["errorMessage"] = json!("\"url\" parameter is invalid");
            }
            // Next.js takes the parameter for a part of the type, and then knows no such type.
            if want["mimeType"] == "image/webp;level=1" {
                want["mimeType"] = json!("image/webp");
            }
            if got != want {
                wrong.push(format!("next: {want}\nours: {got}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn cac_7_the_type_comes_from_the_bytes() {
    for case in list(&golden(), "types") {
        let hex = case["hex"].as_str().expect("text");
        // Next.js knows it, and refuses it because it is no image.
        let expected = case["type"].as_str().filter(|t| *t != "application/pdf");
        let found = Format::detect(&bytes(hex)).map(Format::mime);
        assert_eq!(found, expected, "{}", &hex[..hex.len().min(80)]);
    }
}

#[test]
fn cac_7_animated_images() {
    for case in list(&golden(), "animated") {
        let hex = case["hex"].as_str().expect("text");
        assert_eq!(json!(is_animated(&bytes(hex))), case["animated"], "{hex}");
    }
}

#[test]
fn cac_7_names_and_types_of_an_answer() {
    for case in list(&golden(), "answers") {
        let text = |name: &str| case[name].as_str().expect("text");
        let format = Format::from_mime(text("type")).expect("a format");
        assert_eq!(format.extension(), text("extension"));
        let back = Format::from_extension(text("extension")).expect("a format");
        assert_eq!(back.mime(), text("back"));
        let ours = content_disposition(text("disposition"), text("url"), format);
        let ours: String = ours.into_iter().map(char::from).collect();
        assert_eq!(ours, text("contentDisposition"));
    }
}

#[test]
fn cac_7_the_age_that_a_source_allows() {
    for case in list(&golden(), "maxAge") {
        let value = case["value"].as_str().unwrap_or_default();
        assert_eq!(json!(max_age(value)), case["seconds"], "{value}");
    }
}
