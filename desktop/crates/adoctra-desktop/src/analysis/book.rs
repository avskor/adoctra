//! Keep editor analysis local. A containing document may replace only the
//! rendered page and add its dependencies and source navigation targets.
use super::{Analysis, Heading, analyze_preview, analyze_source};
use crate::{
    files::{File, Stamp},
    resources::{Buffers, Images, Input},
};
use adoctra_core::{BlockKind, Document, SourceId, SourceMap};
use adoctra_host::canonicalize;
use adoctra_html::{HtmlBackend, HtmlStart};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, PartialEq)]
pub struct Destination {
    pub path: Arc<PathBuf>,
    pub point: (usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Map {
    first: usize,
    targets: Vec<Destination>,
    pub outline: Vec<Heading>,
    local: Vec<(usize, usize)>,
}
impl Map {
    // The parsed book already contains include order, selected lines and
    // leveloffset adjustments. Only positions refer back to physical files.
    fn new(doc: &Document, sources: &SourceMap, active: SourceId, first: usize) -> Self {
        let mut outline = Vec::new();
        let mut local = Vec::new();
        let mut parents = Vec::new();
        for block in doc.flat_blocks() {
            let BlockKind::Heading { level, inlines } = &block.kind else {
                continue;
            };
            let span = block.span;
            let Some(file) = sources.get(span.source_id) else {
                continue;
            };
            let Some(pos) = file.position(span.start) else {
                continue;
            };
            let title = inlines
                .first()
                .zip(inlines.last())
                .and_then(|(a, b)| {
                    let (a, b) = (a.span(), b.span());
                    if a.source_id != span.source_id || b.source_id != span.source_id {
                        return None;
                    }
                    file.text().get(a.start..b.end)
                })
                .or_else(|| {
                    sources
                        .slice(span)
                        .map(|s| s.trim_start_matches(['=', '#']))
                })
                .unwrap_or_default()
                .trim()
                .to_owned();
            let line = pos.line - 1;
            let destination = if span.source_id == active {
                local.push((line, outline.len()));
                None
            } else {
                Some(Destination {
                    path: Arc::new(PathBuf::from(file.name())),
                    point: (line, pos.column - 1),
                })
            };
            while parents.last().is_some_and(|&(l, _)| l >= *level) {
                parents.pop();
            }
            outline.push(Heading {
                start_line: line,
                title,
                level: *level,
                line,
                destination,
                depth: parents.len(),
                parent: parents.last().map(|&(_, i)| i),
            });
            parents.push((*level, outline.len() - 1));
        }
        local.sort_unstable();
        Self {
            first,
            targets: Vec::new(),
            outline,
            local,
        }
    }
    pub fn heading(&self, line: usize) -> Option<usize> {
        let i = self
            .local
            .partition_point(|&(l, _)| l <= line)
            .checked_sub(1)?;
        Some(self.local[i].1)
    }

    pub fn included_block(&self, path: &Path, line: usize) -> Option<usize> {
        let (index, _) = self
            .targets
            .iter()
            .enumerate()
            .filter(|(_, dest)| dest.path.as_path() == path && dest.point.0 <= line)
            .min_by_key(|(_, dest)| line - dest.point.0)?;
        Some(self.first + index)
    }

    pub fn destination(&self, byte: usize) -> Option<&Destination> {
        self.targets.get(byte.checked_sub(self.first)?)
    }
}

// Active offsets must remain byte offsets for Reveal. Give blocks belonging
// to other files opaque IDs beyond EOF, valid only for this preview revision.
pub(super) fn render(
    backend: HtmlBackend,
    doc: &Document,
    start: &HtmlStart,
    sources: Option<SourceMap>,
    active: SourceId,
    len: usize,
) -> (String, Option<Map>) {
    let first = len + 1;
    let targets = Arc::new(Mutex::new(Vec::new()));
    let output = targets.clone();
    let paths: Vec<_> = sources
        .as_ref()
        .map(|map| {
            (0..)
                .map_while(|i| map.get(SourceId(i)))
                .map(|s| Arc::new(PathBuf::from(s.name())))
                .collect()
        })
        .unwrap_or_default();
    let mut map = sources
        .as_ref()
        .map(|sources| Map::new(doc, sources, active, first));
    let backend = backend.with_source_positions(move |span| {
        if span.source_id == active {
            return Some((span.start, span.end));
        }
        let source = sources.as_ref()?.get(span.source_id)?;
        let pos = source.position(span.start)?;
        let mut jumps = output.lock().unwrap();
        let offset = first + jumps.len();
        jumps.push(Destination {
            path: paths.get(span.source_id.0)?.clone(),
            point: (pos.line - 1, pos.column - 1),
        });
        Some((offset, offset + 1))
    });
    let rendered = backend.render_with_start(doc, start);
    let mut body = rendered.html;
    if let Some((_, css)) = rendered.highlighter_stylesheet {
        body.insert_str(0, &format!("<style>{css}</style>"));
    }
    if let Some(map) = &mut map {
        map.targets = std::mem::take(&mut *targets.lock().unwrap());
    }
    (body, map)
}

pub fn analyze(
    text: &str,
    path: Option<&Path>,
    buffers: Buffers,
    images: Images,
    book: Option<&Path>,
    local_preview: bool,
) -> Analysis {
    let (Some(active), Some(main)) = (path, book) else {
        return analyze_preview(text, path, buffers, images);
    };
    if main == active {
        return analyze_source(text, path, buffers, images, true);
    }
    let mut a = analyze_preview(text, path, buffers.clone(), images);
    a.dependencies.insert(main.into(), Stamp::read(main));
    if let Some(dir) = main.parent() {
        a.resource_dirs.insert(dir.into());
    }
    chapter(&mut a, text, active, buffers, main, local_preview);
    a
}

fn chapter(
    a: &mut Analysis,
    text: &str,
    active: &Path,
    mut buffers: Buffers,
    main: &Path,
    local_preview: bool,
) -> Option<()> {
    let dir = canonicalize(main.parent()?).ok()?;
    let active = canonicalize(active).ok()?;
    let root = canonicalize(main).ok()?;
    if !root.starts_with(&dir) || !active.starts_with(&dir) {
        return None;
    }
    let source = if let Some((_, draft)) = buffers
        .iter()
        .find(|(p, _)| crate::files::same_file(p, main))
    {
        draft.clone()
    } else {
        File::read(main.to_owned()).ok()?.saved
    };
    Arc::make_mut(&mut buffers).push((active.clone(), text.to_owned()));
    // A chapter's selected images and diagram permissions never grant access
    // to other chapters or the book.
    let input = Input::new(Some(main), buffers, Images::default());
    let backend = HtmlBackend::embedded().with_math_renderer(adoctra_math::preview);
    let (parsed, backend, start, sources) = input.html(&source, backend);
    let id = (1..)
        .map(SourceId)
        .map_while(|id| Some((id, sources.get(id)?)))
        .find(|(_, s)| Path::new(s.name()) == active)
        .map(|(id, _)| id);
    if let Some(id) = id {
        if local_preview {
            a.book = Some(Map::new(&parsed.document, &sources, id, text.len() + 1));
        } else {
            (a.body, a.book) = render(
                backend,
                &parsed.document,
                &start,
                Some(sources),
                id,
                text.len(),
            );
            super::styles::document(&input, &parsed.document, &mut a.body, &mut a.marks);
        }
    }
    for (p, stamp) in input.take_dependencies() {
        if p == active {
            continue;
        }
        if let Some(dir) = p.parent() {
            a.resource_dirs.insert(dir.into());
        }
        a.dependencies.insert(p, stamp);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn book_preview_uses_active_and_other_drafts_and_maps_sources() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let chapter = dir.path().join("part.adoc");
        let leaf = dir.path().join("leaf.adoc");
        fs::write(&main, "Old").unwrap();
        fs::write(&chapter, "== Intro\n\ninclude::leaf.adoc[]").unwrap();
        fs::write(&leaf, "Saved").unwrap();
        let book = "= Книга\n\ninclude::part.adoc[]\n\nEnd";
        let text = "=== Глава\n\nПривет";
        let draft = "== Черновик\n\ninclude::leaf.adoc[]";
        let buffers = Arc::new(vec![
            (main.clone(), book.into()),
            (chapter.clone(), draft.into()),
        ]);
        let local = analyze(
            text,
            Some(&leaf),
            buffers.clone(),
            Default::default(),
            Some(&main),
            true,
        );
        assert!(local.body.contains("Привет") && !local.body.contains("Черновик"));
        let a = analyze(
            text,
            Some(&leaf),
            buffers,
            Default::default(),
            Some(&main),
            false,
        );
        for name in ["Книга", "Черновик", "Привет", "End"] {
            assert!(a.body.contains(name), "{}", a.body);
        }
        assert_eq!(a.outline.len(), 1);
        assert_eq!(a.outline[0].title, "Глава");
        let map = a.book.unwrap();
        assert_eq!(map.outline, local.book.unwrap().outline);
        assert_eq!(
            map.outline
                .iter()
                .map(|h| (h.title.as_str(), h.parent))
                .collect::<Vec<_>>(),
            [("Книга", None), ("Черновик", Some(0)), ("Глава", Some(1))]
        );
        assert_eq!(map.heading(2), Some(2));
        assert!(
            map.outline[1]
                .destination
                .as_ref()
                .unwrap()
                .path
                .ends_with("part.adoc")
        );
        assert!(
            a.body.contains(&format!(
                "data-source-start=\"{}\"",
                text.find("Привет").unwrap()
            )),
            "{}",
            a.body
        );
        assert!(
            map.targets
                .iter()
                .any(|d| d.path.ends_with("main.adoc") && d.point == (4, 0)),
            "{map:?}"
        );
        assert!(
            map.targets
                .iter()
                .any(|d| d.path.ends_with("part.adoc") && d.point == (0, 0))
        );
        assert!(a.dependencies.contains_key(&main));
        assert!(!a.dependencies.contains_key(&canonicalize(&leaf).unwrap()));
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "Saved");
        let a = analyze(
            book,
            Some(&main),
            Arc::new(vec![(leaf.clone(), text.into())]),
            Default::default(),
            Some(&main),
            false,
        );
        assert!(a.body.contains("Привет"));
        assert!(
            a.book
                .unwrap()
                .targets
                .iter()
                .any(|d| d.path.ends_with("leaf.adoc") && d.point == (2, 0))
        );
    }
    #[test]
    fn book_preview_falls_back_to_unrelated_file_and_tracks_main() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let path = dir.path().join("other.adoc");
        fs::write(&path, "Other").unwrap();
        for content in [None, Some("Book")] {
            if let Some(content) = content {
                fs::write(&main, content).unwrap();
            }
            let a = analyze(
                "Other",
                Some(&path),
                Default::default(),
                Default::default(),
                Some(&main),
                false,
            );
            assert!(a.book.is_none());
            assert!(a.body.contains("Other") && !a.body.contains("Book"));
            assert!(a.dependencies.contains_key(&main));
        }
    }
}
