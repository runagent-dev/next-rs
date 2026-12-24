//! The report: one entry per route, with its rendering, its tier and the reasons.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::graph::{Graph, Target};
use crate::module::{Finding, Module, Revalidate};
use crate::{DiscoverError, PAGE_EXTENSIONS, RouteKind, discover_routes};

/// The parts of `next` that a native route may import: they format data or read the request.
const NATIVE_NEXT: [&str; 11] = [
    "next",
    "next/link",
    "next/image",
    "next/form",
    "next/script",
    "next/navigation",
    "next/headers",
    "next/server",
    "next/cache",
    "next/font/google",
    "next/font/local",
];

/// When Next.js renders the route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rendering {
    /// Prerendered at build time, or once on the first request: tier 0 serves it.
    Static,
    /// Rendered on every request.
    Dynamic,
}

/// The highest tier the route's code allows (docs/prd.md, "Execution tiers").
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// Tier 1: original Next.js and React in a worker.
    Original,
    /// Tier 2: compiled renderer in a worker.
    Compiled,
    /// Tier 3: native code, no JavaScript engine.
    Native,
}

/// Why something cannot run in a tier, and where.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Reason {
    /// Relative to the project directory, with `/` separators.
    pub file: String,
    /// 1-based; 0 when the reason is about the whole file.
    pub line: u32,
    pub message: String,
}

/// How many of the project's own components on the route compile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Components {
    pub compiled: usize,
    pub ordinary: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteReport {
    pub route: String,
    pub kind: RouteKind,
    /// The files that define the route; more than one with parallel routes.
    pub files: Vec<String>,
    pub rendering: Rendering,
    /// What makes the route dynamic; empty for a static route.
    pub dynamic_because: Vec<Reason>,
    pub tier: Tier,
    pub components: Components,
    /// Why the route cannot use tier 2; empty when it can.
    pub not_compiled: Vec<Reason>,
    /// Why the route cannot use tier 3; empty when it can.
    pub not_native: Vec<Reason>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub routes: Vec<RouteReport>,
}

/// Analyzes every route of the Next.js project in `project_dir`.
///
/// It reads the source only, so the rendering is what the code shows: a dynamic API behind an
/// npm package is not seen, and one in a shared file counts even if the route never calls it.
///
/// # Errors
///
/// The errors of [`crate::discover_routes`].
pub fn analyze(project_dir: &Path) -> Result<Report, DiscoverError> {
    // Resolved paths are canonical, so the base must be too.
    let project_dir = &project_dir.canonicalize()?;
    let routes = discover_routes(project_dir)?;
    let mut graph = Graph::new();
    let mut out = Vec::new();
    for (router, list) in [(Router::App, routes.app), (Router::Pages, routes.pages)] {
        // Parallel routes: several files, one route.
        let mut by_route: BTreeMap<(String, RouteKind), Vec<String>> = BTreeMap::new();
        for r in list {
            by_route.entry((r.route, r.kind)).or_default().push(r.file);
        }
        for ((route, kind), files) in by_route {
            let mut scan = RouteScan::new(project_dir, &mut graph, router, kind);
            out.push(scan.run(route, files));
        }
    }
    Ok(Report { routes: out })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Router {
    App,
    Pages,
}

struct RouteScan<'a> {
    project_dir: &'a Path,
    graph: &'a mut Graph,
    router: Router,
    kind: RouteKind,
    components: Components,
    dynamic: BTreeSet<Reason>,
    not_compiled: BTreeSet<Reason>,
    not_native: BTreeSet<Reason>,
}

impl<'a> RouteScan<'a> {
    fn new(project_dir: &'a Path, graph: &'a mut Graph, router: Router, kind: RouteKind) -> Self {
        Self {
            project_dir,
            graph,
            router,
            kind,
            components: Components::default(),
            dynamic: BTreeSet::new(),
            not_compiled: BTreeSet::new(),
            not_native: BTreeSet::new(),
        }
    }

    fn run(&mut self, route: String, files: Vec<String>) -> RouteReport {
        let entries = self.entries(&files);
        self.walk(&entries);
        let rendering = self.rendering(&route, &files, &entries);
        if self.kind == RouteKind::Page && self.components.compiled == 0 {
            self.not_compiled.insert(Reason {
                file: files[0].clone(),
                line: 0,
                message: "has no component that compiles".to_owned(),
            });
        }
        // What the compiled renderer refuses, native code refuses too.
        self.not_native.extend(self.not_compiled.iter().cloned());
        let tier = match self.kind {
            _ if self.not_native.is_empty() => Tier::Native,
            RouteKind::Page if self.not_compiled.is_empty() => Tier::Compiled,
            RouteKind::Page => Tier::Original,
            RouteKind::Route | RouteKind::Api => {
                self.not_compiled.insert(Reason {
                    file: files[0].clone(),
                    line: 0,
                    message: "is a handler: it renders no component".to_owned(),
                });
                Tier::Original
            }
        };
        let take = |set: &mut BTreeSet<Reason>| std::mem::take(set).into_iter().collect();
        RouteReport {
            route,
            kind: self.kind,
            files,
            rendering,
            dynamic_because: match rendering {
                Rendering::Static => Vec::new(),
                Rendering::Dynamic => take(&mut self.dynamic),
            },
            tier,
            components: self.components,
            not_compiled: take(&mut self.not_compiled),
            not_native: take(&mut self.not_native),
        }
    }

    /// The files that Next.js loads for the route: its own, and for App Router pages the special
    /// files of every folder above. `error` files are left out: they render only in the browser.
    fn entries(&self, files: &[String]) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = files.iter().map(|f| self.project_dir.join(f)).collect();
        let mut add = |dir: &Path, stem: &str| {
            let found = PAGE_EXTENSIONS
                .iter()
                .map(|ext| dir.join(format!("{stem}.{ext}")))
                .find(|p| p.is_file());
            if let Some(path) = found
                && !out.contains(&path)
            {
                out.push(path);
            }
        };
        if self.kind != RouteKind::Page {
            return out;
        }
        for file in files {
            let path = self.project_dir.join(file);
            let root = match self.router {
                Router::App => "app",
                Router::Pages => "pages",
            };
            // `app` or `src/app`: the first folder of that name below the project.
            let depth = 1 + usize::from(file.starts_with("src/"));
            let root = self
                .project_dir
                .join(file.split('/').take(depth).collect::<PathBuf>())
                .ancestors()
                .find(|p| p.ends_with(root))
                .map(Path::to_owned);
            let Some(root) = root else { continue };
            match self.router {
                Router::App => {
                    for dir in path
                        .ancestors()
                        .skip(1)
                        .take_while(|d| d.starts_with(&root))
                    {
                        for stem in ["layout", "template", "loading", "not-found"] {
                            add(dir, stem);
                        }
                    }
                }
                Router::Pages => {
                    add(&root, "_app");
                    add(&root, "_document");
                }
            }
        }
        out
    }

    /// Visits every project module the route loads, on the server and as a client component.
    fn walk(&mut self, entries: &[PathBuf]) {
        let mut queue: VecDeque<(PathBuf, bool)> =
            entries.iter().map(|p| (p.clone(), false)).collect();
        let mut seen: HashSet<(PathBuf, bool)> = queue.iter().cloned().collect();
        let mut counted: HashSet<PathBuf> = HashSet::new();
        while let Some((path, in_client)) = queue.pop_front() {
            let module = self.graph.module(&path);
            let in_client = in_client || module.is_client;
            if module.is_actions {
                // The route only holds references to the actions.
                let reason = self.reason(&path, 1, "defines Server Actions");
                self.not_native.insert(reason);
                continue;
            }
            if !in_client || self.router == Router::Pages {
                self.add_dynamic(&path, &module);
            }
            if counted.insert(path.clone()) {
                self.count_components(&path, &module, entries.contains(&path));
                for finding in &module.not_native {
                    let reason = self.reason(&path, finding.line, &finding.message);
                    self.not_native.insert(reason);
                }
                if let Some(error) = &module.parse_error {
                    let reason = self.reason(&path, error.line, &error.message);
                    self.not_native.insert(reason);
                }
                if entries.contains(&path)
                    && let Some((runtime, line)) = &module.config.runtime
                    && matches!(runtime.as_str(), "edge" | "experimental-edge")
                {
                    let reason = self.reason(&path, *line, "uses the Edge runtime");
                    self.not_compiled.insert(reason);
                }
            }
            for import in &module.imports {
                match self.graph.resolve(&path, &import.specifier) {
                    Target::Project(target) => {
                        let next = (target, in_client);
                        if seen.insert(next.clone()) {
                            queue.push_back(next);
                        }
                    }
                    target => self.add_import(&path, import.line, &import.specifier, &target),
                }
            }
        }
    }

    fn add_import(&mut self, path: &Path, line: u32, specifier: &str, target: &Target) {
        let message = match target {
            Target::Project(_) | Target::Asset => return,
            Target::Builtin => format!("imports the Node.js module `{specifier}`"),
            Target::Package(p) if p == "react" => return,
            Target::Package(p) if p == "next" => {
                if NATIVE_NEXT.contains(&specifier) {
                    return;
                }
                format!("imports `{specifier}`")
            }
            Target::Package(p) if p == "server-only" || p == "client-only" => return,
            Target::Package(p) => format!("imports the npm package `{p}`"),
            // Generated code, most often: ordinary JavaScript to the mixed renderer.
            Target::Missing => format!("imports `{specifier}`, which is missing"),
        };
        let reason = self.reason(path, line, &message);
        self.not_native.insert(reason);
    }

    fn count_components(&mut self, path: &Path, module: &Module, is_entry: bool) {
        for (name, unit) in &module.units {
            // A default export of a page or layout is a component even without JSX of its own.
            let is_default = matches!(module.exports.get("default"),
                Some(crate::module::Export::Local(local)) if local == name);
            let is_component = !unit.is_hook
                && (unit.has_jsx || (is_entry && is_default))
                && self.kind == RouteKind::Page;
            if !is_component {
                continue;
            }
            let mut blockers: Vec<Finding> = unit.blockers.clone();
            for (hook, line) in &unit.hooks {
                if let Some(message) = self.graph.hook_blocker(path, hook) {
                    blockers.push(Finding {
                        line: *line,
                        message: format!("`{name}` calls the hook `{hook}`: {message}"),
                    });
                }
            }
            if blockers.is_empty() {
                self.components.compiled += 1;
            } else {
                self.components.ordinary += 1;
                for b in blockers {
                    let reason = self.reason(path, b.line, &b.message);
                    self.not_native.insert(reason);
                }
            }
        }
    }

    fn add_dynamic(&mut self, path: &Path, module: &Module) {
        for finding in &module.dynamic {
            let reason = self.reason(path, finding.line, &finding.message);
            self.dynamic.insert(reason);
        }
    }

    /// Static or dynamic, as `next build` decides it, from the code alone.
    fn rendering(&mut self, route: &str, files: &[String], entries: &[PathBuf]) -> Rendering {
        let modules: Vec<_> = entries
            .iter()
            .map(|p| (p.clone(), self.graph.module(p)))
            .collect();
        let has_export = |name: &str| modules.iter().any(|(_, m)| m.exports.contains_key(name));
        let configured = |values: [&str; 2]| {
            modules.iter().any(
                |(_, m)| matches!(&m.config.dynamic, Some((v, _)) if values.contains(&v.as_str())),
            )
        };
        let mut because = |path: Option<&Path>, line: u32, message: &str| {
            let file = path.map_or_else(|| files[0].clone(), |p| relative(self.project_dir, p));
            self.dynamic.insert(Reason {
                file,
                line,
                message: message.to_owned(),
            });
        };
        let edge = modules.iter().find_map(|(p, m)| match &m.config.runtime {
            Some((r, line)) if matches!(r.as_str(), "edge" | "experimental-edge") => {
                Some((p.clone(), *line))
            }
            _ => None,
        });
        match (self.router, self.kind) {
            (Router::Pages, RouteKind::Api) => because(None, 0, "is an API route"),
            // `isStaticGenEnabled` (server/route-modules/app-route/helpers), and only GET.
            (Router::App, RouteKind::Route) => {
                let is_static = configured(["force-static", "error"])
                    || has_export("generateStaticParams")
                    || modules.iter().any(|(_, m)| match m.config.revalidate {
                        Some((Revalidate::Never, _)) => true,
                        Some((Revalidate::Seconds(s), _)) => s > 0.0,
                        None => false,
                    });
                if is_static && has_export("GET") {
                    return Rendering::Static;
                }
                because(None, 0, "is a route handler without static config");
            }
            (Router::Pages, _) => {
                self.dynamic.clear();
                for (path, module) in &modules {
                    for name in ["getServerSideProps", "getInitialProps"] {
                        if module.exports.contains_key(name) {
                            self.dynamic.insert(Reason {
                                file: relative(self.project_dir, path),
                                line: 0,
                                message: format!("exports `{name}`"),
                            });
                        }
                    }
                }
            }
            (Router::App, _) => {
                if configured(["force-static", "error"]) && edge.is_none() {
                    return Rendering::Static;
                }
                for (path, module) in &modules {
                    if let Some((value, line)) = &module.config.dynamic
                        && value == "force-dynamic"
                    {
                        because(Some(path), *line, "sets `dynamic = 'force-dynamic'`");
                    }
                    if let Some((Revalidate::Seconds(s), line)) = module.config.revalidate
                        && s == 0.0
                    {
                        because(Some(path), line, "sets `revalidate = 0`");
                    }
                }
                for (path, module) in modules.iter().take(files.len()) {
                    if let Some(line) = module.search_params {
                        because(Some(path), line, "reads `searchParams`");
                    }
                }
                if let Some((path, line)) = &edge {
                    because(Some(path), *line, "uses the Edge runtime");
                }
                if route.contains('[') && !has_export("generateStaticParams") {
                    because(
                        None,
                        0,
                        "has a dynamic segment without `generateStaticParams`",
                    );
                }
            }
        }
        if self.dynamic.is_empty() {
            Rendering::Static
        } else {
            Rendering::Dynamic
        }
    }

    fn reason(&self, path: &Path, line: u32, message: &str) -> Reason {
        Reason {
            file: relative(self.project_dir, path),
            line,
            message: message.to_owned(),
        }
    }
}

/// The path relative to the project, or as it is when the file is elsewhere in a monorepo.
fn relative(project_dir: &Path, path: &Path) -> String {
    path.strip_prefix(project_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}
