use image::Image;
use std::{collections::BTreeMap, sync::Arc};

pub type Fields = BTreeMap<Vec<u16>, Field>;

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    Bytes(Arc<Vec<u8>>),
    Image(Arc<Image>),
}

pub type Message = Arc<Fields>;
