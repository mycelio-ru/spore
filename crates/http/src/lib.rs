//! Native HTTP/1.1 transport shared by the in-process Spore adapters.
pub mod application;
mod client;
mod connection;
pub mod errors;
mod headers;
pub use headers::parse_headers;
mod request;
mod server;
mod sse;
pub use sse::SseDecoder;
pub mod websocket;

pub use axum::{Router, body, http, routing};
pub use client::{
    ClientOptions, NamedClient, ResponseStream, absolute_http_url, client, is_connect, is_timeout,
    service_url,
};
pub use reqwest::{Body as ClientBody, Client};
pub use server::{BoundServer, Limits, RequestLimits, Server};

pub use errors::{Error, Result};
