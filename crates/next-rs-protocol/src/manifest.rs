//! `next-rs-manifest.json`, written by `packages/adapter/index.mjs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use next_rs_router::{Condition, I18n, Owner, RouterConfig, Routing};
use percent_encoding::percent_decode_str;
use serde::Deserialize;

/// The manifest version that this server reads (BLD-4).
pub const SCHEMA_VERSION: u32 = 4;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
// Each one is a setting of next.config.
#[allow(clippy::struct_excessive_bools)]
pub struct Manifest {
    pub schema_version: u32,
    pub next_version: String,
    pub build_id: String,
    pub base_path: String,
    /// The folder of the app in `files`.
    pub project_dir: PathBuf,
    /// `.next`, from there. After `load` the whole path.
    pub dist_dir: PathBuf,
    #[serde(default)]
    pub trailing_slash: bool,
    /// `skipProxyUrlNormalize` of next.config.
    #[serde(default)]
    pub skips_url_normalize: bool,
    /// `experimental.clientParamParsingOrigins`
    #[serde(default)]
    pub param_origins: Vec<String>,
    /// Only rewrites lead to pages (`useFileSystemPublicRoutes: false`).
    #[serde(default)]
    pub hides_pages: bool,
    pub powered_by_header: bool,
    /// Compress responses (`compress` of next.config).
    pub compress: bool,
    /// Check the `_rsc` parameter of RSC requests (`experimental.validateRSCRequestHeaders`).
    pub validate_rsc: bool,
    /// The output for "not found".
    pub not_found: Output,
    #[serde(default)]
    pub error: ErrorPage,
    /// `i18n` of next.config.
    #[serde(default)]
    pub i18n: Option<I18n>,
    /// The pages for errors in each language. The worker reads more of it.
    #[serde(default)]
    pub by_locale: BTreeMap<String, ByLocale>,
    /// The path in front of `/_next` in the addresses of assets, when it is not the base path.
    #[serde(default)]
    pub asset_prefix: String,
    pub routing: Routing,
    /// The values of `fetch` and `unstable_cache` that the build made, by the names of their files.
    #[serde(default)]
    pub values: Vec<PathBuf>,
    /// The app has a `cacheHandler` or `cacheHandlers`.
    #[serde(default)]
    pub own_cache: bool,
    /// By URL pathname, percent-encoded as in a request.
    pub outputs: BTreeMap<String, Output>,
    /// The RSC data of pages, by the name that the build gives it. Not for URLs: `next start` knows
    /// this data only by the headers of a request, and the rules for a page would not see it.
    #[serde(default)]
    pub data: BTreeMap<String, Output>,
    /// Send `ETag` headers (`generateEtags` of next.config).
    pub etags: bool,
    /// What `res.revalidate()` sends (`previewModeId`). A secret of the server and the app.
    #[serde(default)]
    pub preview_id: Option<String>,
    /// How long another server that a rewrite leads to may be silent, in milliseconds. `None`: for ever.
    #[serde(default)]
    pub proxy_timeout: Option<u64>,
    /// What runs before a request that one of `routing.middleware_matchers` matches.
    #[serde(default)]
    pub middleware: Option<Middleware>,
    /// The settings of `next/image`. `None` when the app does without our optimizer.
    #[serde(default)]
    pub images: Option<ImageSettings>,
}

/// `_error` of the Pages Router, for any status. The worker reads more of it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ErrorPage {
    #[serde(default)]
    pub run: Option<PathBuf>,
}

/// What differs in one language.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ByLocale {
    #[serde(default)]
    pub not_found: Option<Output>,
}

/// `proxy.ts` or `middleware.ts`. The worker reads more of it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Middleware {
    pub run: PathBuf,
    /// How much of the body of a request it can read, in bytes (`experimental.proxyClientMaxBodySize`).
    pub body_limit: usize,
}

/// `images` of next.config, with what `imageSettings` of the adapter adds.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
// Each one is a setting of next.config.
#[allow(clippy::struct_excessive_bools)]
pub struct ImageSettings {
    /// `deviceSizes` and `imageSizes`
    pub widths: Vec<u32>,
    /// `None` allows all.
    #[serde(default)]
    pub qualities: Option<Vec<u8>>,
    /// The types to make for a browser that knows them, by preference.
    pub formats: Vec<String>,
    /// In seconds.
    pub minimum_cache_ttl: i64,
    pub domains: Vec<String>,
    pub remote_patterns: Vec<ImagePattern>,
    /// `None` allows all.
    #[serde(default)]
    pub local_patterns: Option<Vec<ImagePattern>>,
    pub maximum_redirects: u32,
    /// The most bytes that a source may have.
    pub maximum_response_body: u64,
    /// In bytes. `None`: half of what the disk has free.
    #[serde(default)]
    pub maximum_disk_cache_size: Option<u64>,
    /// `dangerouslyAllowLocalIP`
    pub allow_local_ip: bool,
    /// `dangerouslyAllowSVG`
    pub allow_svg: bool,
    pub content_security_policy: String,
    pub content_disposition: String,
    pub max_input_pixels: u64,
    pub timeout_in_seconds: u64,
    pub mozjpeg: bool,
    /// How many images to make at a time.
    #[serde(default)]
    pub concurrency: Option<usize>,
    /// Whether to keep the images on disk (`experimental.isrFlushToDisk`).
    pub keep: bool,
}

/// Which addresses may give an image. The hostname and the pathname are regular expressions.
#[derive(Debug, Clone, Deserialize)]
pub struct ImagePattern {
    #[serde(default)]
    pub protocol: Option<String>,
    /// Only for other servers.
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub port: Option<String>,
    pub pathname: String,
    /// The query with its `?`.
    #[serde(default)]
    pub search: Option<String>,
}

/// What made an output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    AppPage,
    AppRoute,
    Pages,
    PagesApi,
}

impl Kind {
    /// Part of the App Router.
    #[must_use]
    pub fn is_app(self) -> bool {
        matches!(self, Self::AppPage | Self::AppRoute)
    }
}

/// One output. Files are relative to `<build>/files`.
#[derive(Debug, Clone, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Output {
    /// A handler that a worker runs.
    Function { kind: Kind, run: PathBuf },
    Static {
        file: PathBuf,
        content_type: String,
        /// The name holds a hash of the content, so browsers may keep it forever.
        immutable: bool,
        /// Headers that `next start` adds unless next.config sets `Cache-Control`.
        #[serde(default)]
        headers: BTreeMap<String, Vec<String>>,
    },
    /// The image optimizer of the server.
    Image,
    Prerender {
        kind: Kind,
        /// The handler that renders it. A page without data has none.
        run: Option<PathBuf>,
        /// Answers only GET and HEAD, and what could be a Server Action.
        read_only: bool,
        /// Requests that must reach the handler: Server Actions, for example.
        bypass_for: Vec<Condition>,
        /// Present when the server may send it without a worker.
        page: Option<Prerender>,
        /// The dynamic route that this is a path of, or the shell for a part of its paths, such as
        /// `/en/[id]` of `/[lang]/[id]`.
        #[serde(default)]
        route: Option<String>,
    },
}

impl Prerender {
    /// The file that tells whether there is a newer version. No other page has the same.
    #[must_use]
    pub fn own_file(&self) -> &Path {
        self.newer.as_deref().unwrap_or(&self.file)
    }
}

fn is_plain(file: &Path) -> bool {
    file.components().all(|c| matches!(c, Component::Normal(_)))
}

/// A complete prerender that no timer revalidates.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prerender {
    pub file: PathBuf,
    /// Where a worker writes a newer version, when that is not `file`: a page that said "not found" during the build has
    /// the file of the 404 page.
    #[serde(default)]
    pub newer: Option<PathBuf>,
    pub status: u16,
    pub headers: BTreeMap<String, Vec<String>>,
    pub etag: Option<String>,
    /// `generateETag` of the file as the build wrote it, when a worker can write it again.
    #[serde(default)]
    pub hash: Option<String>,
    /// The same of the file with its status and headers, if there is one: `file` with the ending `.meta`.
    #[serde(default)]
    pub meta_hash: Option<String>,
    /// How many seconds after the file was written the worker has to look at the page.
    #[serde(default)]
    pub revalidate: Option<u64>,
    /// The value of the draft mode cookie.
    pub bypass_token: Option<String>,
}

#[derive(Debug)]
pub enum ManifestError {
    Read(PathBuf, std::io::Error),
    Parse(PathBuf, serde_json::Error),
    /// The build is from another version of next-rs.
    Version(u32),
    /// A file of the manifest is outside the build, or missing.
    BadFile {
        output: String,
        file: PathBuf,
    },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(path, e) => write!(
                f,
                "cannot read {}: {e}. Run `next-rs build <app>` first, then start its .next-rs folder",
                path.display()
            ),
            Self::Parse(path, e) => write!(f, "{} is not a next-rs manifest: {e}", path.display()),
            Self::Version(v) => write!(
                f,
                "the build has manifest version {v}, and this next-rs reads version {SCHEMA_VERSION}. Build the app again with this next-rs"
            ),
            Self::BadFile { output, file } => write!(
                f,
                "the file {} of the output {output} is missing or outside the build. Build the app again",
                file.display()
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

impl Manifest {
    /// The output for "not found" in a language.
    #[must_use]
    pub fn not_found_in(&self, locale: Option<&str>) -> &Output {
        let own = locale.and_then(|locale| self.by_locale.get(locale));
        let own = own.and_then(|own| own.not_found.as_ref());
        own.unwrap_or(&self.not_found)
    }

    /// The files that the build made for the cache: the pages that the server sends itself, and the values.
    #[must_use]
    pub fn cache_files(&self) -> Vec<PathBuf> {
        let values = self.dist_dir.join("cache/fetch-cache");
        let values = self.values.iter().map(|name| values.join(name));
        let by_locale = self.by_locale.values();
        let not_found = by_locale.filter_map(|own| own.not_found.as_ref());
        let all = self.outputs.values().chain(self.data.values());
        all.chain(not_found)
            .chain([&self.not_found])
            .filter_map(|output| match output {
                Output::Prerender { page, .. } => page.as_ref(),
                _ => None,
            })
            .flat_map(|page| [Some(page.file.clone()), page.newer.clone()])
            .flatten()
            .chain(values)
            .collect()
    }

    /// The output with this pathname, also when it has a slash at the end, and its own pathname.
    #[must_use]
    pub fn output(&self, pathname: &str) -> Option<(&str, &Output)> {
        let find = |name: &str| self.outputs.get_key_value(name);
        find(pathname)
            .or_else(|| find(pathname.strip_suffix('/')?))
            .map(|(name, output)| (name.as_str(), output))
    }

    /// Reads the manifest of `build` and checks that every file it names is inside the build
    /// (SEC-4), also after links are followed. The files to send are
    /// absolute in the result; the `run` files stay relative, for the worker.
    ///
    /// # Errors
    ///
    /// See [`ManifestError`].
    pub fn load(build: &Path) -> Result<Self, ManifestError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Version {
            schema_version: u32,
        }
        let path = build.join("next-rs-manifest.json");
        let text = fs::read(&path).map_err(|e| ManifestError::Read(path.clone(), e))?;
        let parse = |e| ManifestError::Parse(path.clone(), e);
        // The version first: another version may not parse at all.
        let Version { schema_version } = serde_json::from_slice(&text).map_err(parse)?;
        if schema_version != SCHEMA_VERSION {
            return Err(ManifestError::Version(schema_version));
        }
        let mut manifest: Self = serde_json::from_slice(&text).map_err(parse)?;
        let files = build.join("files");
        let root = files
            .canonicalize()
            .map_err(|e| ManifestError::Read(files.clone(), e))?;
        let absolute = |output: &str, file: &mut PathBuf| {
            let inside = is_plain(file);
            let real = root.join(&*file).canonicalize().ok();
            if inside && real.is_some_and(|real| real.starts_with(&root)) {
                // The path as named, not `real`: Next.js may replace the file.
                *file = root.join(&*file);
                return Ok(());
            }
            Err(ManifestError::BadFile {
                output: output.to_owned(),
                file: file.clone(),
            })
        };
        // The server removes old entries of the cache there.
        let dist = root.join(&manifest.project_dir).join(&manifest.dist_dir);
        // `distDir` can lead out of the project (`../out`). The files have such a path without the `..`.
        let mut plain = PathBuf::new();
        for part in dist.components() {
            if part == Component::ParentDir {
                plain.pop();
            } else {
                plain.push(part);
            }
        }
        let dist = plain;
        let is_inside = dist != root
            && dist.starts_with(&root)
            // An app with only files has none.
            && dist.canonicalize().map_or(true, |real| real != root && real.starts_with(&root));
        if !is_inside {
            return Err(ManifestError::BadFile {
                output: "distDir".to_owned(),
                file: dist,
            });
        }
        manifest.dist_dir = dist;
        let outputs = manifest.outputs.iter_mut().chain(&mut manifest.data);
        let not_found = String::from("not found");
        let by_locale = manifest.by_locale.values_mut();
        let by_locale = by_locale.filter_map(|own| own.not_found.as_mut());
        let errors = by_locale.chain([&mut manifest.not_found]);
        for (name, output) in outputs.chain(errors.map(|output| (&not_found, output))) {
            match output {
                Output::Static { file, .. } => absolute(name, file)?,
                Output::Image => {}
                // The worker finds `run` itself, so it stays relative.
                Output::Function { run, .. } => absolute(name, &mut run.clone())?,
                Output::Prerender { run, page, .. } => {
                    if let Some(run) = run {
                        absolute(name, &mut run.clone())?;
                    }
                    if let Some(page) = page {
                        absolute(name, &mut page.file)?;
                        if let Some(newer) = &mut page.newer {
                            // It is not there yet.
                            if !is_plain(newer) {
                                return Err(ManifestError::BadFile {
                                    output: name.clone(),
                                    file: newer.clone(),
                                });
                            }
                            *newer = root.join(&*newer);
                        }
                    }
                }
            }
        }
        let middleware = manifest.middleware.as_ref().map(|m| ("middleware", &m.run));
        let error = manifest.error.run.as_ref().map(|run| ("error", run));
        for (name, run) in middleware.into_iter().chain(error) {
            absolute(name, &mut run.clone())?;
        }
        Ok(manifest)
    }

    /// The outputs that are a page or a route, with their kind.
    fn pages(&self) -> impl Iterator<Item = (&String, Kind)> {
        self.outputs
            .iter()
            .filter_map(|(name, output)| match output {
                Output::Function { kind, .. } | Output::Prerender { kind, .. } => {
                    Some((name, *kind))
                }
                Output::Static { .. } | Output::Image => None,
            })
    }

    fn owners(&self) -> BTreeMap<String, Owner> {
        if self.i18n.is_none() {
            return BTreeMap::new();
        }
        let owner = |kind: Kind| {
            if kind.is_app() {
                Owner::App
            } else {
                Owner::Pages
            }
        };
        self.pages()
            .map(|(name, kind)| (name.clone(), owner(kind)))
            .collect()
    }

    /// What the router needs. Pages are also there with a slash at the end: with `trailingSlash`
    /// their address has one, and `@next/routing` compares the whole path.
    #[must_use]
    pub fn router_config(&self) -> RouterConfig {
        let with_slash = |(path, output): (&String, &Output)| {
            let is_file = matches!(output, Output::Static { .. });
            (!is_file && !path.ends_with('/')).then(|| format!("{path}/"))
        };
        let mut pathnames: BTreeSet<String> = self.outputs.keys().cloned().collect();
        pathnames.extend(self.outputs.iter().filter_map(with_slash));
        let is_file = |(_, output): &(&String, &Output)| matches!(output, Output::Static { .. });
        let files = self.outputs.iter().filter(is_file);
        let prerendered = self
            .outputs
            .iter()
            .filter_map(|(name, output)| match output {
                Output::Prerender { route, .. } => Some((name.clone(), route.clone()?)),
                _ => None,
            });
        RouterConfig {
            files: files
                .filter_map(|(name, _)| {
                    let plain = percent_decode_str(name).decode_utf8().ok()?;
                    // The build does not encode the names of its own files.
                    let is_ours = name.contains("/_next/static/");
                    let plain = if is_ours {
                        name.clone()
                    } else {
                        plain.into_owned()
                    };
                    Some((plain, name.clone()))
                })
                .collect(),
            prerendered: prerendered.collect(),
            owners: self.owners(),
            i18n: self.i18n.clone(),
            asset_prefix: self.asset_prefix.clone(),
            build_id: self.build_id.clone(),
            base_path: self.base_path.clone(),
            trailing_slash: self.trailing_slash,
            skips_url_normalize: self.skips_url_normalize,
            param_origins: self.param_origins.clone(),
            hidden: if self.hides_pages {
                self.pages()
                    .map(|(name, _)| name.trim_end_matches('/').to_owned())
                    .collect()
            } else {
                BTreeSet::new()
            },
            pathnames,
            routes: self.routing.clone(),
            like_next_start: true,
        }
    }
}
