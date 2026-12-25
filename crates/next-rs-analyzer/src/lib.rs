//! Route analysis for next-rs.
//!
//! Phase 0 prototype. The first slice finds the routes of a project from its files, as
//! `next build` does. The reference is the route discovery of the pinned Next.js
//! (`compat/oracle/discover-routes.mjs`); its output is the golden file of each fixture in
//! `fixtures/routes/`. Each rule below names the Next.js 16.5.3 function it follows.
//!
//! The second slice ([`analyze`]) follows each route's imports and says which execution tier it
//! can use, with a reason for every rejection.
//!
//! Not covered yet: metadata files (`icon.png`, `sitemap.ts`, ...), custom `pageExtensions`,
//! and `route.go` (out of scope for next-rs, BLD-3).

mod analyze;
mod graph;
mod module;

pub use analyze::{Components, Reason, Rendering, Report, RouteReport, Tier, analyze};

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The default of `next.config.js` `pageExtensions`.
pub(crate) const PAGE_EXTENSIONS: [&str; 4] = ["tsx", "ts", "jsx", "js"];

/// What kind of output a route file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// An App Router `page` file, or a Pages Router page.
    Page,
    /// An App Router `route` file (route handler).
    Route,
    /// A Pages Router API route (`pages/api/**`).
    Api,
}

/// One route and the file that defines it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRoute {
    /// The route as Next.js names it, for example `/blog/[slug]`.
    pub route: String,
    pub kind: RouteKind,
    /// The file, relative to the project directory, with `/` separators.
    pub file: String,
}

/// The routes of a project, for each router. Each list is sorted by route, then by file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routes {
    pub app: Vec<DiscoveredRoute>,
    pub pages: Vec<DiscoveredRoute>,
}

/// Why routes could not be found.
#[derive(Debug)]
pub enum DiscoverError {
    /// The project has neither `app/` nor `pages/` (nor under `src/`).
    NoRouteDirs,
    /// `app/` and `pages/` are not in the same folder.
    SplitRouteDirs,
    Io(io::Error),
}

impl fmt::Display for DiscoverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The messages are those of Next.js `findPagesDir`.
        match self {
            Self::NoRouteDirs => f.write_str(
                "Couldn't find any `pages` or `app` directory. Please create one under the project root",
            ),
            Self::SplitRouteDirs => {
                f.write_str("`pages` and `app` directories should be under the same folder")
            }
            Self::Io(e) => write!(f, "cannot read the project: {e}"),
        }
    }
}

impl std::error::Error for DiscoverError {}

impl From<io::Error> for DiscoverError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Finds the routes of the Next.js project in `project_dir`.
///
/// # Errors
///
/// Returns an error when the project has no route directory, when `app/` and `pages/` are in
/// different folders, or when a directory cannot be read.
pub fn discover_routes(project_dir: &Path) -> Result<Routes, DiscoverError> {
    let (app_dir, pages_dir) = find_pages_dir(project_dir)?;
    let mut routes = Routes::default();
    // `discoverRoutes`: the pages directory counts only when the project is not app-only, and a
    // project with a pages directory never is.
    if let Some(dir) = &pages_dir {
        routes.pages = pages_routes(project_dir, dir)?;
    }
    if let Some(dir) = &app_dir {
        routes.app = app_routes(project_dir, dir)?;
    }
    Ok(routes)
}

/// `findPagesDir` and `findDir`: `./name` first, then `./src/name`.
fn find_pages_dir(project_dir: &Path) -> Result<(Option<PathBuf>, Option<PathBuf>), DiscoverError> {
    let find = |name: &str| {
        [project_dir.join(name), project_dir.join("src").join(name)]
            .into_iter()
            .find(|p| p.exists())
    };
    let pages = find("pages");
    let app = find("app");
    match (&app, &pages) {
        (None, None) => Err(DiscoverError::NoRouteDirs),
        (Some(a), Some(p)) if a.parent() != p.parent() => Err(DiscoverError::SplitRouteDirs),
        _ => Ok((app, pages)),
    }
}

/// `collectAppFiles`, `createPagesMapping` (app) and `processAppRoutes`.
fn app_routes(project_dir: &Path, app_dir: &Path) -> Result<Vec<DiscoveredRoute>, DiscoverError> {
    // `ignorePartFilter`: private folders and files (`_name`) are skipped with everything below.
    let files = read_dir_recursive(app_dir, &|name| name.starts_with('_'))?;
    // Keyed by page key, as `Object.fromEntries` does: a later file with the same key wins.
    let mut by_key = BTreeMap::new();
    for rel in files {
        let Some(kind) = app_leaf(&rel) else {
            continue;
        };
        // `getPageFromPath` strips the extension; Turbopack's `%5F` becomes `_`.
        let key = strip_extension(&rel).replace("%5F", "_");
        by_key.insert(key, (rel, kind));
    }
    let mut out: Vec<DiscoveredRoute> = by_key
        .into_iter()
        .map(|(key, (rel, kind))| DiscoveredRoute {
            route: normalize_app_path(&key),
            kind,
            file: project_relative(project_dir, app_dir, &rel),
        })
        .collect();
    sort_routes(&mut out);
    Ok(out)
}

/// The leaf matcher of `createValidFileMatcher`: `page.<ext>` or `route.<ext>` as the file name.
/// `not-found` at the root maps to the skipped `/_not-found` entry, so it is not matched here.
fn app_leaf(rel: &str) -> Option<RouteKind> {
    let name = rel.rsplit('/').next()?;
    let (stem, ext) = name.split_once('.')?;
    if !PAGE_EXTENSIONS.contains(&ext) {
        return None;
    }
    match stem {
        "page" => Some(RouteKind::Page),
        "route" => Some(RouteKind::Route),
        _ => None,
    }
}

/// `normalizeAppPath`: drops empty, group `(x)` and parallel `@x` segments, and a final `page` or
/// `route` segment.
fn normalize_app_path(key: &str) -> String {
    let segments: Vec<&str> = key.split('/').collect();
    let last = segments.len() - 1;
    let mut path = String::new();
    for (i, segment) in segments.iter().enumerate() {
        let is_group = segment.starts_with('(') && segment.ends_with(')');
        let is_leaf = i == last && (*segment == "page" || *segment == "route");
        if segment.is_empty() || is_group || segment.starts_with('@') || is_leaf {
            continue;
        }
        path.push('/');
        path.push_str(segment);
    }
    if path.is_empty() {
        path.push('/');
    }
    path
}

/// `collectPagesFiles`, `createPagesMapping` (pages) and `processPageRoutes`.
fn pages_routes(
    project_dir: &Path,
    pages_dir: &Path,
) -> Result<Vec<DiscoveredRoute>, DiscoverError> {
    let files = read_dir_recursive(pages_dir, &|_| false)?;
    let mut by_key = BTreeMap::new();
    for rel in files {
        // `validExtensionFileRegex`, and `.d.ts` files are not pages.
        let has_page_extension = strip_extension(&rel) != rel;
        if !has_page_extension || rel.ends_with(".d.ts") {
            continue;
        }
        by_key.insert(page_from_path(&rel), rel);
    }
    let mut out = Vec::new();
    for (route, rel) in by_key {
        let kind = if route.starts_with("/api/") {
            RouteKind::Api
        } else if is_reserved_page(&route) {
            continue;
        } else {
            RouteKind::Page
        };
        out.push(DiscoveredRoute {
            route,
            kind,
            file: project_relative(project_dir, pages_dir, &rel),
        });
    }
    sort_routes(&mut out);
    Ok(out)
}

/// `getPageFromPath`: strips the extension and a final `/index`; the empty page is `/`.
fn page_from_path(rel: &str) -> String {
    let page = strip_extension(rel);
    let page = page.strip_suffix("/index").unwrap_or(&page);
    if page.is_empty() {
        "/".to_owned()
    } else {
        page.to_owned()
    }
}

/// `RESERVED_PAGE` of next/dist/build/utils: `/^\/(_app|_error|_document|api(\/|$))/`.
fn is_reserved_page(page: &str) -> bool {
    let Some(rest) = page.strip_prefix('/') else {
        return false;
    };
    rest.starts_with("_app")
        || rest.starts_with("_error")
        || rest.starts_with("_document")
        || rest == "api"
        || rest.starts_with("api/")
}

/// Removes the longest page extension, keeping a leading `/` (`/blog/[slug].tsx` -> `/blog/[slug]`).
fn strip_extension(rel: &str) -> String {
    let mut exts = PAGE_EXTENSIONS;
    exts.sort_by_key(|e| std::cmp::Reverse(e.len()));
    for ext in exts {
        if let Some(stem) = rel.strip_suffix(ext).and_then(|s| s.strip_suffix('.')) {
            return stem.to_owned();
        }
    }
    rel.to_owned()
}

/// `relative` path from the project to a file of `dir`, with `/` separators.
fn project_relative(project_dir: &Path, dir: &Path, rel: &str) -> String {
    let base = dir.strip_prefix(project_dir).unwrap_or(dir);
    let base: Vec<String> = base
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    format!("{}{rel}", base.join("/"))
}

/// Sorted by route, then file, in plain byte order (as the oracle sorts).
fn sort_routes(routes: &mut [DiscoveredRoute]) {
    routes.sort_by(|a, b| a.route.cmp(&b.route).then_with(|| a.file.cmp(&b.file)));
}

/// `recursiveReadDir`: every file below `root` as `/relative/path`, skipping any entry whose name
/// matches `ignore_part` (and all below it). Symbolic links are followed, as Next.js does.
fn read_dir_recursive(root: &Path, ignore_part: &dyn Fn(&str) -> bool) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if ignore_part(&name) {
                continue;
            }
            let path = entry.path();
            let file_type = entry.file_type()?;
            let is_dir = if file_type.is_symlink() {
                match fs::metadata(&path) {
                    Ok(meta) => meta.is_dir(),
                    // A dangling link is skipped, as Next.js skips ENOENT.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e),
                }
            } else {
                file_type.is_dir()
            };
            if is_dir {
                dirs.push(path);
            } else {
                let rel = path.strip_prefix(root).unwrap_or(&path);
                let rel: Vec<String> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push(format!("/{}", rel.join("/")));
            }
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmp_1_normalize_app_path_drops_groups_slots_and_leaf() {
        assert_eq!(normalize_app_path("/page"), "/");
        assert_eq!(normalize_app_path("/(shop)/cart/page"), "/cart");
        assert_eq!(
            normalize_app_path("/feed/@modal/(.)photo/[id]/page"),
            "/feed/(.)photo/[id]"
        );
        assert_eq!(normalize_app_path("/api/hello/route"), "/api/hello");
        // Only the last segment is a leaf.
        assert_eq!(normalize_app_path("/page/about/page"), "/page/about");
    }

    #[test]
    fn cmp_1_reserved_pages_follow_the_nextjs_regex() {
        for page in [
            "/_app",
            "/_document",
            "/_error",
            "/api",
            "/api/x",
            "/_apple",
        ] {
            assert!(is_reserved_page(page), "{page}");
        }
        for page in ["/", "/apis", "/404", "/app"] {
            assert!(!is_reserved_page(page), "{page}");
        }
    }

    #[test]
    fn cmp_1_page_from_path_strips_extension_and_index() {
        assert_eq!(page_from_path("/index.tsx"), "/");
        assert_eq!(page_from_path("/docs/index.js"), "/docs");
        assert_eq!(page_from_path("/blog/[slug].tsx"), "/blog/[slug]");
    }
}
