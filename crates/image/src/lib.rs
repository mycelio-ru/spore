use anyhow::{Result, ensure};

/// A packed RGB8 frame, shared between instances as `Arc<Image>`.
#[derive(Debug, PartialEq)]
pub struct Image {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Image {
    pub const FORMAT: &'static str = "rgb8";

    pub fn from_rgb8(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self> {
        ensure!(width > 0 && height > 0, "frame dimensions must be positive");
        let length = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3));
        ensure!(
            length == Some(pixels.len()),
            "invalid pixel length for {width}x{height} RGB8 frame"
        );
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_rgb8_dimensions_and_lengths() {
        for (width, height, len) in [
            (0, 1, 0),
            (1, 0, 0),
            (2, 1, 5),
            (1, 1, 4),
            (u32::MAX, u32::MAX, 0),
        ] {
            assert!(Image::from_rgb8(width, height, vec![0; len]).is_err());
        }
    }
}
