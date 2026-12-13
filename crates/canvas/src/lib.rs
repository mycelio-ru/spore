use ab_glyph::FontRef;
use anyhow::{Result, ensure};
use image::Image;
use imageproc::{
    drawing::{draw_hollow_rect_mut, draw_text_mut},
    image::{ImageBuffer, Rgb},
    rect::Rect,
};
use std::sync::{Arc, LazyLock};

static FONT: LazyLock<FontRef<'static>> = LazyLock::new(|| {
    FontRef::try_from_slice(include_bytes!("../fonts/DejaVuSansMono.ttf"))
        .expect("bundled DejaVu Sans Mono font")
});

pub struct Canvas {
    frame: Arc<Image>,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Canvas {
    pub fn new(frame: Arc<Image>) -> Self {
        Self {
            x: 0,
            y: 0,
            width: frame.width(),
            height: frame.height(),
            frame,
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }

    fn check_bounds(&self, x: u32, y: u32, width: u32, height: u32) -> Result<()> {
        ensure!(
            width > 0
                && height > 0
                && width <= self.width
                && height <= self.height
                && x <= self.width - width
                && y <= self.height - height,
            "region outside image"
        );
        Ok(())
    }

    pub fn crop(&mut self, x: u32, y: u32, width: u32, height: u32) -> Result<()> {
        self.check_bounds(x, y, width, height)?;
        self.x += x;
        self.y += y;
        self.width = width;
        self.height = height;
        Ok(())
    }

    fn materialize(&mut self) -> Result<()> {
        if self.width != self.frame.width() || self.height != self.frame.height() {
            self.frame = Arc::new(self.frame.crop(self.x, self.y, self.width, self.height)?);
            self.x = 0;
            self.y = 0;
        }
        Ok(())
    }

    fn buffer(&mut self) -> Result<ImageBuffer<Rgb<u8>, &mut [u8]>> {
        self.materialize()?;
        Ok(ImageBuffer::from_raw(
            self.width,
            self.height,
            Arc::make_mut(&mut self.frame).pixels_mut(),
        )
        .expect("validated RGB8 dimensions"))
    }

    pub fn rectangle(&mut self, x: u32, y: u32, width: u32, height: u32) -> Result<()> {
        self.check_bounds(x, y, width, height)?;
        ensure!(
            x + width <= i32::MAX as u32 && y + height <= i32::MAX as u32,
            "rectangle exceeds drawing range"
        );
        let rect = Rect::at(x as i32, y as i32).of_size(width, height);
        draw_hollow_rect_mut(&mut self.buffer()?, rect, Rgb([255; 3]));
        Ok(())
    }

    pub fn text(&mut self, x: u32, y: u32, text: &str) -> Result<()> {
        self.check_bounds(x, y, 1, 1)?;
        if text.is_empty() {
            return Ok(());
        }
        draw_text_mut(
            &mut self.buffer()?,
            Rgb([255; 3]),
            x.try_into()?,
            y.try_into()?,
            16.0,
            &*FONT,
            text,
        );
        Ok(())
    }

    pub fn commit(&mut self) -> Result<Arc<Image>> {
        self.materialize()?;
        Ok(self.frame.clone())
    }
}
