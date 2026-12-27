//! What next-rs can do and Next.js cannot. All of it is off until the config asks for it
//! (docs/decisions/0006-caching.md).

use serde::Deserialize;

/// The names, for the usage and for errors.
const NAMES: &str = "\"all\", or a list of \"keep-revalidations\"";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Setting")]
pub struct Extras {
    /// What the app revalidated is still there after a restart of the server (CAC-3).
    pub keep_revalidations: bool,
}

/// `"all"` or `["one", "two"]`.
#[derive(Deserialize)]
#[serde(untagged, expecting = "expected \"all\" or a list of names")]
enum Setting {
    One(String),
    List(Vec<String>),
}

impl TryFrom<Setting> for Extras {
    type Error = String;

    fn try_from(setting: Setting) -> Result<Self, String> {
        match setting {
            Setting::One(name) if name == "all" => Ok(Self::ALL),
            Setting::One(_) => Err(format!("expected {NAMES}")),
            Setting::List(names) => Self::of(names.iter().map(String::as_str)),
        }
    }
}

impl Extras {
    const ALL: Self = Self {
        keep_revalidations: true,
    };

    /// The value of `--extras`: `all`, or names with commas between them.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text == "all" {
            return Ok(Self::ALL);
        }
        Self::of(text.split(','))
    }

    fn of<'a>(names: impl Iterator<Item = &'a str>) -> Result<Self, String> {
        let mut extras = Self::default();
        for name in names {
            match name {
                "keep-revalidations" => extras.keep_revalidations = true,
                // Without the text, which can be a secret in the wrong place (SEC-1).
                _ => return Err(format!("there is no such extra. Expected {NAMES}")),
            }
        }
        Ok(extras)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cac_3_extras_are_off_until_somebody_asks_for_them() {
        assert_eq!(
            Extras::default(),
            Extras {
                keep_revalidations: false
            }
        );
        assert_eq!(Extras::parse("all"), Ok(Extras::ALL));
        let kept = Extras::parse("keep-revalidations").expect("a name");
        assert!(kept.keep_revalidations);
        for bad in [
            "",
            "hunter2",
            "keep-revalidations,",
            "all,keep-revalidations",
        ] {
            let error = Extras::parse(bad).expect_err(bad);
            assert!(!error.contains("hunter2"), "{error}");
        }
    }
}
