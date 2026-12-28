//! The `next-rs` command (docs/prd.md, "CLI and configuration"). The other commands of that table
//! come with their phases.

mod analyze;
mod build;
mod cache;
mod config;
mod env_file;
mod extras;
mod filter;
mod optimize;
mod purge;
mod serve;
mod start;
mod status;

use std::process::ExitCode;
use std::time::Duration;

use next_rs_supervisor::log;

const USAGE: &str = "\
usage: next-rs <command> [options]

  build <dir>      run `next build` and write what `start` needs to <dir>/.next-rs
  start <build>    serve a build, as a replacement for `next start`
  serve            serve many builds, each at its own host names, as next-rs.toml says
  status           show the state and the resource use of each app of `serve`
  purge <app>      make a page, or all with a cache tag, of an app of `serve` new
  cache explain    show what the cache has for an address of `serve`, and why
  analyze <dir>    show which execution tier each route can use

next-rs <command> --help prints the options of a command.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let help = |args: &[&str]| args.iter().any(|a| matches!(*a, "-h" | "--help"));
    let (command, usage): (fn(&[&str]) -> ExitCode, _) = match args.first() {
        None | Some(&("help" | "-h" | "--help")) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some(&"analyze") => (analyze::run, analyze::USAGE),
        Some(&"build") => (build::run, build::USAGE),
        Some(&"start") => (start::run, start::USAGE),
        Some(&"serve") => (serve::run, serve::USAGE),
        Some(&"cache") => (cache::run, cache::USAGE),
        Some(&"purge") => (purge::run, purge::USAGE),
        Some(&"status") => (status::run, status::USAGE),
        // Not in the usage: `start` runs it, once for each image.
        Some(&next_rs_image::COMMAND) => return optimize::run(&args[1..]),
        Some(other) => {
            eprintln!("next-rs: unknown command {other}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if help(&args[1..]) {
        println!("{usage}");
        return ExitCode::SUCCESS;
    }
    let code = command(&args[1..]);
    // Nobody may read the log any more.
    log::flush(Duration::from_secs(1));
    code
}
