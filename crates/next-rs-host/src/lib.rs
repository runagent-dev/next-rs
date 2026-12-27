//! The HTTP server for built apps: a replacement for `next start` (docs/prd.md, "Request flow").
//!
//! Rust answers what the build finished: static files and complete prerenders. Everything else goes
//! to the worker, which runs the original Next.js handlers, and streams back.

#![warn(clippy::print_stderr, clippy::print_stdout)]

mod admin;
mod apps;
mod body;
mod compress;
mod etag;
mod explain;
mod external;
mod files;
mod forwarded;
mod headers;
mod images;
mod limit;
mod middleware;
mod params;
mod proxy;
mod remote;
mod rsc;
mod server;
mod service;
mod shared;

pub use forwarded::{BadNetwork, Network};
pub use server::{App, Options, serve};
pub use shared::Redis;
