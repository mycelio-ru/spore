use crate::{Error, Result};
use ndarray::ArcArray3;
use std::time::Instant;

/// A packed RGB8 frame, shared between instances as `Arc<Image>`.
#[derive(Clone, Debug)]
pub struct Image {
    pixels: ArcArray3<u8>,
    captured_at: Option<Instant>,
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.pixels == other.pixels
    }
}

impl Image {
    pub const FORMAT: &'static str = "rgb8";

    pub fn from_rgb8(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self> {
        if !(width > 0 && height > 0) {
            return Err(Error::EmptyFrame);
        }
        let pixels = ArcArray3::from_shape_vec((height as usize, width as usize, 3), pixels)
            .map_err(|source| Error::PixelCount {
                width,
                height,
                source,
            })?;
        Ok(Self {
            pixels,
            captured_at: None,
        })
    }

    /// Adopt a packed HWC view, including one starting partway through its allocation.
    pub fn from_shared_rgb8(pixels: ArcArray3<u8>) -> Result<Self> {
        if !pixels.is_standard_layout() {
            return Err(Error::Layout);
        }
        Self::from_hwc_rgb8(pixels)
    }

    /// Share a packed HWC range, or pack strided RGB elements into one frame.
    pub fn from_hwc_rgb8(pixels: ArcArray3<u8>) -> Result<Self> {
        let (height, width, channels) = pixels.dim();
        if !(width > 0 && height > 0) {
            return Err(Error::EmptyFrame);
        }
        if !(u32::try_from(width).is_ok() && u32::try_from(height).is_ok()) {
            return Err(Error::DimensionsOverflow);
        }
        if channels != 3 {
            return Err(Error::Channels);
        }
        if pixels.is_standard_layout() {
            return Ok(Self {
                pixels,
                captured_at: None,
            });
        }
        let mut packed = Vec::new();
        packed.try_reserve_exact(pixels.len())?;
        packed.extend(pixels.iter().copied());
        Self::from_rgb8(width as u32, height as u32, packed)
    }

    /// Return an owning HWC representation that shares this frame's pixels.
    pub fn shared_rgb8(&self) -> ArcArray3<u8> {
        self.pixels.clone()
    }

    pub fn decode_jpeg(bytes: &[u8]) -> Result<Self> {
        let rgb = image_codec::load_from_memory_with_format(bytes, image_codec::ImageFormat::Jpeg)?
            .into_rgb8();
        Self::from_rgb8(rgb.width(), rgb.height(), rgb.into_raw())
    }

    pub fn encode_jpeg(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        image_codec::codecs::jpeg::JpegEncoder::new(&mut bytes).encode(
            self.pixels(),
            self.width(),
            self.height(),
            image_codec::ExtendedColorType::Rgb8,
        )?;
        Ok(bytes)
    }

    pub fn crop(&self, x: u32, y: u32, width: u32, height: u32) -> Result<Self> {
        if !(width > 0
            && height > 0
            && width <= self.width()
            && height <= self.height()
            && x <= self.width() - width
            && y <= self.height() - height)
        {
            return Err(Error::CropBounds);
        };
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
        let source = self.pixels();
        for row in y..y + height {
            let start = (row as usize * self.width() as usize + x as usize) * 3;
            pixels.extend_from_slice(&source[start..start + width as usize * 3]);
        }
        let mut cropped = Self::from_rgb8(width, height, pixels)?;
        cropped.captured_at = self.captured_at;
        Ok(cropped)
    }

    pub fn with_capture_time(mut self, captured_at: Instant) -> Self {
        self.captured_at = Some(captured_at);
        self
    }

    pub fn captured_at(&self) -> Option<Instant> {
        self.captured_at
    }

    pub fn width(&self) -> u32 {
        self.pixels.dim().1 as u32
    }
    pub fn height(&self) -> u32 {
        self.pixels.dim().0 as u32
    }
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        self.pixels.as_slice_mut().expect("packed HWC RGB8")
    }
    pub fn pixels(&self) -> &[u8] {
        self.pixels.as_slice().expect("packed HWC RGB8")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_rgb8_accepts_packed_offset_ranges_only() {
        let pixels = ArcArray3::from_shape_vec((3, 4, 3), (0..36).collect()).unwrap();
        let row = pixels.clone().slice_move(ndarray::s![1..2, .., ..]);
        let frame = Image::from_shared_rgb8(row).unwrap();
        assert_eq!((frame.width(), frame.height()), (4, 1));
        assert_eq!(frame.pixels().as_ptr(), pixels.as_ptr().wrapping_add(12));
        assert_eq!(frame.pixels(), &pixels.as_slice().unwrap()[12..24]);
        assert!(
            Image::from_shared_rgb8(pixels.clone().slice_move(ndarray::s![.., 1..3, ..])).is_err()
        );
        assert!(
            Image::from_shared_rgb8(pixels.clone().slice_move(ndarray::s![.., .., ..2])).is_err()
        );
        assert!(Image::from_shared_rgb8(pixels.slice_move(ndarray::s![0..0, .., ..])).is_err());
    }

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
