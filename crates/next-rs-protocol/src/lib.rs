//! What the parts of next-rs say to each other: the manifest that the adapter writes at build time
//! (`packages/adapter`) and the control messages of the worker (`packages/worker`).

pub mod control;
mod manifest;

pub use manifest::{
    ErrorPage, ImagePattern, ImageSettings, Kind, Manifest, ManifestError, Middleware, Output,
    Prerender, SCHEMA_VERSION,
};
