//! Same plugin contract and stream framing as libnfm, with a GNU Radio flowgraph.
#[path = "gnuradio/engine.rs"]
mod engine;
#[path = "../src/plugin.rs"]
mod plugin;
#[path = "../src/receiver.rs"]
mod receiver;
