//! Iced 0.14's wgpu cache schedules RGBA uploads of 2 MiB or more on a
//! worker and skips drawing the image until it arrives. Keep each strip
//! below that threshold so even the first frame after an edit is complete.
use iced::advanced::image::{Handle, Image, Renderer as _};
use iced::{
    Element, Point, Rectangle, Renderer, Size,
    widget::{column, image},
};

const SYNC_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub struct Raster {
    strips: Vec<Handle>,
    scale: f32,
}

impl Raster {
    pub fn update(&mut self, width: u32, height: u32, scale: f32, pixels: &[u8]) {
        let stride = width as usize * 4;
        debug_assert_eq!(pixels.len(), stride * height as usize);
        let rows = ((SYNC_LIMIT - 1) / stride).clamp(1, 128);
        let chunks = pixels.chunks(stride * rows);
        self.strips.truncate(chunks.len());
        self.scale = scale;
        for (i, chunk) in chunks.enumerate() {
            // Don't invalidate the GPU cache when only the caret moved or
            // when the next parser result left a region unchanged.
            if let Some(Handle::Rgba {
                width: w,
                pixels: old,
                ..
            }) = self.strips.get(i)
                && *w == width
                && old.as_ref() == chunk
            {
                continue;
            }
            let strip = Handle::from_rgba(width, (chunk.len() / stride) as u32, chunk.to_vec());
            if let Some(old) = self.strips.get_mut(i) {
                *old = strip
            } else {
                self.strips.push(strip)
            }
        }
    }

    fn parts(&self) -> impl Iterator<Item = (&Handle, Size)> {
        self.strips.iter().map(|handle| {
            let Handle::Rgba { width, height, .. } = handle else {
                unreachable!()
            };
            (
                handle,
                Size::new(*width as f32 / self.scale, *height as f32 / self.scale),
            )
        })
    }

    pub fn draw(&self, r: &mut Renderer, mut origin: Point, clip: Rectangle) {
        for (handle, size) in self.parts() {
            r.draw_image(
                Image::new(handle.clone()),
                Rectangle::new(origin, size),
                clip,
            );
            origin.y += size.height;
        }
    }

    pub fn view<Message: 'static>(&self) -> Element<'_, Message> {
        column(self.parts().map(|(handle, size)| {
            image(handle.clone())
                .width(size.width)
                .height(size.height)
                .into()
        }))
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn large_frames_are_complete_and_reuse_unchanged_strips() {
        for (w, h) in [(902, 921), (1024, 512), (4096, 515)] {
            let mut pixels = vec![255; w * h * 4];
            let mut frame = Raster::default();
            frame.update(w as u32, h as u32, 2., &pixels);
            let ids: Vec<_> = frame.strips.iter().map(Handle::id).collect();
            pixels[0] = 0;
            frame.update(w as u32, h as u32, 2., &pixels);
            let mut offset = 0;
            for (i, (handle, size)) in frame.parts().enumerate() {
                let Handle::Rgba { pixels: bytes, .. } = handle else {
                    unreachable!()
                };
                assert!(bytes.len() < SYNC_LIMIT);
                assert_eq!(size.width, w as f32 / 2.);
                assert_eq!(handle.id() == ids[i], i != 0);
                assert_eq!(bytes.as_ref(), &pixels[offset..offset + bytes.len()]);
                offset += bytes.len();
            }
            assert_eq!(offset, pixels.len());
        }
    }
}
