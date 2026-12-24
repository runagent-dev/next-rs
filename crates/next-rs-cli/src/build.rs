//! `next-rs build`: `next build` with our adapter.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{fs, io};

pub const USAGE: &str = "\
usage: next-rs build [<dir>] [-- <arguments for next build>]

Builds the app in <dir> (default: this folder) and writes <dir>/.next-rs, which holds everything
that `next-rs start` needs. Runs the `build` script of the app's package.json, or `next build` when
it has none or when you give arguments after `--`. The app's source does not change. Fails, with the name
of the route, when the app uses something that next-rs does not support yet.";

/// The JavaScript parts, so that the command is one file. The worker is part of the build: a build
/// always runs with the worker that it was made for.
const ADAPTER: &str = include_str!("../../../packages/adapter/index.mjs");
const WORKER: [(&str, &str); 2] = [
    (
        "worker.mjs",
        include_str!("../../../packages/worker/worker.mjs"),
    ),
    (
        "next-internals.mjs",
        include_str!("../../../packages/worker/next-internals.mjs"),
    ),
];

pub fn run(args: &[&str]) -> ExitCode {
    let (own, next_args) = match args.iter().position(|a| *a == "--") {
        Some(at) => (&args[..at], &args[at + 1..]),
        None => (args, &args[..0]),
    };
    let dir = match own {
        [] => ".",
        [dir] if !dir.starts_with('-') => dir,
        _ => {
            eprintln!("next-rs: unknown arguments for build\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match build(Path::new(dir), next_args) {
        Ok(out) => {
            println!(
                "\nnext-rs: built {out}. Run: next-rs start {out}",
                out = out.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("next-rs: cannot build {dir}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn build(dir: &Path, next_args: &[&str]) -> Result<PathBuf, String> {
    let project = dir.canonicalize().map_err(|e| e.to_string())?;
    let next = find_next(&project)
        .ok_or("the package `next` is not installed there. Install the app's dependencies first")?;
    let out = project.join(".next-rs");
    write(&out).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    // Inside a `build` script that calls `next-rs build`: do not start that script again.
    let is_nested = std::env::var_os("NEXT_RS_OUT").is_some();
    let mut command = if next_args.is_empty() && !is_nested && has_build_script(&project) {
        let mut command = Command::new(package_manager(&project));
        command.args(["run", "build"]);
        command
    } else {
        // Next.js needs Node to build, whatever runtime serves the app later.
        let mut command = Command::new("node");
        command.arg(next).arg("build").args(next_args);
        command
    };
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command
        .current_dir(&project)
        .env("NEXT_ADAPTER_PATH", out.join("adapter.mjs"))
        .env("NEXT_RS_OUT", &out)
        .status()
        .map_err(|e| format!("cannot start {program}: {e}. Is it installed?"))?;
    if !status.success() {
        return Err(format!("the build failed ({status}); its output is above"));
    }
    if !out.join("next-rs-manifest.json").is_file() {
        return Err(
            "the build did not run our adapter. It must call `next build` of Next.js 16.5.3".into(),
        );
    }
    Ok(dir.join(".next-rs"))
}

fn write(out: &Path) -> io::Result<()> {
    fs::create_dir_all(out)?;
    // A build of an older run must not pass for the result of this one.
    match fs::remove_file(out.join("next-rs-manifest.json")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    // As Next.js does for `.next`: nobody wants to commit it.
    fs::write(out.join(".gitignore"), "*\n")?;
    fs::write(out.join("adapter.mjs"), ADAPTER)?;
    for (name, text) in WORKER {
        fs::write(out.join(name), text)?;
    }
    Ok(())
}

/// Whether the app has a `build` script: it may do more than `next build`.
fn has_build_script(project: &Path) -> bool {
    fs::read(project.join("package.json"))
        .ok()
        .and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok())
        .is_some_and(|package| package["scripts"]["build"].is_string())
}

/// The package manager whose lockfile is nearest, also above the app in a monorepo.
fn package_manager(project: &Path) -> &'static str {
    const LOCKFILES: [(&str, &str); 5] = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
        ("package-lock.json", "npm"),
    ];
    project
        .ancestors()
        .find_map(|dir| LOCKFILES.iter().find(|(file, _)| dir.join(file).is_file()))
        .map_or("npm", |(_, name)| name)
}

/// The app's own `next`, looked up as Node does: in each `node_modules` from the app upwards.
fn find_next(project: &Path) -> Option<PathBuf> {
    project
        .ancestors()
        .map(|dir| dir.join("node_modules/next/dist/bin/next"))
        .find(|path| path.is_file())
}

/// The script to start, in the folder of a build.
pub fn worker_script(build: &Path) -> PathBuf {
    build.join(WORKER[0].0)
}
