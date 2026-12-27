//! Pages Router data URLs (`next-data.ts`): `/_next/data/<build>/a.json` stands for `/a`.

use url::Url;

use crate::Router;
use crate::resolve::is_template;

impl Router {
    fn data_prefix(&self) -> String {
        format!("{}/_next/data/{}/", self.base_path, self.build_id)
    }

    pub(crate) fn is_data_url(&self, url: &Url) -> bool {
        let path = url.path();
        // `NextDataPathnameNormalizer` looks at the end too, `@next/routing` does not.
        let ends = !self.like_next_start || path.strip_suffix(".json").is_some();
        self.normalize_next_data && ends && path.starts_with(&self.data_prefix())
    }

    /// An address of this build's data that names no page. With a base path, `next start` lets middleware
    /// see it.
    pub(crate) fn is_unknown_data(&self, url: &Url) -> bool {
        self.normalize_next_data
            && self.base_path.is_empty()
            && url.path().starts_with(&self.data_prefix())
    }

    /// `normalizeNextDataUrl`
    pub(crate) fn normalize_data(&self, url: &mut Url) {
        let Some(page) = url.path().strip_prefix(&self.data_prefix()) else {
            return;
        };
        let page = page.strip_suffix(".json").unwrap_or(page);
        // `denormalizePagePath`
        let inner = page
            .strip_prefix("index/")
            .filter(|rest| self.like_next_start && !is_template(rest));
        let mut path = if inner.is_some() || page != "index" {
            let page = inner.unwrap_or(page);
            format!("{}/{page}", self.base_path)
        } else if self.base_path.is_empty() {
            "/".to_owned()
        } else {
            self.base_path.clone()
        };
        // `maybeAddTrailingSlash`
        if self.adds_slash && !path.ends_with('/') {
            path.push('/');
        }
        url.set_path(&path);
    }

    /// `denormalizeNextDataUrl`
    pub(crate) fn denormalize_data(&self, url: &mut Url) {
        if let Some(path) = self.data_name(url.path()) {
            url.set_path(&path);
        }
    }

    /// The name of the data of a page. An address outside of the base path has none.
    pub(crate) fn data_name(&self, path: &str) -> Option<String> {
        if path.starts_with(&self.data_prefix()) {
            return None;
        }
        let page = path.strip_prefix(&self.base_path);
        let page =
            page.filter(|rest| !self.like_next_start || rest.is_empty() || rest.starts_with('/'));
        let page = if self.like_next_start {
            page?
        } else {
            page.unwrap_or(path)
        };
        let page = if self.like_next_start {
            page.strip_suffix('/').unwrap_or(page)
        } else {
            page
        };
        let page = if page.is_empty() || page == "/" {
            "/index"
        } else {
            page
        };
        Some(format!(
            "{}/_next/data/{}{page}.json",
            self.base_path, self.build_id
        ))
    }
}
