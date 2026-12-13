//! Standalone file references. Slash commands leave a path ready to
//! overwrite. The Insert menu supplies a path from the system file picker.
use super::{Analysis, Document, blocks::padding, format::protected};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    Image,
    Include,
}

impl Document {
    pub(crate) fn accepts_resource(&self, text: &str, analysis: &Analysis) -> bool {
        self.formula.is_none()
            && self.picker.is_none()
            && !protected(text, &self.starts, analysis, self.current)(self.line())
            && self.table_bounds(text, analysis).is_none()
    }

    pub(super) fn resource(
        &mut self,
        text: &str,
        analysis: &Analysis,
        kind: Resource,
        path: Option<&str>,
    ) -> Option<String> {
        if !self.accepts_resource(text, analysis) {
            return None;
        }
        let target = self.block_target(text, path.is_none());
        let (lead, tail) = padding(text, &target);
        let (prefix, default) = match kind {
            Resource::Image => ("image::", "image.png"),
            Resource::Include => ("include::", "file.adoc"),
        };
        let name = path.unwrap_or(default);
        let at = target.start + lead.len() + prefix.len();
        let result = self.change(text, target, format!("{lead}{prefix}{name}[]{tail}"))?;
        if path.is_none() {
            self.select_bytes(at, at + name.len());
        } else if kind == Resource::Image {
            self.set_position(at + name.len() + 1);
        }
        self.reveal = true;
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::analyze,
        document::{Format, Input},
    };

    #[test]
    fn slash_replaces_only_the_query_and_selects_the_path() {
        for (query, markup, name) in [
            ("/image", "image::image.png[]", "image.png"),
            ("/рисунок", "image::image.png[]", "image.png"),
            ("/include", "include::file.adoc[]", "file.adoc"),
            ("/включить", "include::file.adoc[]", "file.adoc"),
        ] {
            let src = "До\n\nПосле";
            let a = analyze(src);
            let mut d = Document::new(src);
            d.set_position("До\n".len());
            let mut s = src.to_owned();
            for c in query.chars() {
                s = d.update(Input::Type(c.to_string()), &s, &a).unwrap();
            }
            let result = d.update(Input::Enter, &s, &a).unwrap();
            assert_eq!(result, format!("До\n\n{markup}\n\nПосле"));
            assert_eq!(&result[d.range()], name);
            assert_eq!(d.update(Input::Undo(false), &result, &a).unwrap(), s);
        }
    }

    #[test]
    fn file_macros_keep_existing_text_and_place_the_caret() {
        let src = "= Книга\n:imagesdir: img\n\nТекст";
        let a = analyze(src);
        assert_eq!(a.images_dir.as_deref(), Some("img"));
        let mut d = Document::new(src);
        d.set_position(src.len());
        let next = d
            .update(
                Input::Resource(Resource::Image, Some("fig 1.png".into())),
                src,
                &a,
            )
            .unwrap();
        let image = d.update(Input::Type("Схема".into()), &next, &a).unwrap();
        assert_eq!(image, format!("{src}\n\nimage::fig 1.png[Схема]"));
        let body = analyze(&image).body;
        assert!(body.contains("img/fig") && body.contains("Схема"), "{body}");
        let included = d
            .update(
                Input::Resource(Resource::Include, Some("главы/1.adoc".into())),
                &image,
                &a,
            )
            .unwrap();
        assert_eq!(included, format!("{image}\n\ninclude::главы/1.adoc[]"));
    }

    #[test]
    fn inline_macros_reuse_selection() {
        let src = "раздел";
        for (cmd, markup, focus) in [
            (Format::Xref, "<<id,раздел>>", "id"),
            (Format::Footnote, "footnote:[раздел]", "раздел"),
            (Format::Attribute, "{раздел}", "раздел"),
        ] {
            let mut d = Document::new(src);
            d.select_bytes(0, src.len());
            let next = d.update(Input::Format(cmd), src, &analyze(src)).unwrap();
            assert_eq!(next, markup);
            assert_eq!(&next[d.range()], focus);
        }
    }
}
