//! Native HTTP/1.1 transport shared by the in-process Spore adapters.
mod client;
mod connection;
mod request;
mod server;
mod sse;
pub use sse::SseDecoder;
pub mod websocket;

pub use axum::{Router, body, http, routing};
pub use client::{
    ClientOptions, NamedClient, ResponseStream, absolute_http_url, is_connect, is_timeout,
};
pub use reqwest::{Body as ClientBody, Client};
pub use server::{BoundServer, Limits, RequestLimits, Server};

use anyhow::{Result, ensure};
use std::time::Duration;

/// A pooled HTTP(S) client. Status codes and redirects are returned to the caller.
/// `Response::chunk` reads the body incrementally under the same deadline as the headers.
pub fn client(timeout: Duration) -> Result<Client> {
    ensure!(!timeout.is_zero(), "client timeout must be positive");
    Ok(Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()?)
}
