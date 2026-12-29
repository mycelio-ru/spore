use image::Image;
use std::{collections::BTreeMap, sync::Arc};

pub type Fields<B> = BTreeMap<Vec<u16>, Field<B>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Field<B> {
    Bytes(Arc<Vec<u8>>),
    Image(Arc<Image>),
    Block(B),
}

pub type Message<B> = Arc<Fields<B>>;
