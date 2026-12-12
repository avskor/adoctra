//! Map source byte spans to the visible shaped rows. The same rectangles
//! drive the wavy lines in the CPU bitmap and the tooltip hit areas.
use super::{Analysis, Document, Edit};
use iced::Rectangle;

impl Document {
    pub(super) fn underline(&mut self, analysis: &Analysis, pixels: &mut [u8], w: u32, h: u32) {
        self.hits.clear();
        if !self.current || analysis.marks.is_empty() {
            return;
        }
        self.editor.with_buffer(|b| {
            for run in b.layout_runs() {
                let line = self.rows[run.line_i];
                let base = self.starts[line];
                for (i, m) in analysis.marks.iter().enumerate() {
                    if m.start.0 > line {
                        break;
                    }
                    if m.end.0 < line {
                        continue;
                    }
                    let start = m.bytes.start.saturating_sub(base);
                    let end = m.bytes.end.saturating_sub(base);
                    let mut left = f32::INFINITY;
                    let mut right = 0f32;
                    for g in run.glyphs {
                        if g.end > start && g.start < end.max(start.saturating_add(1)) {
                            left = left.min(g.x);
                            right = right.max(g.x + g.w);
                        }
                    }
                    // Anchor empty ranges at the end of a line, including EOF.
                    if !left.is_finite() {
                        if line != m.start.0
                            || start < run.text.len()
                            || !run.glyphs.last().is_none_or(|g| g.end == run.text.len())
                        {
                            continue;
                        }
                        left = run.line_w;
                    }
                    let x0 = (left.floor() as u32).min(w.saturating_sub(5));
                    let x1 = (right.ceil() as u32).max(x0 + 5).min(w);
                    let top = run.line_top.max(0.);
                    let bottom = (run.line_top + run.line_height).min(h as f32);
                    if bottom <= top {
                        continue;
                    }
                    let [r, g, b, _] = m.color().into_rgba8();
                    for x in x0..x1 {
                        let y = (run.line_top + run.line_height).floor() as i32 - 3
                            + [0, 1, 2, 1][x as usize % 4];
                        if y >= 0 && y < h as i32 {
                            let at = 4 * (y as usize * w as usize + x as usize);
                            pixels[at..at + 3].copy_from_slice(&[r, g, b]);
                        }
                    }
                    self.hits.push((
                        i,
                        Rectangle {
                            x: x0 as f32 + 10.,
                            y: top,
                            width: (x1 - x0) as f32,
                            height: bottom - top,
                        },
                    ));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Input, analysis::analyze};
    use iced::Size;

    #[test]
    fn visible_hits_follow_wrapping_folds_and_edits() {
        let src = "== Раздел\n\nПривет <<missing>>";
        let a = analyze(src);
        let mut d = Document::new(src);
        let size = Size::new(520., 300.);
        d.parsed();
        d.render(size, &a);
        assert_eq!(d.hits.len(), 1);
        assert!(d.hits[0].1.x > 30.);
        d.render(Size::new(46., 300.), &a);
        assert!(d.hits.len() > 1);
        d.update(Input::Fold(0), src, &a);
        d.render(size, &a);
        assert!(d.hits.is_empty());
        d.update(Input::GoTo(2, 7), src, &a);
        d.render(size, &a);
        assert_eq!(d.hits.len(), 1);
        d.update(Input::Insert("x".into()), src, &a);
        d.render(size, &a);
        assert!(d.hits.is_empty());
    }
}
