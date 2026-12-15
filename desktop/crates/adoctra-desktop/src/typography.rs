//! Fonts are process-local. Share the original TTF bytes across tabs and renderers.
use crate::i18n::tr;
use cosmic_text::{Family, Metrics, fontdb};
use linebender_resource_handle::Blob;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub const INTER: &[u8] = include_bytes!("../../../assets/fonts/Inter[opsz,wght].ttf");
pub const MONO: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono[wght].ttf");
const FONTS: [&[u8]; 6] = [
    INTER,
    include_bytes!("../../../assets/fonts/Inter-Italic[opsz,wght].ttf"),
    MONO,
    include_bytes!("../../../assets/fonts/JetBrainsMono-Italic[wght].ttf"),
    include_bytes!("../../../assets/fonts/SourceSerif4[opsz,wght].ttf"),
    include_bytes!("../../../assets/fonts/SourceSerif4-Italic[opsz,wght].ttf"),
];

pub fn source_fonts() -> cosmic_text::FontSystem {
    cosmic_text::FontSystem::new_with_fonts(
        FONTS.map(|bytes| fontdb::Source::Binary(Arc::new(bytes))),
    )
}

pub fn preview_fonts() -> blitz_dom::FontContext {
    let mut ctx = blitz_dom::FontContext::new();
    for bytes in FONTS {
        ctx.collection
            .register_fonts(Blob::new(Arc::new(bytes)), None);
    }
    ctx
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Face {
    Mono,
    Inter,
    Serif,
    SystemMono,
    SystemSans,
    SystemSerif,
}

impl Face {
    pub const ALL: [Self; 6] = [
        Self::Mono,
        Self::Inter,
        Self::Serif,
        Self::SystemMono,
        Self::SystemSans,
        Self::SystemSerif,
    ];

    pub fn family(self) -> Family<'static> {
        match self {
            Self::Mono => Family::Name("JetBrains Mono"),
            Self::Inter => Family::Name("Inter"),
            Self::Serif => Family::Name("Source Serif 4"),
            Self::SystemMono => Family::Monospace,
            Self::SystemSans => Family::SansSerif,
            Self::SystemSerif => Family::Serif,
        }
    }

    pub fn css(self) -> &'static str {
        match self {
            Self::Mono => "'JetBrains Mono', monospace",
            Self::Inter => "Inter, sans-serif",
            Self::Serif => "'Source Serif 4', serif",
            Self::SystemMono => "monospace",
            Self::SystemSans => "sans-serif",
            Self::SystemSerif => "serif",
        }
    }
}

impl std::fmt::Display for Face {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.family() {
            Family::Name(name) => name,
            Family::Monospace => tr("Системный моно", "System mono"),
            Family::Serif => tr("С засечками (ОС)", "System serif"),
            _ => tr("Без засечек (ОС)", "System sans"),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct TextStyle {
    pub face: Face,
    pub size: u8,
    pub spacing: u8,
}

impl TextStyle {
    pub const SOURCE: Self = Self {
        face: Face::Mono,
        size: 14,
        spacing: 145,
    };
    pub const PREVIEW: Self = Self {
        face: Face::Serif,
        size: 16,
        spacing: 150,
    };

    pub fn normalized(self) -> Self {
        Self {
            size: self.size.clamp(11, 32),
            spacing: self.spacing.clamp(120, 200),
            ..self
        }
    }

    pub fn metrics(self, zoom: i8) -> Metrics {
        let size = self.size as f32 + zoom as f32;
        Metrics::new(size, size * self.spacing as f32 / 100.)
    }

    pub fn zoom_percent(self, zoom: i8) -> u32 {
        (100. * self.metrics(zoom).font_size / self.size as f32).round() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_faces_cover_russian_and_english() {
        let fonts = source_fonts();
        let mut preview = preview_fonts();
        for name in ["Inter", "JetBrains Mono", "Source Serif 4"] {
            assert!(preview.collection.family_by_name(name).is_some());
            for italic in [true, false] {
                let face = fonts
                    .db()
                    .faces()
                    .find(|f| {
                        f.families.iter().any(|(n, _)| n == name)
                            && matches!(f.source, fontdb::Source::Binary(_))
                            && (f.style == cosmic_text::Style::Italic) == italic
                    })
                    .unwrap();
                fonts
                    .db()
                    .with_face_data(face.id, |data, index| {
                        use cosmic_text::skrifa::{FontRef, MetadataProvider};
                        let font = FontRef::from_index(data, index).unwrap();
                        for c in "АЯёЙЩжAaZz".chars() {
                            assert!(font.charmap().map(c).is_some(), "{name} {c}");
                        }
                    })
                    .unwrap();
            }
        }
    }
}
