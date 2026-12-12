//! `adoctra-host` — the native host adapters of the adoctra toolchain.
//!
//! The parser loads nothing on its own: a host hands it a
//! [`ResourceProvider`](adoctra_core::ResourceProvider), and the diagram
//! extension an [`HttpClient`](adoctra_ext_diagram::HttpClient). This crate
//! holds the implementations a native program uses — the `adoctra` binary
//! and a desktop editor alike:
//!
//! - [`FileResources`] reads files under a root directory (jailed unless
//!   [`FileResources::unjailed`]) and http/https URIs, through an optional
//!   run-wide [`UriCache`];
//! - [`DiagramHttp`] sends the diagram servers' requests.
//!
//! Neither `adoctra-core` nor the WASM crates depend on it.

mod http;
mod resources;

pub use http::DiagramHttp;
pub use resources::{canonicalize, FileResources, UriCache};
