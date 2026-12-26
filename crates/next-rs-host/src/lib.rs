//! The HTTP server for one built app: a replacement for `next start` (docs/prd.md, "Request flow").
//!
//! Rust answers what the build finished: static files and complete prerenders. Everything else goes
//! to the worker, which runs the original Next.js handlers, and streams back.

#![warn(clippy::print_stderr, clippy::print_stdout)]

mod body;
mod compress;
mod etag;
mod files;
mod forwarded;
mod headers;
mod images;
mod params;
mod proxy;
mod rsc;
mod server;
mod service;

pub use forwarded::{BadNetwork, Network};
pub use server::{Options, serve};
