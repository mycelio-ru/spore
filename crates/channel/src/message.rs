use image::Image;
use std::sync::Arc;

/// A payload snapshot. Text owns its UTF-16 code units, frames share immutable pixels.
#[derive(Debug, PartialEq)]
pub enum Message {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(Vec<u16>),
    Image(Arc<Image>),
}
