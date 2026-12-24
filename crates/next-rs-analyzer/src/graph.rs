//! The modules of a project and how their imports resolve.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use oxc_resolver::{ResolveOptions, Resolver, TsconfigDiscovery};

use crate::module::{self, Export, Finding, Module, Unit};

/// What an import specifier means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A module of the project (or of its monorepo).
    Project(PathBuf),
    /// An npm package, by package name.
    Package(String),
    /// A Node.js module.
    Builtin,
    /// A stylesheet, image, font or data file.
    Asset,
    /// A project file that does not exist (for example generated code).
    Missing,
}

/// `module.builtinModules` of Node.js 22, without the `_`-prefixed and `node:`-only ones.
const BUILTINS: [&str; 43] = [
    "assert",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "domain",
    "events",
    "fs",
    "http",
    "http2",
    "https",
    "inspector",
    "module",
    "net",
    "os",
    "path",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "repl",
    "stream",
    "string_decoder",
    "sys",
    "timers",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
    "test",
];

const CODE_EXTENSIONS: [&str; 10] = [
    "tsx", "ts", "jsx", "js", "mjs", "cjs", "mts", "cts", "mdx", "md",
];

pub struct Graph {
    resolver: Resolver,
    modules: HashMap<PathBuf, Rc<Module>>,
    /// Resolved imports, by importing file and specifier: many routes share modules.
    targets: HashMap<PathBuf, HashMap<String, Target>>,
    /// Answers of [`Graph::hook_blocker`], by file and local name.
    hooks: HashMap<PathBuf, HashMap<String, Option<String>>>,
}

impl Graph {
    pub fn new() -> Self {
        let resolver = Resolver::new(ResolveOptions {
            tsconfig: Some(TsconfigDiscovery::Auto),
            extensions: [".tsx", ".ts", ".jsx", ".js", ".mjs", ".cjs", ".json"]
                .map(str::to_owned)
                .to_vec(),
            // TypeScript projects may write `./a.js` for `./a.ts`.
            extension_alias: vec![
                (
                    ".js".into(),
                    vec![".js".into(), ".ts".into(), ".tsx".into()],
                ),
                (".mjs".into(), vec![".mjs".into(), ".mts".into()]),
            ],
            condition_names: ["react-server", "node", "import", "require", "default"]
                .map(str::to_owned)
                .to_vec(),
            ..ResolveOptions::default()
        });
        Self {
            resolver,
            modules: HashMap::new(),
            targets: HashMap::new(),
            hooks: HashMap::new(),
        }
    }

    pub fn module(&mut self, path: &Path) -> Rc<Module> {
        if let Some(module) = self.modules.get(path) {
            return Rc::clone(module);
        }
        let unreadable = |message: String| Module {
            parse_error: Some(Finding { line: 0, message }),
            ..Module::default()
        };
        let module = Rc::new(match path.extension().and_then(|e| e.to_str()) {
            Some("mdx" | "md") => unreadable("is MDX, which the analyzer does not read".into()),
            _ => match fs::read_to_string(path) {
                Ok(source) => module::read(path, &source),
                Err(e) => unreadable(format!("cannot be read: {e}")),
            },
        });
        self.modules.insert(path.to_owned(), Rc::clone(&module));
        module
    }

    pub fn resolve(&mut self, from: &Path, specifier: &str) -> Target {
        if let Some(target) = self.targets.get(from).and_then(|t| t.get(specifier)) {
            return target.clone();
        }
        let target = self.resolve_uncached(from, specifier);
        self.targets
            .entry(from.to_owned())
            .or_default()
            .insert(specifier.to_owned(), target.clone());
        target
    }

    fn resolve_uncached(&self, from: &Path, specifier: &str) -> Target {
        let bare = specifier.split('?').next().unwrap_or(specifier);
        let first = bare.split('/').next().unwrap_or(bare);
        if bare.starts_with("node:") || BUILTINS.contains(&first) {
            return Target::Builtin;
        }
        // `react` and `next` keep their name wherever they are installed.
        if matches!(first, "react" | "react-dom" | "next") {
            return Target::Package(first.to_owned());
        }
        match self.resolver.resolve_file(from, bare) {
            Ok(found) => {
                let path = found.path();
                if path.components().any(|c| c.as_os_str() == "node_modules") {
                    return Target::Package(package_name(bare));
                }
                match path.extension().and_then(|e| e.to_str()) {
                    Some(ext) if CODE_EXTENSIONS.contains(&ext) => Target::Project(path.to_owned()),
                    _ => Target::Asset,
                }
            }
            // A package that is not installed resolves to nothing either; a path or a usual
            // alias prefix says that the specifier meant a project file.
            Err(_) if is_project_specifier(bare) => match Path::new(bare).extension() {
                Some(ext) if ext == "css" || ext == "scss" || ext == "json" => Target::Asset,
                _ => Target::Missing,
            },
            Err(_) => Target::Package(package_name(bare)),
        }
    }

    /// Why the hook that `module` (at `path`) calls `local` cannot compile, if so. Follows the
    /// hook to its definition and into the hooks it calls.
    pub fn hook_blocker(&mut self, path: &Path, local: &str) -> Option<String> {
        if let Some(known) = self.hooks.get(path).and_then(|h| h.get(local)) {
            return known.clone();
        }
        let blocker = self.hook_blocker_in(path, local, &mut HashSet::new());
        self.hooks
            .entry(path.to_owned())
            .or_default()
            .insert(local.to_owned(), blocker.clone());
        blocker
    }

    fn hook_blocker_in(
        &mut self,
        path: &Path,
        local: &str,
        seen: &mut HashSet<(PathBuf, String)>,
    ) -> Option<String> {
        if !seen.insert((path.to_owned(), local.to_owned())) {
            return None;
        }
        let module = self.module(path);
        if let Some(unit) = module.units.get(local) {
            return self.unit_blocker(path, unit, seen);
        }
        // Not defined at the top level (a parameter, a destructured value): its code is unknown,
        // but it runs as ordinary JavaScript in the component.
        let (specifier, name) = module.imported.get(local)?;
        self.follow(path, specifier, name, local, seen)
    }

    fn unit_blocker(
        &mut self,
        path: &Path,
        unit: &Unit,
        seen: &mut HashSet<(PathBuf, String)>,
    ) -> Option<String> {
        if let Some(blocker) = unit.blockers.first() {
            return Some(blocker.message.clone());
        }
        unit.hooks
            .iter()
            .find_map(|(hook, _)| self.hook_blocker_in(path, hook, seen))
    }

    fn follow(
        &mut self,
        from: &Path,
        specifier: &str,
        name: &str,
        local: &str,
        seen: &mut HashSet<(PathBuf, String)>,
    ) -> Option<String> {
        match self.resolve(from, specifier) {
            // Next.js's own hooks (`usePathname`, ...) read contexts that the renderer provides.
            Target::Package(package) if package == "next" => None,
            Target::Package(package) => {
                Some(format!("calls `{local}` of the npm package `{package}`"))
            }
            Target::Project(path) => {
                if !seen.insert((path.clone(), format!("export {name}"))) {
                    return None;
                }
                let module = self.module(&path);
                match module.exports.get(name) {
                    Some(Export::Local(inner)) => self.hook_blocker_in(&path, inner, seen),
                    Some(Export::From { specifier, name }) => {
                        self.follow(&path, specifier, name, local, seen)
                    }
                    None => module
                        .star_exports
                        .iter()
                        .find_map(|star| self.follow(&path, star, name, local, seen)),
                }
            }
            Target::Missing => Some(format!("calls `{local}`, whose file is missing")),
            Target::Builtin | Target::Asset => None,
        }
    }
}

fn is_project_specifier(specifier: &str) -> bool {
    ["./", "../", "/", "@/", "~/", "#", "$"]
        .iter()
        .any(|prefix| specifier.starts_with(prefix))
        || matches!(specifier, "." | "..")
}

/// `@scope/name` or `name`.
fn package_name(specifier: &str) -> String {
    let parts = if specifier.starts_with('@') { 2 } else { 1 };
    specifier
        .split('/')
        .take(parts)
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmp_1_package_names_keep_the_scope() {
        assert_eq!(
            package_name("@radix-ui/react-dialog/dist/x"),
            "@radix-ui/react-dialog"
        );
        assert_eq!(package_name("lodash/fp"), "lodash");
    }

    #[test]
    fn cmp_1_uninstalled_packages_and_missing_files_differ() {
        let mut graph = Graph::new();
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
        assert_eq!(
            graph.resolve(&from, "left-pad"),
            Target::Package("left-pad".into())
        );
        assert_eq!(graph.resolve(&from, "@/lib/gone"), Target::Missing);
        assert_eq!(graph.resolve(&from, "./gone"), Target::Missing);
        assert_eq!(graph.resolve(&from, "node:fs"), Target::Builtin);
        assert_eq!(graph.resolve(&from, "fs/promises"), Target::Builtin);
        assert_eq!(
            graph.resolve(&from, "next/link"),
            Target::Package("next".into())
        );
    }
}
