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
    sync::{Arc, Mutex},
};

pub type Dependencies = std::collections::BTreeMap<PathBuf, crate::files::Stamp>;
pub type Buffers = Arc<Vec<(PathBuf, String)>>;

// Scoped to one editor tab. Keys reflect the exact macro inserted by the
// picker, so neither includes nor sibling files inherit the permission.
#[derive(Clone, Default)]
pub struct Images {
    pub antora: Option<Arc<adoctra_antora::Catalog>>,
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
    fn granted_path(&self, base: Option<&Path>, target: &str, dir: Option<&str>) -> Option<&Path> {
        let selected = self.selected.get(target)?;
        if selected.base.is_some()
            && (selected.base.as_deref() != base || selected.images_dir != dir.unwrap_or_default())
        {
            return None;
        }
        Some(&selected.path)
    }

    pub fn selected_path(
        &self,
        base: Option<&Path>,
        target: &str,
        dir: Option<&str>,
    ) -> Option<&Path> {
        let path = self.granted_path(base, target, dir)?;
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
        if let (Some(catalog), Some(path)) = (&images.antora, path) {
            for (key, value) in catalog.attributes(path) {
                options.attributes.set(key, value);
            }
        }
        let diagrams = images.diagrams.clone();
        let local = Local::open(path, buffers, images);
        if let Some(diagrams) = diagrams {
            options.extensions =
                Some(diagrams.registry(local.as_ref().map(|(_, local)| local.clone())));
        }
        if local.is_some() {
            options.attributes.set("data-uri", "");
        }
        Self { options, local }
    }

    // Take the paths only after HTML conversion has embedded its images.
    pub fn take_dependencies(&self) -> Dependencies {
        self.local
            .as_ref()
            .map(|(_, local)| std::mem::take(&mut *local.dependencies.lock().unwrap()))
            .unwrap_or_default()
    }

    pub fn html(
        &self,
        text: &str,
        backend: adoctra_html::HtmlBackend,
    ) -> (
        adoctra_core::ParseResult,
        adoctra_html::HtmlBackend,
        adoctra_html::HtmlStart,
        adoctra_core::SourceMap,
    ) {
        let backend = match &self.local {
            Some((name, provider)) => backend.with_resources(provider.clone(), Some(name.clone())),
            None => backend,
        };
        let mut start = backend.start();
        let mut sources = adoctra_core::SourceMap::new();
        let result = self.parse_into(text, Some(&mut start), &mut sources);
        (result, backend, start, sources)
    }

    pub fn parse(
        &self,
        text: &str,
        start: Option<&mut dyn adoctra_core::ConversionStart>,
    ) -> adoctra_core::ParseResult {
        self.parse_into(text, start, &mut adoctra_core::SourceMap::new())
    }

    fn parse_into(
        &self,
        text: &str,
        start: Option<&mut dyn adoctra_core::ConversionStart>,
        sources: &mut adoctra_core::SourceMap,
    ) -> adoctra_core::ParseResult {
        let Some((name, provider)) = &self.local else {
            return match start {
                Some(start) => adoctra_core::parse_with_start(text, &self.options, start),
                None => adoctra_core::parse_with_options(text, &self.options),
            };
        };
        sources.add(name.clone(), text);
        match start {
            Some(start) => adoctra_core::parse_resource_with_start(
                sources,
                &self.options,
                provider.as_ref(),
                start,
            ),
            None => adoctra_core::parse_resource(sources, &self.options, provider.as_ref()),
        }
        .expect("primary source is registered as decoded UTF-8")
    }
}

const ASSET_LIMIT: usize = 1024 * 1024;
pub fn read_asset(path: &Path) -> Option<String> {
    use std::io::Read;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > ASSET_LIMIT as u64 {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(ASSET_LIMIT as u64 + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= ASSET_LIMIT).then(|| text.trim_start_matches('\u{feff}').to_owned())
}

pub struct Local {
    document: Option<PathBuf>,
    dependencies: Mutex<Dependencies>,
    root: Option<PathBuf>,
    files: Option<FileResources>,
    images: Images,
    base: Option<PathBuf>,
    buffers: Buffers,
    names: HashMap<String, usize>,
}

impl Local {
    // A block macro is relative to the primary document, like stylesdir.
    // Never pass a source file path to a renderer, only its bounded text.
    pub fn asset(&self, name: &str, extensions: &[&str]) -> Option<String> {
        let root = self.root.as_deref()?;
        if name.contains([':', '\\'])
            || Path::new(name).components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            })
        {
            return None;
        }
        let allowed = |path: &Path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| extensions.iter().any(|s| s.eq_ignore_ascii_case(ext)))
        };
        if !allowed(Path::new(name)) {
            return None;
        }
        let Ok(path) = canonicalize(&root.join(name)) else {
            self.track_missing(ResourceRequest {
                target: name,
                referrer: None,
            });
            return None;
        };
        if !path.starts_with(root) || !allowed(&path) {
            return None;
        }
        self.track(path.clone());
        if let Some(i) = self.names.get(&posixify_path(path.to_str()?)) {
            let text = &self.buffers[*i].1;
            return (text.len() <= ASSET_LIMIT).then(|| text.clone());
        }
        read_asset(&path)
    }

    fn track(&self, path: PathBuf) {
        let stamp = crate::files::Stamp::read(&path);
        self.dependencies.lock().unwrap().insert(path, stamp);
    }

    // A missing file has no canonical name. Watch for creation only when
    // the existing parent resolves inside the same jail as FileResources.
    fn track_missing(&self, request: ResourceRequest<'_>) -> Option<()> {
        let root = self.root.as_ref()?;
        let parent = request
            .referrer
            .and_then(|name| Path::new(name).parent())
            .unwrap_or(root);
        let path = root.join(parent).join(request.target);
        let dir = canonicalize(path.parent()?).ok()?;
        if dir.starts_with(root) {
            self.dependencies
                .lock()
                .unwrap()
                .insert(dir.join(path.file_name()?), crate::files::Stamp::Missing);
        }
        Some(())
    }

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
                        dependencies: Default::default(),
                        document: None,
                        root: None,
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
                dependencies: Default::default(),
                document: doc.map(Path::to_owned),
                root: Some(root.to_owned()),
                files: Some(files),
                images,
                base,
                buffers,
                names,
            }),
        ))
    }
}

impl Local {
    fn catalog_resource(
        &self,
        request: ResourceRequest<'_>,
        family: &str,
    ) -> Option<BinaryResource> {
        let catalog = self.images.antora.as_ref()?;
        let source = Path::new(request.referrer?);
        let path = catalog.resolve(source, request.target, family)?;
        let item = catalog.items.get(path)?;
        if !matches!(
            (family, item.family.as_str()),
            ("image", "image") | ("page", "page" | "partial" | "example")
        ) {
            return None;
        }
        let root = &catalog.components[item.component].root;
        let real = canonicalize(path).ok()?;
        if real != *path || !real.starts_with(root) {
            return None;
        }
        self.track(real.clone());
        let bytes = if family == "page"
            && let Some((_, text)) = self.buffers.iter().find(|(p, _)| p == path)
        {
            text.as_bytes().to_vec()
        } else {
            std::fs::read(&real).ok()?
        };
        Some(BinaryResource {
            name: posixify_path(real.to_str()?),
            bytes,
            content_type: None,
        })
    }
}
impl ResourceProvider for Local {
    fn is_virtual_include(&self, request: ResourceRequest<'_>) -> bool {
        self.images.antora.as_ref().is_some_and(|c| {
            request
                .referrer
                .is_some_and(|p| c.items.contains_key(Path::new(p)))
                && !request.target.contains("://")
        })
    }

    fn document_path(&self, name: &str) -> Option<String> {
        self.files.as_ref()?.document_path(name)
    }

    fn image_override(&self, target: &str, dir: Option<&str>) -> Option<Vec<u8>> {
        if let Some(bytes) = self.images.diagrams.as_ref().and_then(|d| d.image(target)) {
            return Some(bytes);
        }
        if let Some(doc) = &self.document
            && let Some(resource) = self.catalog_resource(
                ResourceRequest {
                    target,
                    referrer: doc.to_str(),
                },
                "image",
            )
        {
            return Some(resource.bytes);
        }
        let path = self
            .images
            .granted_path(self.base.as_deref(), target, dir)?;
        self.track(path.to_owned());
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
        let resource = self
            .files
            .as_ref()
            .ok_or_else(|| {
                ResourceError::new(
                    ResourceErrorKind::AccessDenied,
                    request.target,
                    "unsaved document has no resource directory",
                )
            })?
            .load_binary(request);
        match &resource {
            Ok(file) => self.track(PathBuf::from(&file.name)),
            Err(err) if err.kind == ResourceErrorKind::NotFound => {
                self.track_missing(request);
            }
            _ => {}
        }
        resource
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
        if self.is_virtual_include(request) {
            let resource = self.catalog_resource(request, "page").ok_or_else(|| {
                ResourceError::new(
                    ResourceErrorKind::NotFound,
                    request.target,
                    "Antora resource not found",
                )
            })?;
            let draft = self
                .buffers
                .iter()
                .any(|(path, _)| path == Path::new(&resource.name));
            return resource.prepare_include(if draft { None } else { encoding }, limit);
        }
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
        assert_eq!(a.dependencies.len(), 2);
        assert!(a.dependencies.contains_key(&canonicalize(&leaf).unwrap()));
        assert!(
            a.dependencies
                .contains_key(&canonicalize(&chapter.join("part.adoc")).unwrap())
        );
        assert!(a.body.contains("<strong>Черновик</strong>"), "{}", a.body);
        assert!(a.body.contains("Раздел") && !a.body.contains("На диске"));
        assert_eq!(fs::read_to_string(&leaf).unwrap(), "На диске");
        let a = analyze_file(src, Some(&root), Default::default());
        assert!(a.body.contains("На диске"));
    }

    #[test]
    fn tracks_embedded_images_and_missing_files_only_inside_the_jail() {
        let dir = tempfile::tempdir().unwrap();
        let docs = dir.path().join("docs");
        let images = docs.join("img");
        fs::create_dir_all(&images).unwrap();
        let root = docs.join("book.adoc");
        let pic = images.join("here.png");
        fs::write(&root, "").unwrap();
        fs::write(&pic, b"png").unwrap();
        fs::write(dir.path().join("secret.adoc"), "OUTSIDE").unwrap();
        let a = analyze_file(
            "= Book\n:imagesdir: img\n\nimage::here.png[]\n\nimage::next.png[]\n\ninclude::chapter.adoc[]\n\ninclude::../secret.adoc[]\n\ninclude::https://example.invalid/part.adoc[]",
            Some(&root),
            Default::default(),
        );
        assert!(!a.body.contains("OUTSIDE"));
        let docs = canonicalize(&docs).unwrap();
        assert_eq!(
            a.dependencies,
            Dependencies::from([
                (docs.join("img/here.png"), crate::files::Stamp::read(&pic)),
                (docs.join("img/next.png"), crate::files::Stamp::Missing),
                (docs.join("chapter.adoc"), crate::files::Stamp::Missing),
                // The core recovers ../ under the jail before asking the provider.
                (docs.join("secret.adoc"), crate::files::Stamp::Missing)
            ])
        );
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
        assert!(
            local
                .dependencies
                .lock()
                .unwrap()
                .contains_key(&canonicalize(&path).unwrap())
        );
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
