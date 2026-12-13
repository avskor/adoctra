//! Local resources for one preview revision. The HTML renderer embeds
//! images so Blitz never needs filesystem or network access.
use adoctra_core::{
    BinaryResource, IncludeInput, Resource, ResourceError, ResourceErrorKind, ResourceProvider,
    ResourceRequest, ResourceResult, posixify_path,
};
use adoctra_host::{FileResources, canonicalize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub type Buffers = Arc<Vec<(PathBuf, String)>>;

// Scoped to one editor tab. Keys reflect the exact macro inserted by the
// picker, so neither includes nor sibling files inherit the permission.
#[derive(Clone, Default)]
pub struct Images {
    selected: Arc<HashMap<String, Selected>>,
    pub diagrams: Option<crate::diagrams::Revision>,
}

#[derive(Clone)]
struct Selected {
    path: PathBuf,
    base: Option<PathBuf>,
    images_dir: String,
}

impl Images {
    pub fn selected_path(
        &self,
        base: Option<&Path>,
        target: &str,
        dir: Option<&str>,
    ) -> Option<&Path> {
        let selected = self.selected.get(target)?;
        if selected.base.is_some()
            && (selected.base.as_deref() != base || selected.images_dir != dir.unwrap_or_default())
        {
            return None;
        }
        let path = &selected.path;
        if canonicalize(path).ok()?.as_path() != path || !path.is_file() {
            return None;
        }
        Some(path)
    }

    pub fn remember(
        &mut self,
        doc: Option<&Path>,
        dir: Option<&str>,
        target: &str,
        path: &Path,
    ) -> std::io::Result<()> {
        let path = canonicalize(path)?;
        let base = if Path::new(target).is_absolute() {
            None
        } else {
            doc.and_then(Path::parent).map(Path::to_owned)
        };
        Arc::make_mut(&mut self.selected).insert(
            target.to_owned(),
            Selected {
                path,
                base,
                images_dir: dir.unwrap_or_default().into(),
            },
        );
        Ok(())
    }
}

/// The same resource boundaries and in-memory image overrides apply to
/// preview and export. The source is always the current editor buffer.
pub struct Input {
    pub options: adoctra_core::ParseOptions,
    pub local: Option<(String, Arc<Local>)>,
}

impl Input {
    pub fn new(path: Option<&Path>, buffers: Buffers, images: Images) -> Self {
        let mut options = adoctra_core::ParseOptions::default();
        options.attributes.set("source-highlighter@", "rouge");
        options.attributes.set("rouge-css@", "style");
        if let Some(diagrams) = &images.diagrams {
            options.extensions = Some(diagrams.registry());
        }
        let local = Local::open(path, buffers, images);
        if local.is_some() {
            options.attributes.set("data-uri", "");
        }
        Self { options, local }
    }

    pub fn html(
        &self,
        text: &str,
        backend: adoctra_html::HtmlBackend,
    ) -> (
        adoctra_core::ParseResult,
        adoctra_html::HtmlBackend,
        adoctra_html::HtmlStart,
    ) {
        let backend = match &self.local {
            Some((name, provider)) => backend.with_resources(provider.clone(), Some(name.clone())),
            None => backend,
        };
        let mut start = backend.start();
        let result = self.parse(text, Some(&mut start));
        (result, backend, start)
    }

    pub fn parse(
        &self,
        text: &str,
        start: Option<&mut dyn adoctra_core::ConversionStart>,
    ) -> adoctra_core::ParseResult {
        let Some((name, provider)) = &self.local else {
            return match start {
                Some(start) => adoctra_core::parse_with_start(text, &self.options, start),
                None => adoctra_core::parse_with_options(text, &self.options),
            };
        };
        let mut sources = adoctra_core::SourceMap::new();
        sources.add(name.clone(), text);
        match start {
            Some(start) => adoctra_core::parse_resource_with_start(
                &mut sources,
                &self.options,
                provider.as_ref(),
                start,
            ),
            None => adoctra_core::parse_resource(&mut sources, &self.options, provider.as_ref()),
        }
        .expect("primary source is registered as decoded UTF-8")
    }
}

pub struct Local {
    files: Option<FileResources>,
    images: Images,
    base: Option<PathBuf>,
    buffers: Buffers,
    names: HashMap<String, usize>,
}

impl Local {
    pub fn open(
        doc: Option<&Path>,
        buffers: Buffers,
        images: Images,
    ) -> Option<(String, Arc<Self>)> {
        let base = doc.and_then(Path::parent).map(Path::to_owned);
        let Some(path) = doc.and_then(|p| canonicalize(p).ok()) else {
            return (!images.selected.is_empty() || images.diagrams.is_some()).then(|| {
                (
                    "-".into(),
                    Arc::new(Self {
                        files: None,
                        buffers,
                        images,
                        base,
                        names: HashMap::new(),
                    }),
                )
            });
        };
        let root = path.parent()?;
        let files = FileResources::base_dir(root);
        let names = buffers
            .iter()
            .enumerate()
            .filter_map(|(i, (other, _))| {
                let other = canonicalize(other).ok()?;
                other
                    .starts_with(root)
                    .then_some((posixify_path(other.to_str()?), i))
            })
            .collect();
        Some((
            posixify_path(path.to_str()?),
            Arc::new(Self {
                files: Some(files),
                images,
                base,
                buffers,
                names,
            }),
        ))
    }
}

impl ResourceProvider for Local {
    fn document_path(&self, name: &str) -> Option<String> {
        self.files.as_ref()?.document_path(name)
    }

    fn image_override(&self, target: &str, dir: Option<&str>) -> Option<Vec<u8>> {
        if let Some(bytes) = self.images.diagrams.as_ref().and_then(|d| d.image(target)) {
            return Some(bytes);
        }
        let path = self
            .images
            .selected_path(self.base.as_deref(), target, dir)?;
        std::fs::read(path).ok()
    }

    fn load_binary(&self, request: ResourceRequest<'_>) -> ResourceResult<BinaryResource> {
        // FileResources also supports URIs for the CLI. Keep this provider
        // local even if a document explicitly enables allow-uri-read.
        let remote = |s: &str| {
            s.starts_with("//")
                || s.starts_with(r"\\")
                || s.split_once(':')
                    .is_some_and(|(scheme, _)| scheme.len() > 1)
        };
        if remote(request.target) || request.referrer.is_some_and(remote) {
            return Err(ResourceError::new(
                ResourceErrorKind::AccessDenied,
                request.target,
                "preview only reads local files",
            ));
        }
        self.files
            .as_ref()
            .ok_or_else(|| {
                ResourceError::new(
                    ResourceErrorKind::AccessDenied,
                    request.target,
                    "unsaved document has no resource directory",
                )
            })?
            .load_binary(request)
    }

    fn load(&self, request: ResourceRequest<'_>) -> ResourceResult<Resource> {
        self.load_binary(request)?.decode(None)
    }

    fn prepare_include(
        &self,
        request: ResourceRequest<'_>,
        encoding: Option<&str>,
        limit: Option<usize>,
    ) -> ResourceResult<IncludeInput> {
        let mut file = self.load_binary(request)?;
        if let Some(&i) = self.names.get(&file.name) {
            // Open documents have already been decoded by the editor.
            file.bytes = self.buffers[i].1.as_bytes().to_vec();
            file.prepare_include(None, limit)
        } else {
            file.prepare_include(encoding, limit)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze_file;
    use std::fs;

    #[test]
    fn nested_includes_use_their_own_directory_and_live_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("main.adoc");
        let chapter = dir.path().join("chapters");
        fs::create_dir(&chapter).unwrap();
        let leaf = chapter.join("leaf.adoc");
        fs::write(&leaf, "На диске").unwrap();
        fs::write(
            chapter.join("part.adoc"),
            "== Раздел\n\ninclude::leaf.adoc[]",
        )
        .unwrap();
        let src = "= Книга\n\ninclude::chapters/part.adoc[]\n\nКонец";
        fs::write(&root, "").unwrap();
        let a = analyze_file(
            src,
            Some(&root),
            Arc::new(vec![(leaf.clone(), "*Черновик*".into())]),
        );
        assert!(a.body.contains("<strong>Черновик</strong>"), "{}", a.body);
        assert!(a.body.contains("Раздел") && !a.body.contains("На диске"));
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "На диске");
        let a = analyze_file(src, Some(&root), Default::default());
        assert!(a.body.contains("На диске"));
    }

    #[test]
    fn picker_grants_only_the_named_image_and_never_grants_includes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.png");
        fs::write(&path, "selected").unwrap();
        let target = posixify_path(path.to_str().unwrap());
        let mut images = Images::default();
        images.remember(None, None, &target, &path).unwrap();
        let (_, local) = Local::open(None, Default::default(), images).unwrap();
        assert_eq!(local.image_override(&target, None).unwrap(), b"selected");
        assert_eq!(local.image_override("other.png", None), None);
        let request = ResourceRequest {
            target: &target,
            referrer: None,
        };
        assert!(local.prepare_include(request, None, None).is_err());
        assert!(local.load_binary(request).is_err());
    }

    #[test]
    fn restrict_reads_to_local_files_under_the_document_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs/main.adoc");
        std::fs::create_dir(root.parent().unwrap()).unwrap();
        fs::write(&root, "").unwrap();
        fs::write(dir.path().join("outside.adoc"), "outside").unwrap();
        let (name, provider) =
            Local::open(Some(&root), Default::default(), Default::default()).unwrap();
        for target in [
            "../outside.adoc",
            "https://example.invalid/a.png",
            "file:///tmp/a",
            "//host/resource",
        ] {
            let error = provider
                .load_binary(ResourceRequest {
                    target,
                    referrer: Some(&name),
                })
                .unwrap_err();
            assert_eq!(error.kind, ResourceErrorKind::AccessDenied);
        }
    }
}
