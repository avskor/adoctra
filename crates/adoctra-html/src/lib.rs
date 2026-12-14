//! HTML5 backend.

use adoctra_core::ast::{Attribution, Block, BlockKind, Inline};
use adoctra_core::segments::Out;
use adoctra_core::{
    Backend, ConversionStart, DocinfoLocation, Document, ResourceProvider, ResourceRequest, Result,
};
use std::fmt;
use std::sync::Arc;

mod highlight;
mod math;
mod rouge;

thread_local! {
    /// Ruby's `@xml_mode` of the converter converting on this thread: the
    /// `htmlsyntax` header attribute is `xml` (the `xhtml`/`xhtml5`
    /// backends). Set for the duration of one render by [`XmlMode::enter`].
    static XML_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Scoped [`XML_MODE`], restored on drop (a render inside a render, like a
/// nested converter, keeps its caller's mode afterwards).
struct XmlMode(bool);

impl XmlMode {
    fn enter(xml: bool) -> Self {
        XmlMode(XML_MODE.with(|mode| mode.replace(xml)))
    }
}

impl Drop for XmlMode {
    fn drop(&mut self) {
        XML_MODE.with(|mode| mode.set(self.0));
    }
}

/// Ruby's `@void_element_slash`: `/` closing void elements in XML syntax.
fn slash() -> &'static str {
    if XML_MODE.with(|mode| mode.get()) {
        "/"
    } else {
        ""
    }
}

/// Ruby's `append_boolean_attribute`: ` name="name"` in XML syntax, else
/// ` name`.
fn boolean_attr(name: &str) -> String {
    if XML_MODE.with(|mode| mode.get()) {
        format!(" {name}=\"{name}\"")
    } else {
        format!(" {name}")
    }
}

/// adoctra's reference stylesheet — a modern, self-contained theme (custom
/// properties, `color-mix()`, SVG-mask icons). [`HtmlBackend::convert`] inlines
/// it into the document `<head>` so output is styled out of the box; consumers
/// that want their own styling can ignore it and read the semantic markup.
pub const STYLESHEET: &str = include_str!("../assets/adoctra.css");

/// The HTML5 converter. [`HtmlBackend::new`] writes a standalone document
/// like Ruby's `convert_document` (head metadata, a header with the title,
/// author/revision details and an automatic TOC, the content, footnotes and a
/// footer); [`HtmlBackend::embedded`] writes only the body content, like
/// Ruby's `convert_embedded` (`-s`). With [`HtmlBackend::with_resources`] a
/// standalone document can read a custom stylesheet and docinfo files.
#[derive(Clone, Default)]
pub struct HtmlBackend {
    math: Option<MathRenderer>,
    embedded: bool,
    resources: Option<Resources>,
    positions: Option<Arc<PositionMap>>,
}

/// Maps a block's source range to the `data-source-start`/`-end` values an
/// HTML element carries, or `None` to leave the element unmarked
/// ([`HtmlBackend::with_source_positions`]).
pub type PositionMap = dyn Fn(adoctra_core::Span) -> Option<(usize, usize)> + Send + Sync;

#[derive(Clone)]
struct Resources {
    provider: Arc<dyn ResourceProvider>,
    referrer: Option<String>,
}

impl fmt::Debug for HtmlBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlBackend")
            .field("embedded", &self.embedded)
            .field("resources", &self.resources.as_ref().map(|r| &r.referrer))
            .field("positions", &self.positions.is_some())
            .finish()
    }
}

/// A converted document and the warnings Ruby's converter would log (an
/// unreadable stylesheet).
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub html: String,
    pub warnings: Vec<String>,
    /// The syntax highlighter's stylesheet the CLI writes into `stylesdir`
    /// with `linkcss` and `copycss` (Ruby's `write_stylesheet`): a file name
    /// and its contents.
    pub highlighter_stylesheet: Option<(String, &'static str)>,
}

/// Converts a STEM expression (syntax, source, display mode) to trusted HTML.
pub type MathRenderer = fn(adoctra_core::StemStyle, &str, bool) -> String;

impl HtmlBackend {
    /// Use a host-supplied renderer for inline and display math.
    pub fn with_math_renderer(mut self, renderer: MathRenderer) -> Self {
        self.math = Some(renderer);
        self
    }

    /// A standalone document.
    pub fn new() -> Self {
        Self::default()
    }

    /// Embedded output: the title (unless `notitle`), an automatic TOC, the
    /// content and the footnotes, without the document shell, header details
    /// or footer.
    pub fn embedded() -> Self {
        Self {
            embedded: true,
            ..Self::default()
        }
    }

    /// Mark each block's first element with its source range, for a preview
    /// that scrolls with an editor: `data-source-start` and `data-source-end`
    /// hold what `map` returns for the block's span (the host chooses the
    /// unit, e.g. UTF-16 offsets, and leaves out other sources with `None`).
    /// The embedded document title and individual list items also carry positions.
    /// A titled block is marked on its title element; a passthrough block
    /// and a block without an element of its own are not marked. This is an
    /// adoctra option: Ruby's `sourcemap` does not change its HTML.
    pub fn with_source_positions(
        mut self,
        map: impl Fn(adoctra_core::Span) -> Option<(usize, usize)> + Send + Sync + 'static,
    ) -> Self {
        self.positions = Some(Arc::new(map));
        self
    }

    /// Read a custom `stylesheet` and docinfo files through `provider`,
    /// relative to `referrer` (the primary document's canonical name), like
    /// Ruby's `read_contents`/`read_asset` from the document's directory.
    pub fn with_resources(
        mut self,
        provider: Arc<dyn ResourceProvider>,
        referrer: Option<String>,
    ) -> Self {
        self.resources = Some(Resources { provider, referrer });
        self
    }

    /// The hook to parse with ([`adoctra_core::parse_resource_with_start`]):
    /// it reads a standalone document's custom stylesheet where Ruby's
    /// converter builds the head, before the body's images are read. Render
    /// with [`HtmlBackend::render_with_start`] to use what it read.
    pub fn start(&self) -> HtmlStart {
        HtmlStart {
            embedded: self.embedded,
            resources: self.resources.clone(),
            stylesheet: None,
            rouge: false,
            rouge_state: std::rc::Rc::default(),
            base_dir: None,
        }
    }

    /// Convert and report the warnings.
    pub fn render(&self, doc: &Document) -> Output {
        self.render_prepared(doc, None, &Default::default())
    }

    /// Convert a document parsed with this backend's [`HtmlBackend::start`]:
    /// the stylesheet it read is used (not read again) and its warnings are
    /// already parse diagnostics.
    pub fn render_with_start(&self, doc: &Document, start: &HtmlStart) -> Output {
        self.render_prepared(doc, start.stylesheet.as_ref(), &start.rouge_state)
    }

    fn render_prepared(
        &self,
        doc: &Document,
        stylesheet: Option<&Option<String>>,
        rouge_state: &std::cell::RefCell<rouge::RougeState>,
    ) -> Output {
        // The syntax Ruby's converter was created with (Document#
        // create_converter at the last backend assignment).
        let _xml = XmlMode::enter(doc.htmlsyntax == Some("xml"));
        let _math = math::Scope::enter(self.math);
        let cx = Cx {
            doc,
            outline: &doc.blocks,
            header: &doc.attributes,
            book: doc.attributes.get("doctype") == Some("book"),
            highlighter: highlight::Highlighter::of(&doc.attributes),
            source_listing: std::cell::Cell::new(false),
            rouge: rouge_state,
            positions: self.positions.as_deref(),
        };
        let mut out = String::new();
        let mut warnings = Vec::new();
        if doc.attributes.get("doctype") == Some("inline") {
            render_inline_doctype(&cx, &mut warnings, &mut out);
        } else if self.embedded {
            render_content(&cx, true, &mut out);
            render_footnotes(&doc.footnotes, &doc.attributes, "", &mut out);
        } else {
            let resources = self.resources.as_ref();
            render_document(&cx, resources, stylesheet, &mut warnings, &mut out);
        }
        if let (true, Some(warning)) = (
            cx.source_listing.get(),
            cx.highlighter.and_then(|h| h.unavailable_warning()),
        ) {
            warnings.insert(0, warning.to_owned());
        }
        Output {
            html: out,
            warnings,
            highlighter_stylesheet: rouge::stylesheet_file(rouge_state),
        }
    }
}

impl Backend for HtmlBackend {
    fn name(&self) -> &'static str {
        "html"
    }

    fn extension(&self) -> &'static str {
        "html"
    }

    fn convert(&self, doc: &Document) -> Result<Vec<u8>> {
        Ok(self.render(doc).html.into_bytes())
    }
}

/// Ruby's `convert_document`. The head, body classes and header read the
/// header attributes, the footer the attributes after conversion. adoctra
/// uses semantic `<header>`/`<main>`/`<footer>` elements for Ruby's
/// `#header`/`#content`/`#footer` divs and always inlines its stylesheet.
/// Date attributes are not modeled, so the last-update line needs an
/// explicit `docdatetime`.
fn render_document(
    cx: &Cx,
    resources: Option<&Resources>,
    prepared: Option<&Option<String>>,
    warnings: &mut Vec<String>,
    out: &mut String,
) {
    let doc = cx.doc;
    let attributes = &doc.attributes;
    let content =
        |key: &str| attribute_html(attributes, key).map(|value| value.replace('"', "&quot;"));
    let lang = match attributes.get("nolang") {
        Some(_) => String::new(),
        None => format!(
            " lang=\"{}\"",
            content("lang").unwrap_or_else(|| "en".into())
        ),
    };
    let s = slash();
    let xmlns = if s.is_empty() {
        ""
    } else {
        " xmlns=\"http://www.w3.org/1999/xhtml\""
    };
    out.push_str(&format!(
        "<!DOCTYPE html>\n<html{xmlns}{lang}>\n<head>\n<meta charset=\"{}\"{s}>\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\"{s}>\n\
         <meta name=\"generator\" content=\"adoctra {}\"{s}>\n",
        content("encoding").unwrap_or_else(|| "UTF-8".into()),
        env!("CARGO_PKG_VERSION"),
    ));
    for (name, key) in [
        ("application-name", "app-name"),
        ("description", "description"),
        ("keywords", "keywords"),
    ] {
        if let Some(value) = content(key) {
            out.push_str(&format!("<meta name=\"{name}\" content=\"{value}\"{s}>\n"));
        }
    }
    if let Some(parts) = doc.authors_line() {
        let mut authors = String::new();
        render_parts(&parts, &mut authors);
        if authors.contains('<') {
            authors = strip_tags(&authors);
        }
        out.push_str(&format!(
            "<meta name=\"author\" content=\"{}\"{s}>\n",
            authors.replace('"', "&quot;")
        ));
    }
    if let Some(value) = content("copyright") {
        out.push_str(&format!(
            "<meta name=\"copyright\" content=\"{value}\"{s}>\n"
        ));
    }
    if let Some(href) = content("favicon") {
        // Ruby's icon type from the extension (`Helpers.extname`).
        let (href, kind) = match href.as_str() {
            "" => ("favicon.ico".to_owned(), "image/x-icon".to_owned()),
            _ => {
                let basename = href.rsplit('/').next().unwrap_or_default();
                let kind = match basename.rfind('.').map(|dot| &basename[dot..]) {
                    Some(".ico") | None => "image/x-icon".to_owned(),
                    Some(ext) => format!("image/{}", &ext[1..]),
                };
                (href, kind)
            }
        };
        out.push_str(&format!(
            "<link rel=\"icon\" type=\"{kind}\" href=\"{href}\"{s}>\n"
        ));
    }
    out.push_str(&format!("<title>{}</title>\n", document_title(doc)));
    stylesheet(
        attributes,
        resources,
        doc.base_dir.as_deref(),
        prepared,
        warnings,
        out,
    );
    icon_font(attributes, out);
    if let Some(highlighter) = cx.highlighter {
        highlighter.head(&doc.final_attributes, attributes, out);
    }
    // Ruby fills the highlighter's head docinfo in after the body.
    let highlighter_head_at = out.len();
    docinfo(
        attributes,
        DocinfoLocation::Head,
        resources,
        doc.base_dir.as_deref(),
        warnings,
        out,
    );
    out.push_str("</head>\n");

    let sectioned = cx.has_sections();
    let auto_toc = sectioned
        && attributes.get("toc").is_some()
        && attributes.get("toc-placement") == Some("auto");
    let title = doc.blocks.first().filter(|_| doc.has_title);
    let mut classes = vec![match &doc.manpage {
        Some(_) => "manpage",
        None => attributes.get("doctype").unwrap_or("article"),
    }
    .to_owned()];
    if let (true, Some(class)) = (auto_toc, attributes.get("toc-class")) {
        classes.push(class.to_owned());
        classes.push(format!(
            "toc-{}",
            attributes.get("toc-position").unwrap_or("header")
        ));
    }
    // The document role is its `role` attribute (Ruby's `node.role`).
    if let Some(role) = attributes.get("role").filter(|role| !role.is_empty()) {
        classes.push(role.to_owned());
    }
    let id = title.map_or_else(String::new, |block| id_attr(&block.id));
    out.push_str(&format!(
        "<body{id} class=\"{}\">\n",
        attr_value(&classes.join(" "))
    ));
    docinfo(
        attributes,
        DocinfoLocation::Header,
        resources,
        doc.base_dir.as_deref(),
        warnings,
        out,
    );
    let max_width = attributes
        .get("max-width")
        .filter(|value| !value.is_empty())
        .map_or_else(String::new, |_| {
            format!(
                " style=\"max-width: {};\"",
                content("max-width").unwrap_or_default()
            )
        });
    let toc = |out: &mut String| {
        if auto_toc {
            let class = attributes.get("toc-class").unwrap_or("toc");
            render_toc(cx, attributes, class, None, None, doc.toc.as_ref(), out);
        }
    };
    if attributes.get("noheader").is_none() {
        out.push_str(&format!("<header id=\"header\"{max_width}>\n"));
        if doc.manpage.is_some() {
            render_manpage_title(doc, false, out);
            toc(out);
            render_manname_section(doc, out);
        } else {
            if let Some(BlockKind::Heading { inlines, .. }) = title.map(|block| &block.kind) {
                if attributes.get("notitle").is_none() {
                    out.push_str("<h1>");
                    render_inlines(inlines, out);
                    out.push_str("</h1>\n");
                }
            }
            // Like Ruby (`if node.header?`), the details need a document
            // title; host or body author/revision attributes alone show none.
            if doc.has_title {
                render_details(doc, out);
            }
            toc(out);
        }
        out.push_str("</header>\n");
    }
    out.push_str(&format!("<main id=\"content\"{max_width}>\n"));
    render_content(cx, false, out);
    out.push_str("</main>\n");
    render_footnotes(&doc.footnotes, attributes, &max_width, out);
    if attributes.get("nofooter").is_none() {
        render_footer(&doc.final_attributes, &max_width, out);
    }
    // Like Ruby, the highlighter scripts, the MathJax setup and the footer
    // docinfo end the body.
    if let Some(highlighter) = cx.highlighter {
        highlighter.footer(&doc.final_attributes, attributes, out);
    }
    if math::renderer().is_none() {
        math::configuration(&doc.final_attributes, attributes, out);
    }
    docinfo(
        &doc.final_attributes,
        DocinfoLocation::Footer,
        resources,
        doc.base_dir.as_deref(),
        warnings,
        out,
    );
    out.push_str("</body>\n</html>\n");
    let linkcss = attributes.get("linkcss").is_some();
    if let Some(head) = rouge::head(cx.rouge, linkcss, &doc.final_attributes) {
        out.insert_str(highlighter_head_at, &head);
    }
}

/// Ruby's stylesheet branch: the default stylesheet (`stylesheet` empty or
/// `DEFAULT`, adoctra.css) is linked under `stylesdir` with `linkcss`, else
/// inlined, after a `webfonts` link; a custom one is linked, or read through
/// the resources and inlined (an unreadable one warns and leaves the style
/// empty). Without `stylesheet` there is none. adoctra's theme uses system
/// fonts, so an empty `webfonts` (Ruby's default families) links nothing.
fn stylesheet(
    attributes: &adoctra_core::Attributes,
    resources: Option<&Resources>,
    base_dir: Option<&str>,
    prepared: Option<&Option<String>>,
    warnings: &mut Vec<String>,
    out: &mut String,
) {
    let linkcss = attributes.get("linkcss").is_some();
    let stylesdir = attributes.get("stylesdir");
    match attributes.get("stylesheet") {
        Some("" | "DEFAULT") => {
            if let Some(families) = attributes.get("webfonts").filter(|f| !f.is_empty()) {
                let scheme = attributes.get("asset-uri-scheme").unwrap_or("https");
                let colon = if scheme.is_empty() { "" } else { ":" };
                out.push_str(&format!(
                    "<link rel=\"stylesheet\" href=\"{}\"{}>\n",
                    attr_value(&format!(
                        "{scheme}{colon}//fonts.googleapis.com/css?family={families}"
                    )),
                    slash()
                ));
            }
            if linkcss {
                let href = adoctra_core::normalize_web_path(
                    DEFAULT_STYLESHEET_NAME,
                    Some(stylesdir.unwrap_or("")),
                    false,
                );
                out.push_str(&format!(
                    "<link rel=\"stylesheet\" href=\"{}\"{}>\n",
                    attr_value(&href),
                    slash()
                ));
            } else {
                out.push_str("<style>\n");
                out.push_str(STYLESHEET);
                out.push_str("</style>\n");
            }
        }
        Some(sheet) if linkcss => {
            let href = adoctra_core::normalize_web_path(sheet, Some(stylesdir.unwrap_or("")), true);
            out.push_str(&format!(
                "<link rel=\"stylesheet\" href=\"{}\"{}>\n",
                attr_value(&href),
                slash()
            ));
        }
        Some(sheet) => {
            let contents = match prepared {
                Some(contents) => contents.clone(),
                None => {
                    read_stylesheet(sheet, stylesdir, attributes, resources, base_dir, warnings)
                }
            };
            out.push_str(&format!(
                "<style>\n{}\n</style>\n",
                contents.unwrap_or_default()
            ));
        }
        None => {}
    }
}

/// A custom stylesheet the head reads (not adoctra's own, not linked).
fn read_sheet(attributes: &adoctra_core::Attributes) -> Option<&str> {
    match attributes.get("stylesheet") {
        Some("" | "DEFAULT") | None => None,
        Some(_) if attributes.get("linkcss").is_some() => None,
        sheet => sheet,
    }
}

/// [`HtmlBackend::start`]'s hook: Ruby's head reads a custom stylesheet
/// before the body converts, so a URI read (and the URI cache it may enable)
/// and its warning come before the body's images.
#[derive(Clone)]
pub struct HtmlStart {
    embedded: bool,
    resources: Option<Resources>,
    /// The contents read at the start (`Some(None)`: unreadable).
    stylesheet: Option<Option<String>>,
    /// Whether the header chose rouge: it highlights listings with custom
    /// `subs` while core converts them.
    rouge: bool,
    /// The rouge adapter's state, shared with the render.
    rouge_state: std::rc::Rc<std::cell::RefCell<rouge::RougeState>>,
    /// Ruby's base directory of the document, from core before `start`.
    base_dir: Option<String>,
}

impl fmt::Debug for HtmlStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HtmlStart")
            .field("embedded", &self.embedded)
            .field("stylesheet", &self.stylesheet)
            .finish()
    }
}

impl ConversionStart for HtmlStart {
    fn highlight(
        &mut self,
        request: &adoctra_core::HighlightRequest<'_>,
    ) -> Option<adoctra_core::Highlighted> {
        if !self.rouge {
            return None;
        }
        Some(rouge::highlight_request(request, &self.rouge_state))
    }

    fn base_dir(&mut self, dir: Option<&str>) {
        self.base_dir = dir.map(str::to_owned);
    }

    fn start(&mut self, attributes: &adoctra_core::Attributes) -> Vec<String> {
        // Ruby's syntax highlighter is the header's.
        self.rouge = highlight::Highlighter::of(attributes) == Some(highlight::Highlighter::Rouge);
        let mut warnings = Vec::new();
        if let Some(sheet) = read_sheet(attributes).filter(|_| !self.embedded) {
            let stylesdir = attributes.get("stylesdir");
            self.stylesheet = Some(read_stylesheet(
                sheet,
                stylesdir,
                attributes,
                self.resources.as_ref(),
                self.base_dir.as_deref(),
                &mut warnings,
            ));
        }
        warnings
    }
}

/// The name adoctra's stylesheet is linked and copied under (Ruby's
/// `DEFAULT_STYLESHEET_NAME` for its own theme).
pub const DEFAULT_STYLESHEET_NAME: &str = "adoctra.css";

/// Ruby's `read_contents` of a custom stylesheet under `stylesdir`: URIs are
/// read only with `allow-uri-read`; paths go through the resources.
/// Enable the provider's URI cache before a permitted read when requested.
fn read_stylesheet(
    sheet: &str,
    stylesdir: Option<&str>,
    attributes: &adoctra_core::Attributes,
    resources: Option<&Resources>,
    base_dir: Option<&str>,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let uri = |value: &str| {
        value.split_once("://").is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && scheme.chars().next().unwrap().is_ascii_alphabetic()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        })
    };
    if uri(sheet) || stylesdir.is_some_and(uri) {
        let target = adoctra_core::normalize_web_path(sheet, stylesdir, true);
        if attributes.get("allow-uri-read").is_none() {
            warnings.push(format!(
                "cannot retrieve contents of stylesheet at URI: {target} (allow-uri-read attribute not enabled)"
            ));
            return None;
        }
        // The host's provider reads URIs (the CLI fetches them).
        let loaded = resources.and_then(|resources| {
            if attributes.get("cache-uri").is_some() {
                resources.provider.enable_uri_cache();
            }
            resources
                .provider
                .load(ResourceRequest {
                    target: &target,
                    referrer: resources.referrer.as_deref(),
                })
                .ok()
        });
        if loaded.is_none() {
            warnings.push(format!(
                "could not retrieve contents of stylesheet at URI: {target}"
            ));
        }
        return loaded.map(|resource| resource.text);
    }
    // Ruby's `normalize_system_path(sheet, stylesdir)` from the document's
    // base directory; without one, under the document's directory.
    let referrer_dir = resources
        .and_then(|resources| resources.referrer.as_deref().map(|name| (resources, name)))
        .and_then(|(resources, name)| resources.provider.document_path(name))
        .and_then(|path| path.rsplit_once('/').map(|(dir, _)| dir.to_owned()))
        .map(|dir| if dir.is_empty() { "/".to_owned() } else { dir });
    let resolved = adoctra_core::asset_path(
        sheet,
        stylesdir,
        base_dir,
        referrer_dir.as_deref(),
        adoctra_core::SafeMode::of(attributes),
        "stylesheet",
    );
    warnings.extend(resolved.warnings);
    let loaded = resources.and_then(|resources| {
        resources
            .provider
            .load(ResourceRequest {
                target: &resolved.request,
                referrer: resources.referrer.as_deref(),
            })
            .ok()
    });
    match loaded {
        Some(resource) => Some(resource.text),
        None => {
            // Ruby names the system path: under the base directory, else
            // under the document's directory.
            let path = match base_dir {
                Some(_) => resolved.path,
                None => {
                    let path = resolved
                        .path
                        .split('/')
                        .filter(|segment| *segment != ".")
                        .collect::<Vec<_>>()
                        .join("/");
                    match attributes
                        .get("docdir")
                        .filter(|_| !adoctra_core::is_root_path(&path))
                    {
                        Some(docdir) => format!("{}/{path}", docdir.trim_end_matches('/')),
                        None => path,
                    }
                }
            };
            let docfile = attributes.get("docfile").unwrap_or("<stdin>");
            warnings.push(format!(
                "{docfile}: stylesheet does not exist or cannot be read: {path}"
            ));
            None
        }
    }
}

/// Docinfo content at `location` (Ruby's `node.docinfo`), when the host
/// gave resources to read it from.
fn docinfo(
    attributes: &adoctra_core::Attributes,
    location: DocinfoLocation,
    resources: Option<&Resources>,
    base_dir: Option<&str>,
    warnings: &mut Vec<String>,
    out: &mut String,
) {
    // Secure mode reads no docinfo.
    let Some(resources) = resources
        .filter(|_| adoctra_core::SafeMode::of(attributes) < adoctra_core::SafeMode::Secure)
    else {
        return;
    };
    let suffix = attributes.get("outfilesuffix").unwrap_or(".html");
    let parts = adoctra_core::docinfo(
        attributes,
        location,
        suffix,
        resources.provider.as_ref(),
        resources.referrer.as_deref(),
        base_dir,
        warnings,
    );
    if !parts.is_empty() {
        render_parts(&parts, out);
        out.push('\n');
    }
}

/// Ruby's `doctitle sanitize: true, use_fallback: true` for `<title>`: the
/// `title` attribute, the document title, the first section's title or
/// `untitled-label`, without tags and with spaces squeezed.
fn document_title(doc: &Document) -> String {
    let mut title = String::new();
    if let Some(value) = attribute_html(&doc.attributes, "title") {
        title = value;
    } else if let Some(inlines) = doc.blocks.iter().find_map(|block| match &block.kind {
        BlockKind::Heading { inlines, .. } if doc.has_title => Some(inlines),
        BlockKind::Section { blocks, .. } => match blocks.first().map(|b| &b.kind) {
            Some(BlockKind::Heading { inlines, .. }) => Some(inlines),
            _ => None,
        },
        _ => None,
    }) {
        render_inlines(inlines, &mut title);
    } else if let Some(value) = attribute_html(&doc.attributes, "untitled-label") {
        title = value;
    }
    if !title.contains('<') {
        return title;
    }
    let mut squeezed = String::new();
    for ch in strip_tags(&title).chars() {
        if !(ch == ' ' && squeezed.ends_with(' ')) {
            squeezed.push(ch);
        }
    }
    squeezed.trim().to_owned()
}

/// Remove XML tags (Ruby's `XmlSanitizeRx`, `<[^>]+>`).
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        match rest[start + 1..].find('>') {
            Some(len) if len > 0 => {
                out.push_str(&rest[..start]);
                rest = &rest[start + len + 2..];
            }
            _ => {
                out.push_str(&rest[..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The header details of Ruby's `convert_document`: each author (with an
/// email), then the revision number, date and remark.
fn render_details(doc: &Document, out: &mut String) {
    let attributes = &doc.attributes;
    let mut details = Vec::new();
    for (index, author) in doc.authors().iter().enumerate() {
        let n = match index {
            0 => String::new(),
            _ => (index + 1).to_string(),
        };
        let mut name = String::new();
        render_parts(&author.name, &mut name);
        details.push(format!(
            "<span id=\"author{n}\" class=\"author\">{name}</span><br{}>",
            slash()
        ));
        if let Some(email) = &author.email {
            let mut html = String::new();
            render_parts(email, &mut html);
            details.push(format!(
                "<span id=\"email{n}\" class=\"email\">{html}</span><br{}>",
                slash()
            ));
        }
    }
    if let Some(number) = attribute_html(attributes, "revnumber") {
        let label = attribute_html(attributes, "version-label").unwrap_or_default();
        let comma = if attributes.get("revdate").is_some() {
            ","
        } else {
            ""
        };
        details.push(format!(
            "<span id=\"revnumber\">{} {number}{comma}</span>",
            map_text(&label, str::to_lowercase)
        ));
    }
    if let Some(date) = attribute_html(attributes, "revdate") {
        details.push(format!("<span id=\"revdate\">{date}</span>"));
    }
    if let Some(remark) = attribute_html(attributes, "revremark") {
        details.push(format!(
            "<br{}><span id=\"revremark\">{remark}</span>",
            slash()
        ));
    }
    if !details.is_empty() {
        out.push_str("<div class=\"details\">\n");
        for detail in details {
            out.push_str(&detail);
            out.push('\n');
        }
        out.push_str("</div>\n");
    }
}

/// Ruby's footer: the version and the last update (unless `reproducible`).
fn render_footer(attributes: &adoctra_core::Attributes, max_width: &str, out: &mut String) {
    out.push_str(&format!(
        "<footer id=\"footer\"{max_width}>\n<div id=\"footer-text\">\n"
    ));
    if let Some(number) = attribute_html(attributes, "revnumber") {
        let label = attribute_html(attributes, "version-label").unwrap_or_default();
        out.push_str(&format!("{label} {number}<br{}>\n", slash()));
    }
    if let (Some(label), Some(date), None) = (
        attribute_html(attributes, "last-update-label"),
        attribute_html(attributes, "docdatetime"),
        attributes.get("reproducible"),
    ) {
        out.push_str(&format!("{label} {date}\n"));
    }
    out.push_str("</div>\n</footer>\n");
}

/// The document's blocks. Embedded output also renders the title and an
/// automatic TOC after it, like Ruby's `convert_embedded`; a standalone
/// document has them in its header.
fn render_content(cx: &Cx, embedded: bool, out: &mut String) {
    let doc = cx.doc;
    let attributes = &doc.attributes;
    // Ruby's embedded document puts an automatic TOC after the title. Like
    // its converter, every TOC reads the header attributes except the
    // `toc::[]` macro, which reads them at its position.
    let auto_toc = embedded
        && cx.has_sections()
        && attributes.get("toc").is_some()
        && !matches!(attributes.get("toc-placement"), Some("macro" | "preamble"));
    let title = usize::from(doc.has_title);
    // Ruby's `convert_embedded` hides the title with `notitle` (embedded
    // content's default unless the host sets `showtitle`).
    let show_title = attributes.get("notitle").is_none();
    if embedded && doc.manpage.is_some() && !doc.has_title {
        if show_title {
            render_manpage_title(doc, true, out);
        }
        render_manname_section(doc, out);
    }
    for (i, block) in doc.blocks.iter().enumerate() {
        if i == title && auto_toc {
            render_toc(cx, attributes, "toc", None, None, doc.toc.as_ref(), out);
        }
        match &block.kind {
            BlockKind::Heading { .. } if i == 0 && doc.has_title && !embedded => {}
            BlockKind::Heading { .. } if i == 0 && doc.manpage.is_some() && doc.has_title => {
                if show_title {
                    render_manpage_title(doc, true, out);
                }
                render_manname_section(doc, out);
            }
            BlockKind::Heading { level, inlines } if i == 0 && doc.has_title => {
                if show_title {
                    let at = out.len();
                    render_heading(block, *level, inlines, false, &block.roles, out);
                    mark_element(cx, block.span, out, at);
                }
            }
            // Like Ruby, a partintro renders only as a child of a book part.
            BlockKind::Section { level: 0, blocks } if cx.book => {
                for child in blocks {
                    match &child.kind {
                        BlockKind::Open { blocks } if is_style(child, "partintro") => {
                            adoctra_core::segments::expand_with(
                                child,
                                out,
                                |child, out| render_open(child, blocks, out),
                                |block, out| render_block_part(block, cx, out),
                            )
                        }
                        _ => render_block(child, cx, out),
                    }
                }
            }
            // Ruby excludes an abstract directly in a book (no preamble).
            BlockKind::Open { .. } if cx.book && is_style(block, "abstract") => {}
            // asciidoctor's `<div id="preamble">` (without its `sectionbody`),
            // ending with the TOC when `toc-placement` is `preamble`.
            BlockKind::Preamble { blocks } => {
                out.push_str("<section id=\"preamble\">\n");
                for child in blocks {
                    render_block(child, cx, out);
                }
                if cx.has_sections()
                    && attributes.get("toc").is_some()
                    && attributes.get("toc-placement") == Some("preamble")
                {
                    let class = attributes.get("toc-class").unwrap_or("toc");
                    render_toc(cx, attributes, class, None, None, block.toc.as_deref(), out);
                }
                out.push_str("</section>\n");
            }
            _ => render_block(block, cx, out),
        }
    }
    if doc.blocks.len() == title && auto_toc {
        render_toc(cx, attributes, "toc", None, None, doc.toc.as_ref(), out);
    }
}

/// Ruby's manual page title: Ruby's `doctitle` (the `title` attribute, the
/// document title or the first section's) with ` Manual Page`. Embedded
/// output keeps the document id on it.
fn render_manpage_title(doc: &Document, embedded: bool, out: &mut String) {
    let first_section = first_section_title(doc);
    let title = doc.blocks.first().filter(|_| doc.has_title);
    let (id, class) = title
        .filter(|_| embedded)
        .map_or_else(Default::default, |block| {
            (id_attr(&block.id), class_attr(&[], &block.roles))
        });
    out.push_str(&format!("<h1{id}{class}>"));
    if let Some(value) = attribute_html(&doc.attributes, "title") {
        out.push_str(&value);
        out.push_str(" Manual Page</h1>\n");
        return;
    }
    let inlines = match title.map(|block| &block.kind) {
        Some(BlockKind::Heading { inlines, .. }) => Some(inlines),
        _ => first_section,
    };
    if let Some(inlines) = inlines {
        render_inlines(inlines, out);
    }
    out.push_str(" Manual Page</h1>\n");
}

fn first_section_title(doc: &Document) -> Option<&Vec<Inline>> {
    doc.blocks.iter().find_map(|block| match &block.kind {
        BlockKind::Section { blocks, .. } => match blocks.first().map(|b| &b.kind) {
            Some(BlockKind::Heading { inlines, .. }) => Some(inlines),
            _ => None,
        },
        _ => None,
    })
}

/// The NAME section from the header attributes when it has a purpose
/// (`generate_manname_section`). adoctra renders that section like the
/// others.
fn render_manname_section(doc: &Document, out: &mut String) {
    let first_section = first_section_title(doc);
    let attributes = &doc.attributes;
    let (Some(manpage), Some(_)) = (&doc.manpage, attributes.get("manpurpose")) else {
        return;
    };
    let section = manpage
        .name_section
        .as_ref()
        .filter(|_| manpage.section_title)
        .map(|section| &section.heading.kind);
    let mut name_title = match section {
        Some(BlockKind::Heading { inlines, .. }) => {
            let mut title = String::new();
            render_inlines(inlines, &mut title);
            title
        }
        _ => attribute_html(attributes, "manname-title").unwrap_or("Name".into()),
    };
    // Ruby upcases the label when the first section's converted title is
    // uppercase; adoctra leaves markup and character references alone.
    if let Some(inlines) = first_section {
        let mut converted = String::new();
        render_inlines(inlines, &mut converted);
        if converted == converted.to_uppercase() {
            name_title = upcase_text(&name_title);
        }
    }
    let id = id_attr(&attributes.get("manname-id").map(str::to_owned));
    out.push_str(&format!(
        "<section class=\"sect1\">\n<h2{id}>{name_title}</h2>\n<p>{} - {}</p>\n</section>\n",
        manpage.names.join(", "),
        attribute_html(attributes, "manpurpose").unwrap_or_default(),
    ));
}

/// An attribute value as HTML: its parts, or escaped text.
fn attribute_html(attributes: &adoctra_core::Attributes, key: &str) -> Option<String> {
    let value = attributes.get(key)?;
    let mut out = String::new();
    match attributes.raw_parts(key) {
        Some(parts) => render_parts(parts, &mut out),
        None => out.push_str(&escape_text(value)),
    }
    Some(out)
}

/// Uppercase the text of an HTML fragment outside tags and character
/// references.
fn upcase_text(html: &str) -> String {
    map_text(html, str::to_uppercase)
}

/// Map the text of an HTML fragment outside tags and character references,
/// one character at a time (Ruby's `upcase`/`downcase` of converted text,
/// without touching its markup).
fn map_text(html: &str, map: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(ch) = rest.chars().next() {
        let end = match ch {
            '<' => rest.find('>').map(|end| end + 1),
            '&' => rest
                .find(';')
                .filter(|&end| {
                    rest[1..end]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '#')
                })
                .map(|end| end + 1),
            _ => None,
        };
        match end {
            Some(end) => {
                out.push_str(&rest[..end]);
                rest = &rest[end..];
            }
            None => {
                out.push_str(&map(&rest[..ch.len_utf8()]));
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    out
}

/// What a block needs from its document while rendering.
struct Cx<'a> {
    doc: &'a Document,
    /// The converting document's top-level blocks and header attributes:
    /// the document's, or an AsciiDoc cell's inner document (its TOC lists
    /// its own sections, like Ruby's nested `Document`).
    outline: &'a [Block],
    header: &'a adoctra_core::Attributes,
    book: bool,
    /// The document's client-side syntax highlighter, shared by nested
    /// documents like Ruby's `parent_doc.syntax_highlighter`.
    highlighter: Option<highlight::Highlighter>,
    /// Whether a source listing was converted (an unavailable highlighter
    /// library then warns once).
    source_listing: std::cell::Cell<bool>,
    /// The rouge adapter's state, shared by nested documents.
    rouge: &'a std::cell::RefCell<rouge::RougeState>,
    /// [`HtmlBackend::with_source_positions`].
    positions: Option<&'a PositionMap>,
}

impl Cx<'_> {
    /// Ruby's `Document#sections?`.
    fn has_sections(&self) -> bool {
        self.outline
            .iter()
            .any(|block| matches!(block.kind, BlockKind::Section { .. }))
    }
}

/// A block and its nested blocks, without recursion
/// ([`adoctra_core::segments`]).
fn render_block(block: &Block, cx: &Cx, out: &mut String) {
    adoctra_core::segments::expand(block, out, |block, out| render_block_part(block, cx, out));
}

/// One block, marking its nested blocks, with its source range on its
/// first element when the backend marks positions.
fn render_block_part<'a>(block: &'a Block, cx: &Cx, out: &mut Out<'a, Block>) {
    render_block_markup(block, cx, out);
    // A passthrough's text is the author's markup, not an element of ours.
    if matches!(block.kind, BlockKind::Passthrough { .. }) {
        return;
    }
    if let Some(head) = out.head_mut() {
        mark_element(cx, block.span, head, 0);
    }
}

fn mark_element(cx: &Cx, span: adoctra_core::Span, out: &mut String, at: usize) {
    let Some((start, end)) = cx.positions.and_then(|map| map(span)) else {
        return;
    };
    let head = &out[at..];
    let mut chars = head.char_indices();
    if !matches!(chars.next(), Some((_, '<')))
        || !matches!(chars.next(), Some((_, c)) if c.is_ascii_alphabetic())
    {
        return;
    }
    let name_end = head
        .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .unwrap_or(head.len());
    out.insert_str(
        at + name_end,
        &format!(" data-source-start=\"{start}\" data-source-end=\"{end}\""),
    );
}

fn render_block_markup<'a>(block: &'a Block, cx: &Cx, out: &mut Out<'a, Block>) {
    // A block's anchor (an explicit `[[id]]`/`[#id]` or a section's auto-generated
    // id) renders as an `id` attribute on the block's element; `None` → none.
    // `[.role]` shorthand roles render as a `class` (appended to any base class
    // such as a listing's); asciidoctor puts both on a wrapping `<div>`, but
    // adoctra emits no wrapper, so they go on the inner element (as the id
    // already does).
    let id = id_attr(&block.id);
    match &block.kind {
        BlockKind::Heading { level, inlines } => {
            render_heading(block, *level, inlines, true, &block.roles, out)
        }
        BlockKind::Paragraph { inlines } => {
            let class = class_attr(&[], &block.roles);
            render_title(&block.title, &caption_html(block), out);
            out.push_str(&format!("<p{id}{class}>"));
            render_inlines(inlines, out);
            out.push_str("</p>\n");
        }
        BlockKind::Listing {
            text,
            callouts,
            inlines,
            blank_edges,
        } => {
            render_title(&block.title, &caption_html(block), out);
            // A `[source]`-style listing renders as asciidoctor's highlight form:
            // `<pre class="highlight"><code class="language-LANG" data-lang="LANG">`,
            // with the language taken from the `language` attribute that core
            // folded out of `[source,LANG]`. Without `source` it stays a plain
            // listing. asciidoctor hangs roles/id on a wrapping `<div>`; adoctra
            // has no wrapper, so they go on the `<pre>` (roles appended to the base
            // class), as elsewhere.
            if let (Some("source"), Some(highlight::Highlighter::Rouge)) =
                (block.attrs.style.as_deref(), cx.highlighter)
            {
                // Rouge highlights the source when the listing keeps its
                // default substitutions (`highlight` replaces
                // `specialcharacters`). Custom `subs` keep their result: core
                // highlighted it through `HtmlStart` when they keep
                // `specialcharacters` and the document was parsed with it.
                match inlines {
                    None => rouge::listing(
                        block,
                        text,
                        *blank_edges,
                        callouts,
                        nowrap(block),
                        cx.rouge,
                        out,
                    ),
                    Some(_) => rouge::listing_with(block, nowrap(block), cx.rouge, out, |out| {
                        render_verbatim(text, callouts, inlines, out)
                    }),
                }
            } else if let (Some("source"), Some(highlighter)) =
                (block.attrs.style.as_deref(), cx.highlighter)
            {
                cx.source_listing.set(true);
                let close = highlighter.open(block, nowrap(block), out);
                render_verbatim(text, callouts, inlines, out);
                out.push_str(close);
            } else if block.attrs.style.as_deref() == Some("source") {
                let class = class_attr(&["highlight", nowrap(block)], &block.roles);
                out.push_str(&format!("<pre{class}{id}>"));
                match block.attrs.named.get("language") {
                    Some(lang) => {
                        let lang = attr_value(lang);
                        out.push_str(&format!(
                            "<code class=\"language-{lang}\" data-lang=\"{lang}\">"
                        ));
                    }
                    None => out.push_str("<code>"),
                }
                render_verbatim(text, callouts, inlines, out);
                out.push_str("</code></pre>\n");
            } else {
                let class = class_attr(&["listing", nowrap(block)], &block.roles);
                out.push_str(&format!("<pre{class}{id}>"));
                render_verbatim(text, callouts, inlines, out);
                out.push_str("</pre>\n");
            }
        }
        BlockKind::Literal {
            text,
            callouts,
            inlines,
        } => {
            // A literal block: verbatim `<pre>`, like a plain listing but with the
            // `literalblock` base class. asciidoctor wraps it in a `<div>`; adoctra
            // hangs the class/id/roles on the `<pre>` itself, as for a listing.
            render_title(&block.title, &caption_html(block), out);
            let class = class_attr(&["literalblock", nowrap(block)], &block.roles);
            out.push_str(&format!("<pre{class}{id}>"));
            render_verbatim(text, callouts, inlines, out);
            out.push_str("</pre>\n");
        }
        BlockKind::CalloutList { items } => {
            // Ruby's `div.colist` without its wrapper: an ordered list whose
            // items explain the callout marks. With `icons` Ruby lays out the
            // number icon beside the text in a table; adoctra keeps the list
            // and the stylesheet lays out the same icon and text columns.
            render_title(&block.title, &caption_html(block), out);
            // Core captured the `icons` mode where the list converts.
            let icons = items.first().and_then(|entry| entry.icons.as_deref());
            let base: &[&str] = if icons.is_some() {
                &["colist", "arabic", "icons"]
            } else {
                &["colist", "arabic"]
            };
            let class = class_attr(base, &block.roles);
            out.push_str(&format!("<ol{id}{class}>\n"));
            for (index, entry) in items.iter().enumerate() {
                let number = index + 1;
                out.push_str("<li>");
                if let Some(icons) = icons {
                    out.push_str("<span class=\"colist-icon\">");
                    if icons == "font" {
                        out.push_str(&format!(
                            "<i class=\"conum\" data-value=\"{number}\"></i><b>{number}</b>"
                        ));
                    } else {
                        out.push_str(&format!(
                            "<img src=\"{}\" alt=\"{number}\"{}>",
                            attr_value(&entry.src),
                            slash()
                        ));
                    }
                    out.push_str("</span><div>");
                }
                render_inlines(&entry.item.inlines, out);
                for child in &entry.item.blocks {
                    out.push('\n');
                    out.node(child);
                }
                if icons.is_some() {
                    out.push_str("</div>");
                }
                out.push_str("</li>\n");
            }
            out.push_str("</ol>\n");
        }
        BlockKind::Stem { style, inlines } => {
            let class = class_attr(&["stemblock"], &block.roles);
            out.push_str(&format!("<div{id}{class}>\n"));
            render_title(&block.title, &caption_html(block), out);
            out.push_str("<div class=\"content\">\n");
            let mut equation = String::new();
            render_inlines(inlines, &mut equation);
            math::equation(*style, &equation, out);
            out.push_str("\n</div>\n</div>\n");
        }
        BlockKind::Passthrough { text, inlines } => {
            // Passthrough: the body is emitted *completely raw* — no escaping and
            // no wrapper element at all (asciidoctor's `:pass` context). Unlike
            // every other block, the id/roles are dropped: there is no element to
            // hang them on, matching asciidoctor. Its title is not rendered.
            // Custom substitutions emit their result, still unwrapped.
            match inlines {
                Some(inlines) => render_inlines(inlines, out),
                None => out.push_str(text),
            }
            out.push('\n');
        }
        BlockKind::Image { src, alt, svg, .. } => {
            // A semantic `<figure class="imageblock">` holding the image (inside
            // an `<a class="image">` with `link`) and a trailing `<figcaption>`
            // for the captioned title. asciidoctor nests a `content` div and
            // ends with `<div class="title">`; `float`/`align`/roles are classes
            // as in Ruby's `convert_image` (secure mode: always an `<img>`).
            let named = &block.attrs.named;
            let align = named.get("align").map(|align| format!("text-{align}"));
            let mut base = vec!["imageblock"];
            base.extend(named.get("float").map(String::as_str));
            base.extend(align.as_deref());
            let class = class_attr(&base, &block.roles);
            out.push_str(&format!("<figure{id}{class}>\n"));
            let mut alt_attr = String::new();
            for part in alt {
                match part {
                    adoctra_core::AttributePart::Raw(raw) => {
                        alt_attr.push_str(&raw.replace('"', "&quot;"))
                    }
                    part => alt_attr.push_str(&attr_value(&adoctra_core::attributes::parts_text(
                        std::slice::from_ref(part),
                    ))),
                }
            }
            let mut sized = String::new();
            for key in ["width", "height"] {
                if let Some(value) = named.get(key) {
                    sized.push_str(&format!(" {key}=\"{}\"", attr_value(value)));
                }
            }
            let image = |src: &str| {
                format!(
                    "<img src=\"{}\" alt=\"{alt_attr}\"{sized}{}>",
                    reference_value(src),
                    slash()
                )
            };
            // Ruby's SVG branch of `convert_image` (below secure mode).
            let alt_span = || {
                let mut span = String::from("<span class=\"alt\">");
                render_parts(alt, &mut span);
                span.push_str("</span>");
                span
            };
            let img = match svg {
                Some(adoctra_core::Svg::Inline(Some(contents))) => adoctra_core::inline_svg(
                    contents,
                    named.get("width").map(String::as_str),
                    named.get("height").map(String::as_str),
                ),
                Some(adoctra_core::Svg::Inline(None)) => alt_span(),
                Some(adoctra_core::Svg::Interactive { fallback }) => format!(
                    "<object type=\"image/svg+xml\" data=\"{}\"{sized}>{}</object>",
                    reference_value(src),
                    fallback.as_deref().map_or_else(alt_span, image)
                ),
                None => image(src),
            };
            match named.get("link") {
                Some(link) => out.push_str(&format!(
                    "<a class=\"image\" href=\"{}\"{}>{img}</a>\n",
                    reference_value(link),
                    link_constraints(&block.attrs)
                )),
                None => {
                    out.push_str(&img);
                    out.push('\n');
                }
            }
            if let Some(title) = &block.title {
                out.push_str("<figcaption class=\"title\">");
                if let Some(caption) = caption_html(block) {
                    out.push_str(&caption);
                }
                render_inlines(title, out);
                out.push_str("</figcaption>\n");
            }
            out.push_str("</figure>\n");
        }
        BlockKind::Table(table) => render_table(block, table, cx, out),
        BlockKind::Video {
            src,
            poster,
            embedded,
            ..
        } => {
            // A semantic `<figure class="videoblock">` with the title first as
            // a `<figcaption>` (Ruby's leading title `<div>`), then the player:
            // an `<iframe>` for YouTube/Vimeo, else a `<video>` with Ruby's
            // fallback text. asciidoctor nests a `content` div and adds the
            // obsolete `frameborder="0"`, which the stylesheet replaces.
            let named = &block.attrs.named;
            let option = |name: &str| block.attrs.options.iter().any(|o| o == name);
            let align = named.get("align").map(|align| format!("text-{align}"));
            let mut base = vec!["videoblock"];
            base.extend(named.get("float").map(String::as_str));
            base.extend(align.as_deref());
            let class = class_attr(&base, &block.roles);
            out.push_str(&format!("<figure{id}{class}>\n"));
            render_media_title(&block.title, out);
            let mut size = String::new();
            for key in ["width", "height"] {
                if let Some(value) = named.get(key) {
                    size.push_str(&format!(" {key}=\"{}\"", attr_value(value)));
                }
            }
            if *embedded {
                let fullscreen = if option("nofullscreen") {
                    String::new()
                } else {
                    boolean_attr("allowfullscreen")
                };
                out.push_str(&format!(
                    "<iframe{size} src=\"{}\"{fullscreen}></iframe>\n",
                    reference_value(src)
                ));
            } else {
                out.push_str(&format!("<video src=\"{}\"{size}", reference_value(src)));
                if let Some(poster) = poster {
                    out.push_str(&format!(" poster=\"{}\"", reference_value(poster)));
                }
                for (name, on) in [
                    ("autoplay", option("autoplay")),
                    ("muted", option("muted")),
                    ("controls", !option("nocontrols")),
                    ("loop", option("loop")),
                ] {
                    if on {
                        out.push_str(&boolean_attr(name));
                    }
                }
                if let Some(preload) = named.get("preload").filter(|p| !p.is_empty()) {
                    out.push_str(&format!(" preload=\"{}\"", attr_value(preload)));
                }
                out.push_str(">\nYour browser does not support the video tag.\n</video>\n");
            }
            out.push_str("</figure>\n");
        }
        BlockKind::Audio { src, .. } => {
            // Like a video, without float/align classes (Ruby's `convert_audio`).
            let option = |name: &str| block.attrs.options.iter().any(|o| o == name);
            let class = class_attr(&["audioblock"], &block.roles);
            out.push_str(&format!("<figure{id}{class}>\n"));
            render_media_title(&block.title, out);
            out.push_str(&format!("<audio src=\"{}\"", reference_value(src)));
            for (name, on) in [
                ("autoplay", option("autoplay")),
                ("controls", !option("nocontrols")),
                ("loop", option("loop")),
            ] {
                if on {
                    out.push_str(&boolean_attr(name));
                }
            }
            out.push_str(">\nYour browser does not support the audio tag.\n</audio>\n</figure>\n");
        }
        BlockKind::List {
            ordered,
            items,
            icons,
        } => {
            let tag = if *ordered { "ol" } else { "ul" };
            let option = |name: &str| {
                block.attrs.options.iter().any(|o| o == name)
                    || block.attrs.named.contains_key(&format!("{name}-option"))
            };
            let checklist = !*ordered && option("checklist");
            // Ruby's list class: the style, then roles; a checklist puts
            // `checklist` first (Ruby's wrapper `ulist checklist <style>`). An
            // ordered style other than arabic also sets `type`.
            let style = block.attrs.style.as_deref();
            let classes: Vec<_> = checklist
                .then_some("checklist")
                .into_iter()
                .chain(style)
                .collect();
            let class = class_attr(&classes, &block.roles);
            let mut extra = String::new();
            // Ruby's implicit style from a numbered or lettered marker is a
            // symbol without a `type` keyword.
            let marker_style = items
                .first()
                .and_then(|item| item.marker.as_deref())
                .filter(|marker| !marker.starts_with('.'))
                .map(|marker| match marker {
                    "a." => "loweralpha",
                    "A." => "upperalpha",
                    "i)" => "lowerroman",
                    "I)" => "upperroman",
                    _ => "arabic",
                });
            if *ordered {
                let keyword = match style.filter(|s| Some(*s) != marker_style) {
                    Some("loweralpha") => Some("a"),
                    Some("lowerroman") => Some("i"),
                    Some("upperalpha") => Some("A"),
                    Some("upperroman") => Some("I"),
                    _ => None,
                };
                if let Some(keyword) = keyword {
                    extra.push_str(&format!(" type=\"{keyword}\""));
                }
                if let Some(start) = block.attrs.named.get("start") {
                    extra.push_str(&format!(" start=\"{}\"", attr_value(start)));
                }
                if option("reversed") {
                    extra.push_str(&boolean_attr("reversed"));
                }
            }
            let (checked, unchecked) = if option("interactive") {
                if slash().is_empty() {
                    (
                        "<input type=\"checkbox\" data-item-complete=\"1\" checked> ",
                        "<input type=\"checkbox\" data-item-complete=\"0\"> ",
                    )
                } else {
                    (
                        "<input type=\"checkbox\" data-item-complete=\"1\" checked=\"checked\"/> ",
                        "<input type=\"checkbox\" data-item-complete=\"0\"/> ",
                    )
                }
            } else if icons.as_deref() == Some("font") {
                (
                    "<i class=\"fa fa-check-square-o\"></i> ",
                    "<i class=\"fa fa-square-o\"></i> ",
                )
            } else {
                ("&#10003; ", "&#10063; ")
            };
            render_title(&block.title, &caption_html(block), out);
            out.push_str(&format!("<{tag}{id}{class}{extra}>\n"));
            for item in items {
                let at = out.len();
                out.push_str("<li>");
                mark_element(cx, item.span, out, at);
                match item.checkbox.filter(|_| checklist) {
                    Some(true) => out.push_str(checked),
                    Some(false) => out.push_str(unchecked),
                    None => {}
                }
                render_inlines(&item.inlines, out);
                // Nested blocks (a sublist, or a `+`-attached paragraph/listing)
                // render inside the <li>, after the item's principal text. Each
                // starts on its own line, matching asciidoctor's structure and
                // keeping the principal text from running into the block's text.
                for child in &item.blocks {
                    out.push('\n');
                    out.node(child);
                }
                out.push_str("</li>\n");
            }
            out.push_str(&format!("</{tag}>\n"));
        }
        BlockKind::DescriptionList { items } => render_dlist(block, items, out),
        BlockKind::Admonition {
            kind,
            label,
            blocks,
            icons,
            src,
        } => {
            // A modern, semantic admonition: a single `<aside>` carrying the type
            // (`data-type`) and an accessible label, then the label (or icon) and
            // a content wrapper with the title and the rendered child blocks.
            // No table scaffolding (asciidoctor's): the reference stylesheet lays
            // out the label and content columns like Ruby's. As elsewhere id/roles
            // hang on the `<aside>` itself (roles append to `admonition`). The
            // paragraph/label forms are simple content: their single child
            // paragraph renders as bare text, like Ruby.
            // The label is core's resolved `caption` / `<kind>-caption` value; an
            // unset caption leaves an empty title, as in asciidoctor.
            let class = class_attr(&["admonition"], &block.roles);
            let ty = kind.as_str();
            let mut label_html = String::new();
            render_parts(label, &mut label_html);
            let text = adoctra_core::attributes::parts_text(label);
            let aria = if text.is_empty() {
                String::new()
            } else {
                format!(" aria-label=\"{}\"", escape(&text).replace('"', "&quot;"))
            };
            out.push_str(&format!("<aside{id}{class} data-type=\"{ty}\"{aria}>\n"));
            // Like Ruby's `convert_admonition`, `icons` shows an icon font glyph
            // or an image titled with the label instead of the label text.
            let title = label_html.replace('"', "&quot;");
            let icon = match icons.as_deref() {
                None => label_html,
                Some("font") if src.is_empty() => {
                    format!("<i class=\"fa icon-{ty}\" title=\"{title}\"></i>")
                }
                Some(_) => format!(
                    "<img src=\"{}\" alt=\"{title}\"{}>",
                    attr_value(src),
                    slash()
                ),
            };
            out.push_str(&format!("<p class=\"admonition-title\">{icon}</p>\n"));
            out.push_str("<div class=\"admonition-content\">\n");
            // A `.Title` on the admonition is the block's *own* title (distinct from
            // the `Note`/`Tip`/… label), rendered above the body — matching where
            // asciidoctor places it in the content cell.
            render_title(&block.title, &caption_html(block), out);
            render_body(block, blocks, out);
            out.push_str("</div>\n</aside>\n");
        }
        BlockKind::Example { blocks } if has_option(block, "collapsible") => {
            // Ruby's collapsible example: `<details>` (open with `%open`) whose
            // `<summary>` is the uncaptioned title, else `Details` verbatim.
            let class = class_attr(&[], &block.roles);
            let open = if has_option(block, "open") {
                " open"
            } else {
                ""
            };
            out.push_str(&format!(
                "<details{id}{class}{open}>\n<summary class=\"title\">"
            ));
            match &block.title {
                Some(title) => render_inlines(title, out),
                None => out.push_str("Details"),
            }
            out.push_str("</summary>\n");
            render_body(block, blocks, out);
            out.push_str("</details>\n");
        }
        BlockKind::Example { blocks } => {
            // A parsed container: `<div class="exampleblock">` with the block's
            // id/roles, the title, then the children in `<div class="content">`.
            // Like Ruby's, the example's box is that content wrapper, so the
            // title stays above the box.
            let class = class_attr(&["exampleblock"], &block.roles);
            out.push_str(&format!("<div{class}{id}>\n"));
            render_title(&block.title, &caption_html(block), out);
            out.push_str("<div class=\"content\">\n");
            render_body(block, blocks, out);
            out.push_str("</div>\n</div>\n");
        }
        BlockKind::Sidebar { blocks } => {
            // A parsed container rendered as the semantic HTML5 `<aside>` — a sidebar
            // is tangential content — carrying `sidebarblock` plus the block's
            // id/roles. asciidoctor nests `<div class="sidebarblock"><div
            // class="content">`; adoctra keeps the no-wrapper convention (one
            // element). Without Ruby's wrapper a child block's title is a direct
            // child too, so the sidebar's own `.Title` is the aside's `<header>`
            // (Ruby's `.sidebarblock>.content>.title`).
            let class = class_attr(&["sidebarblock"], &block.roles);
            out.push_str(&format!("<aside{class}{id}>\n"));
            if let Some(inlines) = &block.title {
                out.push_str("<header class=\"title\">");
                if let Some(caption) = caption_html(block) {
                    out.push_str(&caption);
                }
                render_inlines(inlines, out);
                out.push_str("</header>\n");
            }
            render_body(block, blocks, out);
            out.push_str("</aside>\n");
        }
        BlockKind::Quote {
            attribution,
            blocks,
        } => {
            // A modern, semantic quote: a `<figure class="quoteblock">` wrapping a
            // `<blockquote>` of the rendered children and an optional
            // `<figcaption>` attribution. asciidoctor nests
            // `quoteblock`/`blockquote`/`attribution` `<div>`s; adoctra keeps the
            // no-wrapper convention and the HTML5 figure/blockquote/figcaption/cite
            // idiom — id/roles hang on the `<figure>`.
            let class = class_attr(&["quoteblock"], &block.roles);
            out.push_str(&format!("<figure{class}{id}>\n"));
            render_title(&block.title, &caption_html(block), out);
            out.push_str("<blockquote>\n");
            render_body(block, blocks, out);
            out.push_str("</blockquote>\n");
            render_attribution(attribution, out);
            out.push_str("</figure>\n");
        }
        BlockKind::Verse {
            attribution,
            inlines,
        } => {
            // A verse: like a quote, but the body is verbatim — rendered in a
            // `<pre>` so the source line breaks survive — while inline
            // substitutions still apply (the scanned `inlines` render their
            // markup). No newline after `<pre>` (it is whitespace-significant).
            let class = class_attr(&["verseblock"], &block.roles);
            out.push_str(&format!("<figure{class}{id}>\n"));
            render_title(&block.title, &caption_html(block), out);
            out.push_str("<pre class=\"verse\">");
            render_inlines(inlines, out);
            out.push_str("</pre>\n");
            render_attribution(attribution, out);
            out.push_str("</figure>\n");
        }
        BlockKind::Section { level: 0, blocks } => {
            // Like Ruby, a level-0 section (a part) has no wrapper: its `sect0`
            // title (carrying the roles) is followed by its content.
            for child in blocks {
                out.node(child);
            }
        }
        BlockKind::Section { level, blocks } => {
            // A semantic `<section class="sectN">` holding the title and content.
            // asciidoctor uses `<div class="sectN">` plus a `sectionbody` div for
            // level 1; adoctra keeps one element. The section roles (stored on its
            // title) hang on the `<section>`, the id on the heading, as in Ruby.
            let (heading, content) = blocks.split_first().expect("section title");
            let base = format!("sect{level}");
            out.push_str(&format!(
                "<section{}>\n",
                class_attr(&[base.as_str()], &heading.roles)
            ));
            if let BlockKind::Heading { level, inlines } = &heading.kind {
                render_heading(heading, *level, inlines, true, &[], out);
            }
            for child in content {
                out.node(child);
            }
            out.push_str("</section>\n");
        }
        // An inner document's preamble (the document's renders in
        // `render_content`), ending with its TOC when placed there.
        BlockKind::Preamble { blocks } => {
            // asciidoctor's `<div id="preamble">` (without its `sectionbody`).
            out.push_str("<section id=\"preamble\">\n");
            for child in blocks {
                out.node(child);
            }
            if cx.has_sections()
                && cx.header.get("toc").is_some()
                && cx.header.get("toc-placement") == Some("preamble")
            {
                let class = cx.header.get("toc-class").unwrap_or("toc");
                render_toc(cx, cx.header, class, None, None, block.toc.as_deref(), out);
            }
            out.push_str("</section>\n");
        }
        // A partintro outside a book part is excluded (see `convert`).
        BlockKind::Open { .. } if is_style(block, "partintro") => {}
        BlockKind::Open { blocks } if is_style(block, "abstract") => {
            // Ruby renders an abstract as a quote block with an `abstract` class;
            // adoctra uses the same figure/blockquote idiom as quotes.
            let class = class_attr(&["quoteblock", "abstract"], &block.roles);
            out.push_str(&format!("<figure{class}{id}>\n"));
            render_title(&block.title, &caption_html(block), out);
            out.push_str("<blockquote>\n");
            render_body(block, blocks, out);
            out.push_str("</blockquote>\n</figure>\n");
        }
        BlockKind::Open { blocks } => render_open(block, blocks, out),
        // Ruby's `convert_thematic_break` / `convert_page_break` ignore the
        // block's id, roles and title.
        BlockKind::ThematicBreak => out.push_str(&format!("<hr{}>\n", slash())),
        BlockKind::PageBreak => out.push_str("<div style=\"page-break-after: always;\"></div>\n"),
        BlockKind::Toc => {
            // Ruby's `convert_toc`: only with `toc-placement` macro (the header
            // value `:toc: macro`), at the attributes of its position.
            let attributes = block.conversion_attributes();
            if attributes.get("toc-placement") != Some("macro")
                || !cx.has_sections()
                || attributes.get("toc").is_none()
            {
                out.push_str("<!-- toc disabled -->\n");
                return;
            }
            let role = block.roles.join(" ");
            let class = if role.is_empty() {
                attributes.get("toc-class").unwrap_or("toc")
            } else {
                role.as_str()
            };
            let levels = block.attrs.named.get("levels").map(|v| ruby_to_i(v));
            let id = block.id.as_deref().unwrap_or("toc");
            let title = block.title.as_deref().map(|title| {
                let mut html = String::new();
                render_inlines(title, &mut html);
                html
            });
            render_toc(
                cx,
                attributes,
                class,
                Some((id, title)),
                levels,
                block.toc.as_deref(),
                out,
            );
        }
    }
}

/// A table of contents: Ruby's automatic/preamble TOC (`macro` is `None`) or
/// the `toc::[]` block (its id and converted title). adoctra uses a `<nav>`
/// where Ruby uses a `<div>`.
fn render_toc(
    cx: &Cx,
    attributes: &adoctra_core::Attributes,
    class: &str,
    macro_: Option<(&str, Option<String>)>,
    levels: Option<i64>,
    toc: Option<&adoctra_core::Toc>,
    out: &mut String,
) {
    let (id, title_attrs, title) = match macro_ {
        Some((id, title)) => (
            id,
            format!(" id=\"{}title\" class=\"title\"", escape(id)),
            title,
        ),
        None => ("toc", " id=\"toctitle\"".to_string(), None),
    };
    out.push_str(&format!(
        "<nav id=\"{}\" class=\"{}\">\n<div{title_attrs}>",
        attr_value(id),
        attr_value(class)
    ));
    match title {
        Some(title) => out.push_str(&title),
        None => match attributes.raw_parts("toc-title") {
            Some(parts) => render_parts(parts, out),
            None => out.push_str(&escape_text(
                attributes.get("toc-title").unwrap_or_default(),
            )),
        },
    }
    out.push_str("</div>\n");
    // The TOC core resolved; without one (a document parsed for the other
    // output mode), the outline falls back to the headings' captions.
    match toc {
        Some(toc) => render_outline(cx.outline, toc.levels, Some(&toc.entries), out),
        None => {
            let levels = levels.unwrap_or_else(|| attributes.get("toclevels").map_or(2, ruby_to_i));
            render_outline(cx.outline, i128::from(levels), None, out)
        }
    };
    out.push_str("</nav>\n");
}

/// Ruby's `convert_outline`: a `sectlevelN` list of links to the sections
/// among `blocks`, nested while a section's level is below `toclevels`.
/// Entry text is the number caption the TOC's `entries` resolved (else the
/// heading's) and the title with every `<a>` tag removed (Ruby's
/// `DropAnchorRx`). Returns whether there were sections.
fn render_outline(
    blocks: &[Block],
    toclevels: i128,
    entries: Option<&[adoctra_core::TocEntry]>,
    out: &mut String,
) -> bool {
    let mut sections = blocks.iter().filter_map(|block| match &block.kind {
        BlockKind::Section { level, blocks } => Some((*level, blocks)),
        _ => None,
    });
    let Some((first, _)) = sections.clone().next() else {
        return false;
    };
    out.push_str(&format!("<ul class=\"sectlevel{first}\">\n"));
    for (index, (level, blocks)) in sections.by_ref().enumerate() {
        let heading = &blocks[0];
        let entry = entries.and_then(|entries| entries.get(index));
        let mut title = String::new();
        let caption = match entries {
            Some(_) => entry
                .and_then(|entry| entry.caption.as_deref())
                .map(parts_html),
            None => caption_html(heading),
        };
        if let Some(caption) = caption {
            title.push_str(&caption);
        }
        if let BlockKind::Heading { inlines, .. } = &heading.kind {
            render_inlines(inlines, &mut title);
        }
        let href = attr_value(heading.id.as_deref().unwrap_or_default());
        out.push_str(&format!(
            "<li><a href=\"#{href}\">{}</a>",
            drop_anchors(&title)
        ));
        let mut children = String::new();
        let nested = entries.map(|_| entry.map_or(&[][..], |entry| &entry.sections[..]));
        if i128::from(level) < toclevels
            && render_outline(&blocks[1..], toclevels, nested, &mut children)
        {
            out.push('\n');
            out.push_str(&children);
        }
        out.push_str("</li>\n");
    }
    out.push_str("</ul>\n");
    true
}

/// Remove `<a …>` and `</a>` tags, keeping their content, like Ruby's
/// `DropAnchorRx` (`<(?:a\b[^>]*|/a)>`).
fn drop_anchors(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tag = &rest[at + 1..];
        let open = tag.strip_prefix('a').filter(|after| {
            !after
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        });
        let end = match (open, tag.starts_with("/a>")) {
            (Some(after), _) => after.find('>').map(|i| at + 2 + i + 1),
            (None, true) => Some(at + 4),
            _ => None,
        };
        match end {
            Some(end) => rest = &rest[end..],
            None => {
                out.push('<');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// A description list. The default and styled forms keep Ruby's semantic
/// `<dl>` (without its wrapper `<div>`, so id, style and roles hang on the
/// list); `horizontal` is a `<dl class="hdlist">` of `<div>` entry groups
/// that the stylesheet lays out like Ruby's layout table, and `qanda` Ruby's ordered list of questions.
fn render_dlist<'a>(
    block: &'a Block,
    items: &'a [adoctra_core::ast::DescriptionListItem],
    out: &mut Out<'a, Block>,
) {
    let id = id_attr(&block.id);
    let style = block.attrs.style.as_deref();
    let description = |item: &'a adoctra_core::ast::ListItem, out: &mut Out<'a, Block>| {
        if !item.inlines.is_empty() {
            out.push_str("<p>");
            render_inlines(&item.inlines, out);
            out.push_str("</p>\n");
        }
        for child in &item.blocks {
            out.node(child);
        }
    };
    render_title(&block.title, &caption_html(block), out);
    match style {
        Some("qanda") => {
            let class = class_attr(&["qanda"], &block.roles);
            out.push_str(&format!("<ol{id}{class}>\n"));
            for item in items {
                out.push_str("<li>\n");
                for term in &item.terms {
                    out.push_str("<p><em>");
                    render_inlines(&term.inlines, out);
                    out.push_str("</em></p>\n");
                }
                if let Some(dd) = &item.description {
                    description(dd, out);
                }
                out.push_str("</li>\n");
            }
            out.push_str("</ol>\n");
        }
        Some("horizontal") => {
            let class = class_attr(&["hdlist"], &block.roles);
            let named = &block.attrs.named;
            let width = |key: &str| {
                named
                    .get(key)
                    .map(|w| format!("{}%", w.trim_end_matches('%')))
            };
            // Ruby's `<colgroup>` widths, as stylesheet variables.
            let widths: Vec<String> = [("labelwidth", "label"), ("itemwidth", "item")]
                .into_iter()
                .filter_map(|(key, name)| {
                    width(key).map(|w| format!("--adoctra-hdlist-{name}width: {w};"))
                })
                .collect();
            let style_attr = if widths.is_empty() {
                String::new()
            } else {
                format!(" style=\"{}\"", attr_value(&widths.join(" ")))
            };
            let strong = block.attrs.options.iter().any(|o| o == "strong")
                || named.contains_key("strong-option");
            out.push_str(&format!("<dl{id}{class}{style_attr}>\n"));
            // Each entry is a `<div>` group: Ruby's table row, laid out as one.
            for item in items {
                out.push_str("<div>\n");
                for term in &item.terms {
                    out.push_str(if strong {
                        "<dt class=\"strong\">"
                    } else {
                        "<dt>"
                    });
                    render_inlines(&term.inlines, out);
                    out.push_str("</dt>\n");
                }
                out.push_str("<dd>\n");
                if let Some(dd) = &item.description {
                    description(dd, out);
                }
                out.push_str("</dd>\n</div>\n");
            }
            out.push_str("</dl>\n");
        }
        style => {
            let class = class_attr(&style.into_iter().collect::<Vec<_>>(), &block.roles);
            let dt_class = if style.is_none() {
                " class=\"hdlist1\""
            } else {
                ""
            };
            out.push_str(&format!("<dl{id}{class}>\n"));
            for item in items {
                for term in &item.terms {
                    out.push_str(&format!("<dt{dt_class}>"));
                    render_inlines(&term.inlines, out);
                    out.push_str("</dt>\n");
                }
                if let Some(dd) = &item.description {
                    out.push_str("<dd>\n");
                    description(dd, out);
                    out.push_str("</dd>\n");
                }
            }
            out.push_str("</dl>\n");
        }
    }
}

/// Ruby's `convert_document` head: with font icons, the icon font stylesheet
/// from the header attributes — Font Awesome from the CDN (or `iconfont-cdn`)
/// unless `iconfont-remote` is unset, else `<iconfont-name>.css` under
/// `stylesdir`.
fn icon_font(attributes: &adoctra_core::Attributes, out: &mut String) {
    if attributes.get("icons") != Some("font") {
        return;
    }
    let href = if attributes.get("iconfont-remote").is_some() {
        match attributes.get("iconfont-cdn") {
            Some(cdn) => cdn.to_owned(),
            None => {
                let scheme = attributes.get("asset-uri-scheme").unwrap_or("https");
                let colon = if scheme.is_empty() { "" } else { ":" };
                format!("{scheme}{colon}//cdnjs.cloudflare.com/ajax/libs/font-awesome/4.7.0/css/font-awesome.min.css")
            }
        }
    } else {
        let name = attributes.get("iconfont-name").unwrap_or("font-awesome");
        adoctra_core::normalize_web_path(&format!("{name}.css"), attributes.get("stylesdir"), false)
    };
    out.push_str(&format!(
        "<link rel=\"stylesheet\" href=\"{}\"{}>\n",
        attr_value(&href),
        slash()
    ));
}

/// A callout mark as Ruby's `convert_inline_callout`, with the `icons` mode
/// core captured where the block converts. `guard` is already HTML.
fn render_conum(
    number: &str,
    guard: Option<&str>,
    xml: bool,
    icons: Option<&str>,
    src: &str,
    out: &mut String,
) {
    let n = attr_value(number);
    match icons {
        Some("font") => out.push_str(&format!(
            "<i class=\"conum\" data-value=\"{n}\"></i><b>({n})</b>"
        )),
        Some(_) => out.push_str(&format!(
            "<img src=\"{}\" alt=\"{n}\"{}>",
            attr_value(src),
            slash()
        )),
        None if xml => out.push_str(&format!("&lt;!--<b class=\"conum\">({n})</b>--&gt;")),
        None => {
            out.push_str(guard.unwrap_or_default());
            out.push_str(&format!("<b class=\"conum\">({n})</b>"));
        }
    }
}

/// A callout mark from custom block substitutions; its guard keeps the
/// lexical spelling of the substituted text.
fn render_callout(callout: &adoctra_core::InlineCallout, out: &mut String) {
    render_conum(
        &callout.number,
        callout.guard.as_deref(),
        callout.xml,
        callout.icons.as_deref(),
        &callout.src,
        out,
    );
}

/// Verbatim text with its callout marks: the guard kept before
/// `<b class="conum">(N)</b>` (an `<!--N-->` mark keeps its comment), or a
/// font/image icon with `icons`.
/// Content converted with custom substitutions renders instead.
fn render_verbatim(
    text: &str,
    callouts: &[adoctra_core::ast::Callout],
    inlines: &Option<Vec<Inline>>,
    out: &mut String,
) {
    if let Some(inlines) = inlines {
        // Custom `subs`: the stages' generated characters (replacements,
        // typographic quotes) are `Raw` entities already, so a `Text` part is
        // the listing's own text, which Ruby writes as is (a literal `…`
        // stays `…`, not `&#8230;`).
        for inline in inlines {
            match inline {
                Inline::Substituted { parts, .. } => render_parts_as(parts, out, escape),
                other => render_inlines(std::slice::from_ref(other), out),
            }
        }
        return;
    }
    let mut copied = 0;
    for callout in callouts {
        out.push_str(&escape(&text[copied..callout.start]));
        let guard = callout.guard.as_deref().map(escape);
        render_conum(
            &callout.number,
            guard.as_deref(),
            callout.xml,
            callout.icons.as_deref(),
            &callout.src,
            out,
        );
        copied = callout.end;
    }
    out.push_str(&escape(&text[copied..]));
}

/// Ruby's `convert_table`: a `<table class="tableblock">` is already the
/// semantic element, so adoctra keeps its markup (frame/grid/stripes classes,
/// a `<caption>`, the column widths in a `<colgroup>`) and styles it in the
/// reference stylesheet.
fn render_table(block: &Block, table: &adoctra_core::ast::Table, cx: &Cx, out: &mut String) {
    use adoctra_core::ast::{CellContent, CellStyle};
    let frame = format!("frame-{}", table.frame);
    let grid = format!("grid-{}", table.grid);
    let stripes = table.stripes.as_ref().map(|s| format!("stripes-{s}"));
    let mut base = vec!["tableblock", frame.as_str(), grid.as_str()];
    base.extend(stripes.as_deref());
    let autowidth = block.attrs.options.iter().any(|o| o == "autowidth")
        || block.attrs.named.contains_key("autowidth-option");
    let mut style = String::new();
    if autowidth && !block.attrs.named.contains_key("width") {
        base.push("fit-content");
    } else if table.width == 100 {
        base.push("stretch");
    } else {
        style = format!(" style=\"width: {}%;\"", table.width);
    }
    base.extend(block.attrs.named.get("float").map(String::as_str));
    out.push_str(&format!(
        "<table{}{}{style}>\n",
        id_attr(&block.id),
        class_attr(&base, &block.roles)
    ));
    if let Some(title) = &block.title {
        out.push_str("<caption class=\"title\">");
        if let Some(caption) = caption_html(block) {
            out.push_str(&caption);
        }
        render_inlines(title, out);
        out.push_str("</caption>\n");
    }
    if table.cells().next().is_some() {
        out.push_str("<colgroup>\n");
        for column in &table.columns {
            if autowidth || column.autowidth {
                out.push_str(&format!("<col{}>\n", slash()));
            } else {
                out.push_str(&format!(
                    "<col style=\"width: {}%;\"{}>\n",
                    column.width,
                    slash()
                ));
            }
        }
        out.push_str("</colgroup>\n");
    }
    for (section, rows) in [
        ("head", &table.head),
        ("body", &table.body),
        ("foot", &table.foot),
    ] {
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!("<t{section}>\n"));
        for row in rows {
            out.push_str("<tr>\n");
            for cell in row {
                let head = section == "head";
                let tag = if head || cell.style == Some(CellStyle::Header) {
                    "th"
                } else {
                    "td"
                };
                let cell_at = out.len();
                out.push_str(&format!(
                    "<{tag} class=\"tableblock halign-{} valign-{}\"",
                    cell.halign.as_str(),
                    cell.valign.as_str()
                ));
                mark_element(cx, cell.span, out, cell_at);
                if let Some(colspan) = cell.colspan {
                    out.push_str(&format!(" colspan=\"{colspan}\""));
                }
                if let Some(rowspan) = cell.rowspan {
                    out.push_str(&format!(" rowspan=\"{rowspan}\""));
                }
                if let Some(color) = &cell.background {
                    out.push_str(&format!(
                        " style=\"background-color: {};\"",
                        attr_value(color)
                    ));
                }
                out.push('>');
                match &cell.content {
                    // The nested document's blocks (Ruby's embedded inner
                    // document).
                    CellContent::Blocks {
                        blocks,
                        footnotes,
                        has_title,
                        attributes,
                        toc,
                    } => {
                        out.push_str("<div class=\"content\">");
                        // Ruby converts the inner document with its own
                        // doctype: `inline` gives the first block's content
                        // (its warning has no channel here).
                        if attributes.get("doctype") == Some("inline") {
                            render_inline_blocks(cx, blocks, *has_title, &mut Vec::new(), out);
                            out.push_str("</div>");
                        } else {
                            let inner = Cx {
                                doc: cx.doc,
                                outline: blocks,
                                header: attributes,
                                book: cx.book,
                                highlighter: cx.highlighter,
                                source_listing: std::cell::Cell::new(cx.source_listing.get()),
                                rouge: cx.rouge,
                                positions: cx.positions,
                            };
                            // Ruby's `convert_embedded` of the inner document:
                            // its title unless `notitle`, then an automatic TOC.
                            let auto_toc = inner.has_sections()
                                && attributes.get("toc").is_some()
                                && !matches!(
                                    attributes.get("toc-placement"),
                                    Some("macro" | "preamble")
                                );
                            let title = usize::from(*has_title);
                            for (i, child) in blocks.iter().enumerate() {
                                if i == title && auto_toc {
                                    render_toc(
                                        &inner,
                                        attributes,
                                        "toc",
                                        None,
                                        None,
                                        toc.as_ref(),
                                        out,
                                    );
                                }
                                match &child.kind {
                                    BlockKind::Heading { level, inlines }
                                        if i == 0 && *has_title =>
                                    {
                                        if child.conversion_attributes().get("notitle").is_none() {
                                            render_heading(
                                                child,
                                                *level,
                                                inlines,
                                                false,
                                                &child.roles,
                                                out,
                                            );
                                        }
                                    }
                                    _ => render_block(child, &inner, out),
                                }
                            }
                            cx.source_listing.set(inner.source_listing.get());
                            // Ruby joins the inner document's blocks with LF
                            // (no trailing LF: a passthrough's text ends at
                            // `</div>`), then its footnotes after another LF.
                            let joined = out.ends_with('\n') && out.pop().is_some();
                            let mut notes = String::new();
                            render_footnotes(footnotes, &cx.doc.attributes, "", &mut notes);
                            if joined && !notes.is_empty() {
                                out.push('\n');
                            }
                            out.push_str(&notes);
                            out.push_str("</div>");
                        }
                    }
                    CellContent::Literal(text) => {
                        out.push_str("<div class=\"literal\"><pre>");
                        out.push_str(&escape(text));
                        out.push_str("</pre></div>");
                    }
                    CellContent::Paragraphs(paragraphs) if head => {
                        for inlines in paragraphs {
                            render_inlines(inlines, out);
                        }
                    }
                    CellContent::Paragraphs(paragraphs) => match cell.style {
                        Some(CellStyle::Literal) => {
                            out.push_str("<div class=\"literal\"><pre>");
                            for inlines in paragraphs {
                                render_inlines(inlines, out);
                            }
                            out.push_str("</pre></div>");
                        }
                        style => {
                            let (open, close) = match style {
                                Some(CellStyle::Strong) => ("<strong>", "</strong>"),
                                Some(CellStyle::Emphasis) => ("<em>", "</em>"),
                                Some(CellStyle::Monospaced) => ("<code>", "</code>"),
                                _ => ("", ""),
                            };
                            for (i, inlines) in paragraphs.iter().enumerate() {
                                if i > 0 {
                                    out.push('\n');
                                }
                                out.push_str("<p class=\"tableblock\">");
                                out.push_str(open);
                                render_inlines(inlines, out);
                                out.push_str(close);
                                out.push_str("</p>");
                            }
                        }
                    },
                }
                out.push_str(&format!("</{tag}>\n"));
            }
            out.push_str("</tr>\n");
        }
        out.push_str(&format!("</t{section}>\n"));
    }
    out.push_str("</table>\n");
}

/// Ruby's `String#to_i`: an optional sign and leading digits, else 0.
fn ruby_to_i(value: &str) -> i64 {
    let value = value.trim_start();
    let (sign, digits) = match value.as_bytes().first() {
        Some(b'-') => (-1, &value[1..]),
        Some(b'+') => (1, &value[1..]),
        _ => (1, value),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    match digits[..end].parse::<i64>() {
        Ok(n) => sign * n,
        Err(_) if end > 0 => sign * i64::MAX,
        Err(_) => 0,
    }
}

fn is_style(block: &Block, style: &str) -> bool {
    block.attrs.style.as_deref() == Some(style)
}

/// A parsed container with no semantic styling of its own (a `--` block, or
/// `[open]` on a paragraph). asciidoctor nests
/// `<div class="openblock"><div class="content">`; adoctra keeps the
/// no-wrapper convention — a single `<div class="openblock">` carries the
/// id/roles, with the `.Title` and children rendered straight inside. A
/// *container* style on a `--` block masquerades it into another kind in the
/// parser; any other style (`partintro`, an unknown one) is a class, as in Ruby.
fn render_open<'a>(block: &'a Block, blocks: &'a [Block], out: &mut Out<'a, Block>) {
    let style = block
        .attrs
        .style
        .as_deref()
        .filter(|style| *style != "open");
    let base: Vec<&str> = std::iter::once("openblock").chain(style).collect();
    let class = class_attr(&base, &block.roles);
    out.push_str(&format!("<div{class}{}>\n", id_attr(&block.id)));
    render_title(&block.title, &caption_html(block), out);
    render_body(block, blocks, out);
    out.push_str("</div>\n");
}

/// A container's content: Ruby's simple content (a styled paragraph form)
/// writes the paragraph's inlines without a paragraph element, like Ruby's
/// `content` of a simple block; otherwise the child blocks render in order.
/// Ruby's `Document#convert` with the `inline` doctype (standalone or not):
/// only the content of the first block (the document title's section when
/// the body has none), without any wrapper or newline. A paragraph, a
/// verbatim, raw or STEM block, a verse or a styled paragraph's simple
/// content qualify; a block with compound or empty content (a section, the
/// preamble, a list, a table, an image, a break, …) is no candidate: Ruby
/// warns and converts nothing. A document without blocks is empty.
fn render_inline_doctype(cx: &Cx, warnings: &mut Vec<String>, out: &mut String) {
    render_inline_blocks(cx, &cx.doc.blocks, cx.doc.has_title, warnings, out);
}

/// The inline doctype's output for a document's (or an AsciiDoc cell's)
/// blocks, the first being its title when `has_title`.
fn render_inline_blocks(
    cx: &Cx,
    blocks: &[Block],
    has_title: bool,
    warnings: &mut Vec<String>,
    out: &mut String,
) {
    let Some(block) = blocks.get(usize::from(has_title)) else {
        if has_title {
            warnings.push(NO_INLINE_CANDIDATE.to_owned());
        }
        return;
    };
    match &block.kind {
        BlockKind::Paragraph { inlines }
        | BlockKind::Stem { inlines, .. }
        | BlockKind::Verse { inlines, .. } => render_inlines(inlines, out),
        // Rouge highlights a source listing's content (its default
        // substitutions); other highlighters work in the client.
        BlockKind::Listing {
            text,
            callouts,
            inlines: None,
            blank_edges,
        } if block.attrs.style.as_deref() == Some("source")
            && cx.highlighter == Some(highlight::Highlighter::Rouge) =>
        {
            out.push_str(&rouge::content(
                block,
                text,
                *blank_edges,
                callouts,
                cx.rouge,
            ))
        }
        BlockKind::Listing {
            text,
            callouts,
            inlines,
            ..
        }
        | BlockKind::Literal {
            text,
            callouts,
            inlines,
        } => render_verbatim(text, callouts, inlines, out),
        BlockKind::Passthrough { text, inlines } => match inlines {
            Some(inlines) => render_inlines(inlines, out),
            None => out.push_str(text),
        },
        kind => match (block.simple, simple_paragraph(kind)) {
            (true, Some(inlines)) => render_inlines(inlines, out),
            _ => warnings.push(NO_INLINE_CANDIDATE.to_owned()),
        },
    }
}

/// Ruby's warning, typo included.
const NO_INLINE_CANDIDATE: &str =
    "no inline candidate; use the inline doctype to convert a single paragragh, verbatim, or raw block";

/// The paragraph of a styled paragraph form (Ruby's simple content).
fn simple_paragraph(kind: &BlockKind) -> Option<&[Inline]> {
    let blocks = match kind {
        BlockKind::Admonition { blocks, .. }
        | BlockKind::Example { blocks }
        | BlockKind::Sidebar { blocks }
        | BlockKind::Open { blocks }
        | BlockKind::Quote { blocks, .. } => blocks,
        _ => return None,
    };
    match blocks.as_slice() {
        [Block {
            kind: BlockKind::Paragraph { inlines },
            ..
        }] => Some(inlines),
        _ => None,
    }
}

fn render_body<'a>(block: &'a Block, blocks: &'a [Block], out: &mut Out<'a, Block>) {
    if block.simple {
        if let [Block {
            kind: BlockKind::Paragraph { inlines },
            ..
        }] = blocks
        {
            render_inlines(inlines, out);
            out.push('\n');
            return;
        }
    }
    for child in blocks {
        out.node(child);
    }
}

/// A heading element. A discrete (`[discrete]`/`[float]`) heading carries its
/// style as a class, like asciidoctor's floating title; a level-0 heading that
/// is not the document title is a part (`sect0`).
fn render_heading(
    block: &Block,
    level: u8,
    inlines: &[Inline],
    body: bool,
    roles: &[String],
    out: &mut String,
) {
    let h = level.saturating_add(1).min(6);
    let base = match block.attrs.style.as_deref() {
        Some(style @ ("discrete" | "float")) => Some(style),
        _ if body && level == 0 => Some("sect0"),
        _ => None,
    };
    let class = class_attr(base.as_slice(), roles);
    // A heading's caption is its section number (Ruby's `convert_section`).
    render_title(&block.title, &None, out);
    out.push_str(&format!("<h{h}{}{class}>", id_attr(&block.id)));
    let mut title = String::new();
    if let Some(caption) = caption_html(block) {
        title.push_str(&caption);
    }
    render_inlines(inlines, &mut title);
    // Like Ruby's `convert_section` (not its floating titles or the document
    // title), a section with an id wraps its numbered title in a `sectlinks`
    // link and adds a `sectanchors` anchor before it (after with `after`),
    // reading the attributes at the section.
    if let (true, Some(id)) = (
        body && base != Some("discrete") && base != Some("float"),
        &block.id,
    ) {
        let attributes = block.conversion_attributes();
        let href = attr_value(id);
        if attributes.get("sectlinks").is_some() {
            title = format!("<a class=\"link\" href=\"#{href}\">{title}</a>");
        }
        match attributes.get("sectanchors") {
            Some("after") => title.push_str(&format!("<a class=\"anchor\" href=\"#{href}\"></a>")),
            Some(_) => title.insert_str(0, &format!("<a class=\"anchor\" href=\"#{href}\"></a>")),
            None => {}
        }
    }
    out.push_str(&title);
    out.push_str(&format!("</h{h}>\n"));
}

/// Emit a quote/verse [`Attribution`] as a `<figcaption>` (nothing when absent).
/// Mirrors asciidoctor's content — an em dash before the author, the cited work in
/// a `<cite>` — but as a semantic `<figcaption>` rather than a `<div
/// class="attribution">`. The em dash is emitted only with an author, so a
/// citetitle-only attribution renders just the `<cite>` (matching asciidoctor).
fn render_attribution(attribution: &Option<Attribution>, out: &mut String) {
    let Some(attr) = attribution else {
        return;
    };
    out.push_str("<figcaption>");
    if let Some(author) = &attr.author {
        out.push_str("&#8212; ");
        render_inlines(author, out);
        if attr.citetitle.is_some() {
            out.push_str(&format!("<br{}>\n", slash()));
        }
    }
    if let Some(cite) = &attr.citetitle {
        out.push_str("<cite>");
        render_inlines(cite, out);
        out.push_str("</cite>");
    }
    // A credit split inside an element continues after the `cite`.
    render_inlines(&attr.trailing, out);
    out.push_str("</figcaption>\n");
}

/// Emit a block's `.Title` as `<div class="title">…</div>` when present (nothing
/// when absent). asciidoctor wraps a titled block in a `<div>` and puts the title
/// inside it as `<div class="title">`; adoctra has no wrapper, so for most blocks
/// the title is a sibling rendered immediately before the block's element, and for
/// the container blocks (example/admonition) it is emitted just inside their
/// element. The title text is parsed inlines, so its markup renders.
///
/// A resolved `caption` (e.g. `"Example 1. "` on a numbered example block) is
/// prepended verbatim inside the same `<div>`, exactly like asciidoctor's
/// `#{caption}#{title}`. It is `None` for every block but a numbered example, so
/// titles elsewhere are unaffected.
/// A block's caption as HTML: its semantic parts (Ruby's stored markup), else
/// the escaped plain caption.
/// Caption parts as [`caption_html`] renders a block's: plain text escaped
/// (see [`Block::set_caption`]), other parts rendered.
fn parts_html(parts: &[adoctra_core::AttributePart]) -> String {
    match parts {
        [] => String::new(),
        [adoctra_core::AttributePart::Text(text)] => escape(text),
        parts => {
            let mut html = String::new();
            render_parts(parts, &mut html);
            html
        }
    }
}

fn caption_html(block: &Block) -> Option<String> {
    let caption = block.caption.as_ref()?;
    if block.caption_parts.is_empty() {
        return Some(escape(caption));
    }
    let mut html = String::new();
    render_parts(&block.caption_parts, &mut html);
    Some(html)
}

/// A block title with its pre-rendered caption HTML.
fn render_title(title: &Option<Vec<Inline>>, caption: &Option<String>, out: &mut String) {
    if let Some(inlines) = title {
        out.push_str("<div class=\"title\">");
        if let Some(caption) = caption {
            out.push_str(caption);
        }
        render_inlines(inlines, out);
        out.push_str("</div>\n");
    }
}

fn render_inlines(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text { value, .. } => out.push_str(&escape_text(value)),
            Inline::Raw { value, .. } => out.push_str(value),
            Inline::Strong { children, .. } => {
                out.push_str("<strong>");
                render_inlines(children, out);
                out.push_str("</strong>");
            }
            Inline::Emphasis { children, .. } => {
                out.push_str("<em>");
                render_inlines(children, out);
                out.push_str("</em>");
            }
            Inline::Monospace { children, .. } => {
                out.push_str("<code>");
                render_inlines(children, out);
                out.push_str("</code>");
            }
            Inline::Mark { children, .. } => {
                out.push_str("<mark>");
                render_inlines(children, out);
                out.push_str("</mark>");
            }
            Inline::Superscript { children, .. } => {
                out.push_str("<sup>");
                render_inlines(children, out);
                out.push_str("</sup>");
            }
            Inline::Subscript { children, .. } => {
                out.push_str("<sub>");
                render_inlines(children, out);
                out.push_str("</sub>");
            }
            // A bare link (no explicit text) gets `class="bare"`, matching
            // asciidoctor; the href and display text are otherwise independent.
            Inline::Link {
                target,
                children,
                bare,
                ..
            } => {
                out.push_str("<a href=\"");
                out.push_str(&attr_value(target));
                if *bare {
                    out.push_str("\" class=\"bare");
                }
                out.push_str("\">");
                render_inlines(children, out);
                out.push_str("</a>");
            }
            // A cross-reference renders as a link to its resolved target
            // (`#id`, or another document's path). The display text (explicit
            // reftext, or the core-generated label) is in `children`; no
            // `class="bare"` (that is a link-only concern). Link constraints
            // only exist on interdocument references.
            Inline::CrossReference { xref, children, .. } => {
                out.push_str("<a href=\"");
                out.push_str(&reference_value(&xref.target));
                out.push('"');
                for (key, value) in [
                    ("class", &xref.role),
                    ("target", &xref.window),
                    ("rel", &xref.rel),
                ] {
                    if let Some(value) = value {
                        out.push_str(&format!(" {key}=\""));
                        out.push_str(&reference_value(value));
                        out.push('"');
                    }
                }
                out.push('>');
                render_inlines(children, out);
                out.push_str("</a>");
            }
            // An inline anchor renders as an empty `<a id="…">` at this point, like
            // asciidoctor. The reftext (if any) is *not* shown here — it only feeds
            // a textless cross-reference's display text during resolution.
            Inline::Anchor { id, .. } => {
                out.push_str("<a id=\"");
                out.push_str(&attr_value(id));
                out.push_str("\"></a>");
            }
            Inline::Image { image, .. } => render_inline_image(image, out),
            Inline::Footnote { footnote, .. } => render_footnote(footnote, out),
            Inline::Ui { ui, .. } => render_ui(ui, out),
            Inline::IndexTerm { term, .. } => render_index_term(term, out),
            Inline::Stem { stem, .. } => render_stem(stem, out),
            // Resolved in core: emit the value, or fall back to the literal
            // `{name}` for a missing attribute (asciidoctor's default).
            Inline::AttributeRef { value, parts, .. } if !parts.is_empty() && value.is_some() => {
                render_parts(parts, out);
            }
            Inline::Substituted { parts, .. } => render_parts(parts, out),
            Inline::AttributeRef { name, value, .. } => match value {
                Some(v) => out.push_str(&escape_text(v)),
                None => out.push_str(&escape(&format!("{{{name}}}"))),
            },
        }
    }
}

fn attribute_format_tag(format: adoctra_core::AttributeFormat) -> &'static str {
    use adoctra_core::AttributeFormat::*;
    match format {
        Strong => "strong",
        Emphasis => "em",
        Monospace => "code",
        Mark => "mark",
        Superscript => "sup",
        Subscript => "sub",
        Span => "span",
    }
}

/// An ` id="…"` attribute (with a leading space) for a block that carries an
/// anchor, or the empty string. The id is escaped as an HTML attribute value.
fn id_attr(id: &Option<String>) -> String {
    match id {
        Some(id) => format!(" id=\"{}\"", attr_value(id)),
        None => String::new(),
    }
}

/// Whether a block has an option (`%name`, `options=name` or `name-option`).
fn has_option(block: &Block, name: &str) -> bool {
    block.attrs.options.iter().any(|o| o == name)
        || block.attrs.named.contains_key(&format!("{name}-option"))
}

/// Ruby's `nowrap` class of a listing or literal `<pre>`: with `%nowrap` or
/// without the (default) `prewrap` attribute at the block.
fn nowrap(block: &Block) -> &'static str {
    if has_option(block, "nowrap") || block.conversion_attributes().get("prewrap").is_none() {
        "nowrap"
    } else {
        ""
    }
}

/// A ` class="…"` attribute (with a leading space) joining a block's static
/// `base` classes (e.g. `listing`; empty ones are skipped) with its `[.role]` shorthand roles, or the
/// empty string when there are none. Classes are space-separated in order and
/// escaped as an attribute value.
fn class_attr(base: &[&str], roles: &[String]) -> String {
    let classes = base
        .iter()
        .copied()
        .filter(|class| !class.is_empty())
        .chain(roles.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    if classes.is_empty() {
        return String::new();
    }
    format!(" class=\"{}\"", attr_value(&classes))
}

/// The leading `<figcaption>` of a video or audio figure: its title, never
/// captioned (Ruby numbers only listing/example/figure/table captions).
fn render_media_title(title: &Option<Vec<Inline>>, out: &mut String) {
    if let Some(title) = title {
        out.push_str("<figcaption class=\"title\">");
        render_inlines(title, out);
        out.push_str("</figcaption>\n");
    }
}

/// An attribute value whose special characters core already encoded: only
/// the quote, which would end the attribute, is left to encode.
fn quote(s: &str) -> String {
    s.replace('"', "&quot;")
}

/// An escaped attribute value (Ruby's `encode_attribute_value` after special
/// characters).
fn attr_value(s: &str) -> String {
    escape(s).replace('"', "&quot;")
}

/// An attribute value Ruby inserts as written (a raw block attribute or
/// target) or a decoded field: its character references stay references,
/// any other `&` and the markup characters are encoded.
fn reference_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    for (at, c) in s.char_indices() {
        if at < copied {
            continue;
        }
        if c == '&' {
            if let Some(end) = adoctra_core::character_reference_end(s, at) {
                out.push_str(&s[at..end]);
                copied = end;
                continue;
            }
        }
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
        copied = at + c.len_utf8();
    }
    out
}

/// Ruby's `append_link_constraint_attrs`: `window` becomes the target, with
/// `noopener` for `_blank` (or the option) and `nofollow` from the option.
fn link_constraints(attrs: &adoctra_core::ast::BlockAttrs) -> String {
    let window = attrs.named.get("window").map(|window| attr_value(window));
    constraints(window.as_deref(), &attrs.options)
}

/// The constraint attributes for an already encoded `window`.
fn constraints(window: Option<&str>, options: &[String]) -> String {
    let option = |name: &str| options.iter().any(|o| o == name);
    let rel = option("nofollow").then_some("nofollow");
    match window {
        Some(window) => {
            let mut out = format!(" target=\"{window}\"");
            if window == "_blank" || option("noopener") {
                match rel {
                    Some(rel) => out.push_str(&format!(" rel=\"{rel} noopener\"")),
                    None => out.push_str(" rel=\"noopener\""),
                }
            }
            out
        }
        None => rel.map(|rel| format!(" rel=\"{rel}\"")).unwrap_or_default(),
    }
}

/// Output-encoding for HTML. Deliberately a *backend* concern: the shared model
/// keeps text literal, and each backend escapes for its own format. Used for
/// verbatim text (listing blocks) and link targets, where typographic
/// characters are not remapped.
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Output-encoding for resolved *inline text*. Beyond the usual `&<>` escaping,
/// the typographic characters core produces for replacements (`(C)` -> `©`,
/// `--` -> `—`, `...` -> `…`, the arrows, …) are emitted as numeric character
/// references, matching asciidoctor's HTML byte-for-byte. Choosing entities
/// over the literal UTF-8 char is an HTML-encoding decision, so it lives here in
/// the backend rather than in the format-neutral core.
fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a9}' => out.push_str("&#169;"),
            '\u{ae}' => out.push_str("&#174;"),
            '\u{2122}' => out.push_str("&#8482;"),
            '\u{2009}' => out.push_str("&#8201;"),
            '\u{2014}' => out.push_str("&#8212;"),
            '\u{200b}' => out.push_str("&#8203;"),
            '\u{2026}' => out.push_str("&#8230;"),
            '\u{2018}' => out.push_str("&#8216;"),
            '\u{2019}' => out.push_str("&#8217;"),
            '\u{201c}' => out.push_str("&#8220;"),
            '\u{201d}' => out.push_str("&#8221;"),
            '\u{2192}' => out.push_str("&#8594;"),
            '\u{21d2}' => out.push_str("&#8658;"),
            '\u{2190}' => out.push_str("&#8592;"),
            '\u{21d0}' => out.push_str("&#8656;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Ruby's `convert_inline_image`: a `<span class="image|icon …">` holding an
/// `<img>` (an icon font `<i>` or the `[alt]` text for icons), inside an
/// `<a class="image">` with `link`. Lexical values are inserted verbatim like
/// Ruby's; the alt is its lexical HTML with quotes encoded.
fn render_inline_image(image: &adoctra_core::InlineImage, out: &mut String) {
    let attr = |key: &str| image.attributes.get(key);
    let mut alt = String::new();
    render_parts(&image.alt, &mut alt);
    let inner = match (image.icon, image.icons.as_deref()) {
        (true, Some("font")) => {
            let mut class = format!("fa fa-{}", image.target);
            if let Some(size) = attr("size") {
                class.push_str(&format!(" fa-{size}"));
            }
            if let Some(flip) = attr("flip") {
                class.push_str(&format!(" fa-flip-{flip}"));
            } else if let Some(rotate) = attr("rotate") {
                class.push_str(&format!(" fa-rotate-{rotate}"));
            }
            let title = attr("title")
                .map(|title| format!(" title=\"{}\"", quote(title)))
                .unwrap_or_default();
            format!("<i class=\"{}\"{title}></i>", quote(&class))
        }
        (true, None) => format!("[{alt}&#93;"),
        _ => {
            let mut sized = String::new();
            for key in ["width", "height", "title"] {
                if let Some(value) = attr(key) {
                    sized.push_str(&format!(" {key}=\"{}\"", quote(value)));
                }
            }
            let img = |src: &str| {
                format!(
                    "<img src=\"{}\" alt=\"{}\"{sized}{}>",
                    quote(src),
                    alt.replace('"', "&quot;"),
                    slash()
                )
            };
            // Ruby's SVG branch of `convert_inline_image` (below secure mode).
            let alt_span = || format!("<span class=\"alt\">{alt}</span>");
            match &image.svg {
                Some(adoctra_core::Svg::Inline(Some(contents))) => adoctra_core::inline_svg(
                    contents,
                    attr("width").map(String::as_str),
                    attr("height").map(String::as_str),
                ),
                Some(adoctra_core::Svg::Inline(None)) => alt_span(),
                Some(adoctra_core::Svg::Interactive { fallback }) => format!(
                    "<object type=\"image/svg+xml\" data=\"{}\"{sized}>{}</object>",
                    image.src,
                    fallback.as_deref().map_or_else(alt_span, img)
                ),
                None => img(&image.src),
            }
        }
    };
    out.push_str(&format!("<span class=\"{}\">", quote(&image.classes())));
    match attr("link") {
        Some(link) => out.push_str(&format!(
            "<a class=\"image\" href=\"{}\"{}>{inner}</a>",
            quote(link),
            constraints(attr("window").map(String::as_str), &image.options)
        )),
        None => out.push_str(&inner),
    }
    out.push_str("</span>");
}

/// Ruby's `convert_inline_footnote`: the numbered marker linking to the
/// footnote (a definition is also the back-link target), or the unresolved
/// `[id]`. The content renders in the footnotes list.
fn render_footnote(footnote: &adoctra_core::Footnote, out: &mut String) {
    let index = escape(footnote.index.as_deref().unwrap_or_default());
    match footnote.kind {
        adoctra_core::FootnoteKind::Definition => {
            out.push_str("<sup class=\"footnote\"");
            if let Some(id) = &footnote.id {
                out.push_str(&format!(" id=\"_footnote_{}\"", attr_value(id)));
            }
            out.push_str(&format!(">[<a id=\"_footnoteref_{index}\" class=\"footnote\" href=\"#_footnotedef_{index}\" title=\"View footnote.\">{index}</a>]</sup>"));
        }
        adoctra_core::FootnoteKind::Reference => out.push_str(&format!("<sup class=\"footnoteref\">[<a class=\"footnote\" href=\"#_footnotedef_{index}\" title=\"View footnote.\">{index}</a>]</sup>")),
        adoctra_core::FootnoteKind::Unresolved => out.push_str(&format!(
            "<sup class=\"footnoteref red\" title=\"Unresolved footnote reference.\">[{}]</sup>",
            escape(footnote.id.as_deref().unwrap_or_default())
        )),
    }
}

/// Ruby's inline math delimiters. Parts already encode the selected subs;
/// the backend escapes protected text and emits explicitly raw parts as-is.
fn render_stem(stem: &adoctra_core::Stem, out: &mut String) {
    if let Some(render) = math::renderer() {
        out.push_str(&render(
            stem.style,
            &adoctra_core::attributes::parts_text(&stem.parts),
            false,
        ));
        return;
    }
    let (open, close) = stem.style.delimiters();
    out.push_str(open);
    render_parts(&stem.parts, out);
    out.push_str(close);
}

/// Ruby's `convert_inline_indexterm`: a flow term shows its text, a
/// concealed term nothing.
fn render_index_term(term: &adoctra_core::IndexTerm, out: &mut String) {
    if let Some(text) = &term.text {
        render_parts(text, out);
    }
}

/// Ruby's `convert_inline_kbd`, `convert_inline_button` and
/// `convert_inline_menu` markup.
fn render_ui(ui: &adoctra_core::UiMacro, out: &mut String) {
    use adoctra_core::UiMacro;
    match ui {
        UiMacro::Keyboard { keys } => {
            if keys.len() > 1 {
                out.push_str("<span class=\"keyseq\">");
            }
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push('+');
                }
                out.push_str("<kbd>");
                render_parts(key, out);
                out.push_str("</kbd>");
            }
            if keys.len() > 1 {
                out.push_str("</span>");
            }
        }
        UiMacro::Button { label } => {
            out.push_str("<b class=\"button\">");
            render_parts(label, out);
            out.push_str("</b>");
        }
        UiMacro::Menu {
            menu,
            submenus,
            item,
            font,
        } => {
            if submenus.is_empty() && item.is_none() {
                out.push_str("<b class=\"menuref\">");
                render_parts(menu, out);
                out.push_str("</b>");
                return;
            }
            let caret = UiMacro::caret(*font);
            out.push_str("<span class=\"menuseq\"><b class=\"menu\">");
            render_parts(menu, out);
            out.push_str("</b>");
            for submenu in submenus {
                out.push_str(caret);
                out.push_str("<b class=\"submenu\">");
                render_parts(submenu, out);
                out.push_str("</b>");
            }
            out.push_str(caret);
            out.push_str("<b class=\"menuitem\">");
            render_parts(item.as_deref().unwrap_or_default(), out);
            out.push_str("</b></span>");
        }
    }
}

/// Ruby's footnotes list after a document's content (unless `nofootnotes`).
fn render_footnotes(
    footnotes: &[adoctra_core::ast::FootnoteDefinition],
    attributes: &adoctra_core::Attributes,
    max_width: &str,
    out: &mut String,
) {
    if footnotes.is_empty() || attributes.get("nofootnotes").is_some() {
        return;
    }
    out.push_str(&format!(
        "<div id=\"footnotes\"{max_width}>\n<hr{}>\n",
        slash()
    ));
    for footnote in footnotes {
        let index = escape(&footnote.index);
        out.push_str(&format!(
            "<div class=\"footnote\" id=\"_footnotedef_{index}\">\n<a href=\"#_footnoteref_{index}\">{index}</a>. "
        ));
        render_parts(&footnote.content, out);
        out.push_str("\n</div>\n");
    }
    out.push_str("</div>\n");
}

/// Ruby's html5 converter output for substituted text while parsing (what
/// `apply_subs` returns to an extension, e.g. a diagram's code with `subs`):
/// the parts as HTML, `<br/>` with `htmlsyntax=xml`.
#[derive(Debug, Default, Clone, Copy)]
pub struct HtmlMarkup;

impl adoctra_core::Markup for HtmlMarkup {
    fn markup(
        &self,
        parts: &[adoctra_core::AttributePart],
        attributes: &adoctra_core::Attributes,
    ) -> String {
        let _xml = XmlMode::enter(attributes.get("htmlsyntax") == Some("xml"));
        let mut out = String::new();
        render_parts(parts, &mut out);
        out
    }
}

fn render_parts(parts: &[adoctra_core::AttributePart], out: &mut String) {
    render_parts_as(parts, out, escape_text);
}

/// [`render_parts`] with the encoding of `Text` parts: [`escape_text`] for
/// prose, [`escape`] for a verbatim block's own text.
fn render_parts_as(
    parts: &[adoctra_core::AttributePart],
    out: &mut String,
    text_escape: fn(&str) -> String,
) {
    for part in parts {
        match part {
            adoctra_core::AttributePart::Text(text) => out.push_str(&text_escape(text)),
            adoctra_core::AttributePart::Raw(text) => out.push_str(text),
            adoctra_core::AttributePart::OpenLink(link) => {
                out.push_str("<a href=\"");
                out.push_str(&quote(&link.target));
                out.push('"');
                for (key, value) in [
                    ("id", &link.id),
                    ("class", &link.role),
                    ("title", &link.title),
                    ("target", &link.window),
                    ("rel", &link.rel),
                ] {
                    if let Some(value) = value {
                        out.push(' ');
                        out.push_str(key);
                        out.push_str("=\"");
                        out.push_str(&quote(value));
                        out.push('"');
                    }
                }
                out.push('>');
            }
            adoctra_core::AttributePart::CloseLink | adoctra_core::AttributePart::CloseXref => {
                out.push_str("</a>")
            }
            // Lexical values keep their entity protection, like link fields.
            adoctra_core::AttributePart::OpenXref(xref) => {
                out.push_str("<a href=\"");
                out.push_str(&quote(&xref.target));
                out.push('"');
                for (key, value) in [
                    ("class", &xref.role),
                    ("target", &xref.window),
                    ("rel", &xref.rel),
                ] {
                    if let Some(value) = value {
                        out.push_str(&format!(" {key}=\"{}\"", quote(value)));
                    }
                }
                out.push('>');
            }
            adoctra_core::AttributePart::LineBreak => {
                out.push_str("<br");
                out.push_str(slash());
                out.push('>');
            }
            adoctra_core::AttributePart::Image(image) => render_inline_image(image, out),
            adoctra_core::AttributePart::Footnote(footnote) => render_footnote(footnote, out),
            adoctra_core::AttributePart::Ui(ui) => render_ui(ui, out),
            adoctra_core::AttributePart::IndexTerm(term) => render_index_term(term, out),
            adoctra_core::AttributePart::Stem(stem) => render_stem(stem, out),
            adoctra_core::AttributePart::Callout(callout) => render_callout(callout, out),
            adoctra_core::AttributePart::Anchor(id) => {
                out.push_str("<a id=\"");
                out.push_str(id);
                out.push_str("\"></a>");
            }
            adoctra_core::AttributePart::Open(format) => {
                out.push('<');
                out.push_str(attribute_format_tag(*format));
                out.push('>');
            }
            adoctra_core::AttributePart::OpenWithAttributes { format, id, role } => {
                out.push('<');
                out.push_str(attribute_format_tag(*format));
                // Quote substitution already retains lexical protection
                // in these values; escaping again would double entities.
                if let Some(id) = id {
                    out.push_str(" id=\"");
                    out.push_str(&id.replace('"', "&quot;"));
                    out.push('"');
                }
                if let Some(role) = role {
                    out.push_str(" class=\"");
                    out.push_str(&role.replace('"', "&quot;"));
                    out.push('"');
                }
                out.push('>');
            }
            adoctra_core::AttributePart::Close(format) => {
                out.push_str("</");
                out.push_str(attribute_format_tag(*format));
                out.push('>');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn markup_is_rubys_html5_for_substituted_text() {
        use adoctra_core::{AttributeFormat, AttributePart, Markup};
        let parts = [
            AttributePart::Open(AttributeFormat::Strong),
            AttributePart::Text("a<b".into()),
            AttributePart::Close(AttributeFormat::Strong),
            AttributePart::LineBreak,
            AttributePart::Raw("&#8212;".into()),
        ];
        let mut attributes = adoctra_core::Attributes::new();
        assert_eq!(
            HtmlMarkup.markup(&parts, &attributes),
            "<strong>a&lt;b</strong><br>&#8212;"
        );
        attributes.set("htmlsyntax", "xml");
        assert_eq!(
            HtmlMarkup.markup(&parts, &attributes),
            "<strong>a&lt;b</strong><br/>&#8212;"
        );
    }

    use super::*;

    /// Embedded output, the body content Ruby's `-s` writes.
    fn render(src: &str) -> String {
        let doc = adoctra_core::parse(src).document;
        String::from_utf8(HtmlBackend::embedded().convert(&doc).unwrap()).unwrap()
    }

    #[test]
    fn source_positions_mark_each_blocks_first_element() {
        let src = "= T\n\n== S\n\npara\n\n.Cap\n----\ncode\n----\n\n* a\n+\nin\n\n++++\n<b>raw</b>\n++++\n\n|===\n|c\n|===\n";
        let doc = adoctra_core::parse(src).document;
        let plain = HtmlBackend::embedded().render(&doc).html;
        assert!(!plain.contains("data-source"), "{plain}");
        let html = HtmlBackend::embedded()
            .with_source_positions(|span| (span.source_id.0 == 0).then_some((span.start, span.end)))
            .render(&doc)
            .html;
        println!("{html}");
        // Removing the marks gives the unmarked output.
        let mut stripped = String::new();
        let mut rest = html.as_str();
        while let Some(at) = rest.find(" data-source-start=\"") {
            stripped.push_str(&rest[..at]);
            let tail = &rest[at + 1..];
            let end = tail.find("\" data-source-end=\"").unwrap();
            let tail = &tail[end + 19..];
            rest = &tail[tail.find('"').unwrap() + 1..];
        }
        stripped.push_str(rest);
        assert_eq!(stripped, plain);
        for (text, tag) in [
            ("= T", "<h1"),
            ("* a", "<li"),
            ("== S", "<section"),
            ("para", "<p"),
            ("* a", "<ul"),
            ("in", "<p"),
            ("|===", "<table"),
            ("|c", "<td"),
        ] {
            let start = src.find(text).unwrap();
            assert!(
                html.contains(&format!("{tag} data-source-start=\"{start}\"")),
                "{tag} at {start} in {html}"
            );
        }
        // A titled block is marked on its title; a passthrough is not marked.
        let listing = src.find("----").unwrap();
        assert!(
            html.contains(&format!(
                "data-source-start=\"{listing}\" data-source-end=\"{}\"",
                listing + 14
            )),
            "{html}"
        );
        assert!(html.contains("\n<b>raw</b>\n"), "{html}");
        // Another source is left out by the map.
        let none = HtmlBackend::embedded()
            .with_source_positions(|_| None)
            .render(&doc)
            .html;
        assert_eq!(none, plain);
    }

    /// A standalone document.
    fn render_standalone(src: &str) -> String {
        let doc = adoctra_core::parse(src).document;
        String::from_utf8(HtmlBackend::new().convert(&doc).unwrap()).unwrap()
    }

    #[test]
    fn builtin_backend_and_doctype_attributes_resolve() {
        let html = render(
            "= T\n:doctype: book\n\nifdef::backend-html5-doctype-book[{backend}/{doctype}]\nifdef::doctype-article[article]\n",
        );
        assert!(html.contains("<p>html5/book</p>"), "{html}");
        assert!(!html.contains("article"), "{html}");
    }

    #[test]
    fn section_ids_follow_the_id_policy() {
        let html = render(
            "= Doc\n:toc:\n:sectids!:\n\n== First\n\n:sectids:\n:idprefix: s-\n:idseparator:\n\n\
             == Two Words\n\n== Two Words\n\n<<s-twowords2>>\n",
        );
        // Like Ruby, a section without an id links its TOC entry to `#`.
        assert!(html.contains("<li><a href=\"#\">First</a></li>"), "{html}");
        assert!(
            html.contains("<li><a href=\"#s-twowords2\">Two Words</a></li>"),
            "{html}"
        );
        assert!(html.contains("<h2>First</h2>"), "{html}");
        assert!(
            html.contains("<h2 id=\"s-twowords\">Two Words</h2>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"#s-twowords2\">Two Words</a>"),
            "{html}"
        );
    }

    #[test]
    fn manual_pages_render_the_name_section_after_the_title() {
        let html = render(
            "= git-foo(1)\n:doctype: manpage\n:toc:\n\n== NAME\n\n\
             git-foo, git-bar - does <b>it</b> & {doctype}\n\n== SYNOPSIS\n\n*git foo*\n",
        );
        assert!(
            html.contains(
                "<h1>git-foo(1) Manual Page</h1>\n<section class=\"sect1\">\n\
                 <h2 id=\"_name\">NAME</h2>\n<p>git-foo, git-bar - does <b>it</b> & manpage</p>\n\
                 </section>\n<nav id=\"toc\" class=\"toc\">"
            ),
            "{html}"
        );
        // The TOC lists the body's sections only.
        assert_eq!(html.matches("href=\"#_name\"").count(), 0, "{html}");
        assert!(
            html.contains("<h2 id=\"_synopsis\">SYNOPSIS</h2>"),
            "{html}"
        );
    }

    #[test]
    fn manual_page_name_titles_follow_the_first_section() {
        // Uppercase when the first section's converted title is. Unlike
        // Ruby, markup and character references keep their case.
        let html = render(
            "= x(1)\n:doctype: manpage\n\n[[t]]\n== Name of <<t>> &amp;\n\nx - y\n\n== DESC\n",
        );
        assert!(
            html.contains("<h2 id=\"_name_of_t\">NAME OF <a href=\"#t\">[T]</a> &amp;</h2>"),
            "{html}"
        );
        let html = render("= x(1)\n:doctype: manpage\n\n== Name\n\nx - y\n\n== Desc\n");
        assert!(html.contains("<h2 id=\"_name\">Name</h2>"), "{html}");
        // Header attributes name the page; the definition protected the value.
        let html = render(
            "= x(1)\n:doctype: manpage\n:manname: z\n:manpurpose: <b>p</b>\n:manname-title: Nom\n",
        );
        assert!(
            html.contains("<section class=\"sect1\">\n<h2>Nom</h2>\n<p>z - &lt;b&gt;p&lt;/b&gt;</p>\n</section>"),
            "{html}"
        );
        // The `title` attribute is Ruby's doctitle, even over the document
        // title (its value is inserted as stored).
        let html = render(
            "= cmd(1)\n:doctype: manpage\n:title: Other &amp; <b>x</b>\n\n== NAME\n\ncmd - does\n",
        );
        assert!(
            html.contains("<h1>Other &amp;amp; &lt;b&gt;x&lt;/b&gt; Manual Page</h1>"),
            "{html}"
        );
        // Without a title, Ruby's doctitle is the first section's title.
        let html = render(":doctype: manpage\n\n== NAME\n\nx - y\n\n== Synopsis\n");
        assert!(html.contains("<h1>Synopsis Manual Page</h1>\n<section class=\"sect1\">\n<h2 id=\"_name\">NAME</h2>"), "{html}");
        // A nonconforming NAME section stays in the body.
        let html = render("= x(1)\n:doctype: manpage\n\n== NAME\n\nx y\n");
        assert!(html.contains("<h1>x(1) Manual Page</h1>\n<section class=\"sect1\">\n<h2 id=\"_name_2\">NAME</h2>\n<p>x y</p>"), "{html}");
    }

    #[test]
    fn block_reftext_preserves_early_values_and_uses_only_cqr() {
        let html = render("[[here,*{counter:n}* \\{n} link:p[{counter:n}] <x>]]\nBody {counter:n}\n\n<<here>> / <<here>>");
        assert!(html.contains("Body 3</p>"), "{html}");
        assert_eq!(
            html.matches(r##"<a href="#here"><strong>1</strong> {n} link:p[2] &lt;x&gt;</a>"##)
                .count(),
            2,
            "{html}"
        );
        let empty = render(":attribute-missing: drop-line\n\n[[here,{missing}]]\nBody\n\n<<here>>");
        assert!(empty.contains(r##"<a href="#here">[here]</a>"##), "{empty}");
        let header = render("[[here,<b>{counter:n}</b>]]\n= H\n\n{reftext}\n\n<<here>>");
        assert!(header.contains("<p><b>1</b></p>"), "{header}");
        assert!(
            header.contains(r##"<a href="#here">&lt;b&gt;1&lt;/b&gt;</a>"##),
            "{header}"
        );
    }

    #[test]
    fn xref_labels_use_titles_and_reftext_formatted_per_reference() {
        let html = render("See <<t>>.\n\n[[t]]\n.Ж *T* https://x.org[site]\n----\nx\n----\n\n[[b,[.r\\{x}]#R#]]\npara\n\n:x: 1\n\n<<b>>\n\n:x: 2\n\n<<b>> <<none>>");
        // A borrowed title keeps formatting but drops link tags (DropAnchorRx).
        assert!(
            html.contains(r##"<a href="#t">Ж <strong>T</strong> site</a>"##),
            "{html}"
        );
        assert!(
            html.contains(r##"<a href="#b"><span class="r1">R</span></a>"##),
            "{html}"
        );
        assert!(
            html.contains(r##"<a href="#b"><span class="r2">R</span></a>"##),
            "{html}"
        );
        assert!(html.contains(r##"<a href="#none">[none]</a>"##), "{html}");
    }

    #[test]
    fn stateful_block_titles_render_shared_counters_and_skip_passthrough_titles() {
        let html = render(".A {counter:example-number}\n====\nBody {counter:example-number}\n====\n\n[[here]]\n.B {counter:example-number}\n====\nBody {counter:example-number}\n====");
        assert!(html.contains("Example 1. A 2</div>"), "{html}");
        assert!(html.contains("Example 2. B 3</div>"), "{html}");
        assert_eq!(html.matches("<p>Body 3</p>").count(), 2, "{html}");
        for anchor in ["", "[[here]]\n"] {
            let html = render(&format!(
                "{anchor}.Hidden {{set:x:yes}}\n[pass]\n<b>Raw</b>\n\n== S {{x}}\n\n{{x}}"
            ));
            assert!(!html.contains("Hidden"), "{html}");
            assert!(html.contains("<b>Raw</b>"), "{html}");
            assert!(html.contains("<p>{x}</p>"), "{html}");
            assert!(
                html.contains(if anchor.is_empty() {
                    ">S {x}</h2>"
                } else {
                    ">S yes</h2>"
                }),
                "{html}"
            );
        }
    }

    #[test]
    fn stateful_headings_render_cached_sections_and_conversion_time_doctitle() {
        let html = render("= H {counter:n}\n\n== S {counter:n}\n\n<<_s_2>> {counter:n}\n\n== More {counter:n}\n\n{counter:n}");
        assert!(html.contains("<h1>H 2</h1>"), "{html}");
        assert!(html.contains(r#"<h2 id="_s_2">S 2</h2>"#), "{html}");
        assert!(html.contains(r##"<a href="#_s_2">S 2</a> 3"##), "{html}");
        assert!(html.contains(r#"<h2 id="_more_3">More 3</h2>"#), "{html}");
        assert!(html.contains("<p>4</p>"), "{html}");
    }

    #[test]
    fn stateful_body_renders_counters_late_passes_and_replayed_declarations() {
        let html = render(":n: 1\n\n{counter:n} pass:a[{counter:n}] {n}\n\n:n: 1\n\n{counter:n} {set:x:<b>X</b>}{x}\n\nlink:pass:a[{counter:n}][]");
        assert!(html.contains("<p>2 3 2</p>"), "{html}");
        assert!(html.contains("<p>2 &lt;b&gt;X&lt;/b&gt;</p>"), "{html}");
        assert!(html.contains(r#"<a href="3" class="bare">4</a>"#), "{html}");
    }

    #[test]
    fn stateful_definitions_render_neutral_parts_and_body_replay() {
        let html = render(":v: pass:q,a[[.{counter:n}]*{counter:n}*]\n:l: pass:n[link:pass:a[{counter:n}][]]\n\n{v} {l} {n}\n\n:w: {counter:n}\n\n{w} {n}");
        assert!(html.contains(r#"<strong class="1">2</strong>"#), "{html}");
        assert!(
            html.contains(r#"<a href="3" class="bare">4</a> 4"#),
            "{html}"
        );
        assert!(html.contains("<p>5 4</p>"), "{html}");
    }

    #[test]
    fn repeated_link_normal_renders_protected_text_raw_parts_and_breaks() {
        let html = render(":v: pass:[+*bold*+]\n:r: pass:[+++<b>raw</b>+++]\n\nlink:https://e['{v}',role=x] link:https://e['{r}',role=x] link:https://e['end +',role=x]");
        assert!(html.contains(r#"class="x">*bold*</a>"#), "{html}");
        assert!(html.contains(r#"class="x"><b>raw</b></a>"#), "{html}");
        assert!(html.contains(r#"class="x">end<br></a>"#), "{html}");
    }

    #[test]
    fn metadata_missing_policies_preserve_enclosing_formatting_and_link_exceptions() {
        let html = render(":attribute-missing: drop-line\n\nBefore [.red{missing}]*Text* link:https://e['\\{missing}',role=x] link:https://e[Label,title='\\{missing}'] after");
        assert!(html.contains("Before <strong>Text</strong>"), "{html}");
        assert!(html.contains("class=\"bare x\">https://e</a>"), "{html}");
        assert!(
            html.contains("title=\"{missing}\">Label</a> after"),
            "{html}"
        );
    }

    #[test]
    fn ordinary_post_replacements_render_attribute_breaks_and_local_options() {
        let html = render(":v: one + \\\n two\n\n{v}\n\n[%hardbreaks]\nЖ\nБ +\n\nthree\nfour");
        assert!(html.contains("<p>one<br> two</p>"), "{html}");
        assert!(html.contains("<p>Ж<br> Б +</p>"), "{html}");
        assert!(html.contains("<p>three four</p>"), "{html}");
        let html = render("[verse%hardbreaks]\n____\nЖ\nБ +\n____");
        assert!(html.contains("Ж<br>\nБ +"), "{html}");
    }

    #[test]
    fn shared_attribute_stage_renders_ordered_protection_and_definition_escapes() {
        let html = render(":x: Value\n:v: {cpp} \\{x} {x\\}\n:protected: pass:a,c[{cpp}]\n:raw: pass:c,a[{cpp}]\n\n{v} / {protected} / {raw} / pass:a,c[{cpp}]");
        assert!(
            html.contains("C&#43;&#43; {x} {x} / C&#43;&#43; / C&#43;&#43; / C&amp;#43;&amp;#43;"),
            "{html}"
        );
        let html = render(":attribute-missing: drop-line\n:v: before {missing} after\n\nFirst {v} pass:a[before {missing} after] last");
        assert!(html.contains("<p>First   last</p>"), "{html}");
    }

    #[test]
    fn ordinary_attributes_render_escapes_intrinsic_entities_and_missing_policies() {
        let html = render(r"{cpp} \{cpp} {missing} {amp}copy; {asterisk}literal{asterisk}");
        assert!(
            html.contains("C&#43;&#43; {cpp} {missing} &copy; *literal*"),
            "{html}"
        );
        let html = render(":attribute-missing: drop-line\n\nfirst\ndiscard {missing}\nlast");
        assert!(html.contains("<p>first last</p>"), "{html}");
        assert!(!html.contains("discard"), "{html}");
    }

    #[test]
    fn renders_heading_and_paragraph() {
        let html = render("= Title\n\nHi *there*");
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<strong>there</strong>"));
    }

    #[test]
    fn resolves_attribute_reference_to_its_value() {
        let html = render(":product: Adoctra\n\nUse {product}.");
        assert!(html.contains("<p>Use Adoctra.</p>"), "got: {html}");
    }

    #[test]
    fn missing_attribute_falls_back_to_literal() {
        let html = render("Use {nope} here.");
        assert!(html.contains("Use {nope} here."), "got: {html}");
    }

    #[test]
    fn renders_monospace_mark_super_and_subscript() {
        let html = render("A `code`, #hot#, E=mc^2^, H~2~O.");
        assert!(html.contains("<code>code</code>"), "got: {html}");
        assert!(html.contains("<mark>hot</mark>"), "got: {html}");
        assert!(html.contains("mc<sup>2</sup>"), "got: {html}");
        assert!(html.contains("H<sub>2</sub>O"), "got: {html}");
    }

    #[test]
    fn monospace_renders_nested_markup() {
        let html = render("Run `*bold* code`.");
        assert!(
            html.contains("<code><strong>bold</strong> code</code>"),
            "got: {html}"
        );
    }

    #[test]
    fn renders_link_macro_with_text() {
        let html = render("See link:https://example.org[the site].");
        assert!(
            html.contains("<a href=\"https://example.org\">the site</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn bare_autolink_gets_the_bare_class() {
        let html = render("Bare https://example.org now.");
        assert!(
            html.contains("<a href=\"https://example.org\" class=\"bare\">https://example.org</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn link_text_keeps_inline_markup() {
        let html = render("link:https://h[*bold* text]");
        assert!(
            html.contains("<a href=\"https://h\"><strong>bold</strong> text</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn mailto_macro_renders_scheme_in_href() {
        let html = render("Mail mailto:me@x.io[me].");
        assert!(
            html.contains("<a href=\"mailto:me@x.io\">me</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn xref_with_text_renders_internal_link() {
        let html = render("See <<sec,Section Two>>.");
        assert!(
            html.contains("<a href=\"#sec\">Section Two</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn textless_xref_to_unknown_id_renders_bracketed_id() {
        // An *unresolved* textless `<<id>>` falls back to `[id]` (still inside
        // the anchor), matching asciidoctor.
        let html = render("See <<sec>>.");
        assert!(html.contains("<a href=\"#sec\">[sec]</a>"), "got: {html}");
    }

    #[test]
    fn xref_macro_renders_internal_link() {
        let html = render("See xref:sec[Mac].");
        assert!(html.contains("<a href=\"#sec\">Mac</a>"), "got: {html}");
    }

    #[test]
    fn inline_anchor_renders_empty_a_with_id() {
        // An inline `[[id]]` renders as an empty `<a id>` in place; the reftext is
        // not shown here (it only feeds a textless xref). Matches asciidoctor.
        let html = render("See the [[point,the Important Part]]here.");
        assert!(
            html.contains("See the <a id=\"point\"></a>here."),
            "got: {html}"
        );
    }

    #[test]
    fn anchor_macro_renders_empty_a_with_id() {
        let html = render("See anchor:point[] the part.");
        assert!(
            html.contains("See <a id=\"point\"></a> the part."),
            "got: {html}"
        );
    }

    #[test]
    fn xref_resolves_to_an_inline_anchor() {
        // `<<point>>` to an inline `[[point,…]]` renders the anchor's reftext.
        let html = render("Go to <<point>>.\n\nSee the [[point,the Important Part]]here.");
        assert!(
            html.contains("<a href=\"#point\">the Important Part</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn section_heading_renders_with_auto_id() {
        let html = render("== Hello World\n\nbody");
        assert!(
            html.contains("<h2 id=\"_hello_world\">Hello World</h2>"),
            "got: {html}"
        );
    }

    #[test]
    fn doctitle_override_renders_once_and_resolves_forward_references() {
        let html = render("= Original\n:doctitle: See <<_target>>\n\n== Target");
        assert!(
            html.contains("<h1>See <a href=\"#_target\">Target</a></h1>"),
            "{html}"
        );
        assert_eq!(html.matches("<h1>").count(), 1);
        assert!(!html.contains("Original"));
        let html = render(":doctitle: *Only*\n\nBody");
        assert!(html.contains("<h1><strong>Only</strong></h1>"), "{html}");
    }

    #[test]
    fn doctitle_has_no_id() {
        // The level-0 document title is not a section, so it carries no id.
        let html = render("= Doc Title\n\nbody");
        assert!(html.contains("<h1>Doc Title</h1>"), "got: {html}");
    }

    #[test]
    fn resolved_xref_renders_section_title() {
        let html = render("== Section Two\n\nSee <<_section_two>>.");
        assert!(
            html.contains("<a href=\"#_section_two\">Section Two</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn text_is_html_escaped_by_the_backend() {
        // The model keeps text literal; escaping is the backend's job.
        let html = render("1 < 2 & 3");
        assert!(html.contains("1 &lt; 2 &amp; 3"), "got: {html}");
    }

    #[test]
    fn renders_unordered_list() {
        let html = render("* one\n* two");
        assert!(html.contains("<ul>"), "got: {html}");
        assert!(html.contains("<li>one</li>"), "got: {html}");
        assert!(html.contains("<li>two</li>"), "got: {html}");
        assert!(html.contains("</ul>"), "got: {html}");
    }

    #[test]
    fn dash_list_also_renders_ul() {
        let html = render("- a\n- b");
        assert!(html.contains("<ul>"), "got: {html}");
    }

    #[test]
    fn renders_ordered_list() {
        let html = render(". first\n. second");
        assert!(html.contains("<ol class=\"arabic\">"), "got: {html}");
        assert!(html.contains("<li>first</li>"), "got: {html}");
        assert!(html.contains("</ol>"), "got: {html}");
    }

    #[test]
    fn explicit_numbered_list_renders_as_ol() {
        // `1.`/`2.` reuse the ordered-list node, so they render like `.`.
        let html = render("1. first\n2. second");
        assert!(html.contains("<ol class=\"arabic\">"), "got: {html}");
        assert!(html.contains("<li>first</li>"), "got: {html}");
        assert!(html.contains("</ol>"), "got: {html}");
    }

    #[test]
    fn list_item_keeps_inline_markup() {
        let html = render("* a *b*");
        assert!(
            html.contains("<li>a <strong>b</strong></li>"),
            "got: {html}"
        );
    }

    #[test]
    fn nested_list_renders_inside_parent_li() {
        let html = render("* one\n** a\n** b\n* two");
        // Two <ul> levels; the nested one opens inside the first item.
        assert_eq!(html.matches("<ul>").count(), 2, "got: {html}");
        // A nested block opens on its own line, after the item's principal text.
        assert!(html.contains("<li>one\n<ul>"), "got: {html}");
        assert!(html.contains("<li>a</li>"), "got: {html}");
        assert!(html.contains("<li>b</li>"), "got: {html}");
        assert!(html.contains("<li>two</li>"), "got: {html}");
    }

    #[test]
    fn nested_ordered_under_unordered() {
        // A unique marker nests across kinds: `. b` becomes an <ol> in the <li>.
        let html = render("* a\n. b");
        assert!(html.contains("<ul>"), "got: {html}");
        assert!(html.contains("<li>a\n<ol class=\"arabic\">"), "got: {html}");
        assert!(html.contains("<li>b</li>"), "got: {html}");
    }

    #[test]
    fn empty_line_comment_guards_render_nothing() {
        // Ruby's `#{guard}<b class="conum">`: the guard "" of an empty
        // `line-comment` adds no text, in the default and custom-subs paths;
        // `<!--N-->` stays text.
        let html = render(
            "[source,line-comment=]\n----\na <1> <2>\nb <!--3-->\nc // <4>\n----\n\n[subs=+quotes,line-comment=]\n----\n*d* <5>\n----",
        );
        assert!(html.contains("<code>a <b class=\"conum\">(1)</b> <b class=\"conum\">(2)</b>\nb &lt;!--3--&gt;\nc // <b class=\"conum\">(4)</b></code>"), "{html}");
        assert!(
            html.contains(
                "<pre class=\"listing\"><strong>d</strong> <b class=\"conum\">(5)</b></pre>"
            ),
            "{html}"
        );
    }

    #[test]
    fn callouts_render_conums_and_callout_lists() {
        let html = render(
            "[source,ruby]\n----\nx # <1> <2>\ny <!--3-->\n----\n[.r]\n<1> one\n<2> two\n<3> three",
        );
        assert!(html.contains("x # <b class=\"conum\">(1)</b> <b class=\"conum\">(2)</b>\ny &lt;!--<b class=\"conum\">(3)</b>--&gt;</code></pre>"), "{html}");
        assert!(
            html.contains(
                "<ol class=\"colist arabic r\">\n<li>one</li>\n<li>two</li>\n<li>three</li>\n</ol>"
            ),
            "{html}"
        );
        let html = render(":icons: font\n\n----\nx // <1>\n----");
        assert!(
            html.contains("x <i class=\"conum\" data-value=\"1\"></i><b>(1)</b>"),
            "{html}"
        );
        // Like Ruby, the callout list shows the same icons beside its text.
        let html = render(":icons: font\n\n----\nx // <1>\n----\n<1> one\n+\nmore");
        assert!(html.contains("<ol class=\"colist arabic icons\">\n<li><span class=\"colist-icon\"><i class=\"conum\" data-value=\"1\"></i><b>1</b></span><div>one\n<p>more</p>\n</div></li>"), "{html}");
        let html = render(":icons:\n\n....\nx <1>\n....\n<1> one");
        assert!(
            html.contains("x <img src=\"./images/icons/callouts/1.png\" alt=\"1\">"),
            "{html}"
        );
        assert!(html.contains("<li><span class=\"colist-icon\"><img src=\"./images/icons/callouts/1.png\" alt=\"1\"></span><div>one</div></li>"), "{html}");
        // Each block takes the `icons` mode where it converts, like Ruby.
        let html = render("----\na <1>\n----\n<1> one\n\n:icons: font\n\n----\nb <1>\n----\n<1> two\n\n:icons!:\n\n----\nc <1>\n----\n<1> three");
        assert!(html.contains("<pre class=\"listing\">a <b class=\"conum\">(1)</b></pre>\n<ol class=\"colist arabic\">"), "{html}");
        assert!(html.contains("<pre class=\"listing\">b <i class=\"conum\" data-value=\"1\"></i><b>(1)</b></pre>\n<ol class=\"colist arabic icons\">"), "{html}");
        assert!(html.contains("<pre class=\"listing\">c <b class=\"conum\">(1)</b></pre>\n<ol class=\"colist arabic\">\n<li>three</li>"), "{html}");
        // Image icons sit on the middle of the line, like Ruby's `img` rule.
        assert!(STYLESHEET.contains("pre img { vertical-align: middle; }"));
        // As Asciidoctor's stylesheet: a plain mark is not drawn as a badge.
        assert!(STYLESHEET.contains(".conum[data-value]::after { content: attr(data-value); }"));
        assert!(STYLESHEET.contains(".conum"));
    }

    #[test]
    fn block_subs_render_selected_substitutions() {
        let html = render(":v: 1.0 <b>\n\n[subs=none]\n*p* {v} <i>\n\n[subs=quotes]\n*q* {v}\n\n[source,java,subs=\"attributes+\"]\n----\nx = \"{v}\"; // <1>\n----\n<1> one\n\n[subs=\"+quotes\"]\n....\n*l* <!--1-->\n....\n\n[subs=attributes]\n++++\n<u>{v}</u>\n++++\n\n[verse,subs=none]\n____\n*v*\n____\n\n[subs=callouts]\n----\nraw <1>\n----");
        assert!(html.contains("<p>*p* {v} <i></p>"), "{html}");
        assert!(html.contains("<p><strong>q</strong> {v}</p>"), "{html}");
        // Ruby escapes the expanded value again (attributes before specials).
        assert!(html.contains("<code class=\"language-java\" data-lang=\"java\">x = \"1.0 &amp;lt;b&amp;gt;\"; // <b class=\"conum\">(1)</b></code>"), "{html}");
        assert!(html.contains("<pre class=\"literalblock\"><strong>l</strong> &lt;!--<b class=\"conum\">(1)</b>--&gt;</pre>"), "{html}");
        // A passthrough stays unwrapped and raw.
        assert!(html.contains("\n<u>1.0 &lt;b&gt;</u>\n"), "{html}");
        assert!(html.contains("<pre class=\"verse\">*v*</pre>"), "{html}");
        // Callouts before special characters leave the raw mark.
        assert!(
            html.contains("<pre class=\"listing\">raw <1></pre>"),
            "{html}"
        );
        let html = render(":icons: font\n\n[subs=+quotes]\n----\n*x* // <1>\n----");
        assert!(
            html.contains("<strong>x</strong> <i class=\"conum\" data-value=\"1\"></i><b>(1)</b>"),
            "{html}"
        );
        let html = render(":icons:\n:iconsdir: i\n\n[subs=+quotes]\n----\n# <1>\n----");
        assert!(
            html.contains("<pre class=\"listing\"><img src=\"i/callouts/1.png\" alt=\"1\"></pre>"),
            "{html}"
        );
    }

    #[test]
    fn ordered_styles_checklists_and_description_lists() {
        let html = render(". a\n.. b\n\nc. x\nd. y\n\n[%reversed,start=3]\n. z");
        assert!(
            html.contains("<ol class=\"loweralpha\" type=\"a\">"),
            "{html}"
        );
        // A lettered marker gives Ruby's style without the `type` keyword.
        assert!(
            html.contains("<ol class=\"loweralpha\">\n<li>x</li>"),
            "{html}"
        );
        assert!(
            html.contains("<ol class=\"arabic\" start=\"3\" reversed>"),
            "{html}"
        );
        let html = render("* [x] done\n* [ ] todo\n* plain");
        assert!(html.contains("<ul class=\"checklist\">\n<li>&#10003; done</li>\n<li>&#10063; todo</li>\n<li>plain</li>"), "{html}");
        // Font icons follow the `icons` mode where the checklist converts,
        // including a body entry after the header.
        let html = render("* [x] a\n\n:icons: font\n\n* [x] b\n* [ ] c");
        assert!(html.contains("<li>&#10003; a</li>"), "{html}");
        assert!(html.contains("<li><i class=\"fa fa-check-square-o\"></i> b</li>\n<li><i class=\"fa fa-square-o\"></i> c</li>"), "{html}");
        let html = render("[#d.r]\nCPU:: The *brain*\nA::\nB:: shared\n+\n----\nx\n----");
        assert!(html.contains("<dl id=\"d\" class=\"r\">\n<dt class=\"hdlist1\">CPU</dt>\n<dd>\n<p>The <strong>brain</strong></p>\n</dd>\n<dt class=\"hdlist1\">A</dt>\n<dt class=\"hdlist1\">B</dt>\n<dd>\n<p>shared</p>\n<pre class=\"listing\">x</pre>\n</dd>\n</dl>"), "{html}");
        let html = render("[horizontal,labelwidth=25]\nA:: one");
        // Each entry is a `<div>` row; Ruby's `<col>` widths are variables.
        assert!(html.contains("<dl class=\"hdlist\" style=\"--adoctra-hdlist-labelwidth: 25%;\">\n<div>\n<dt>A</dt>\n<dd>\n<p>one</p>\n</dd>\n</div>\n</dl>"), "{html}");
        let html = render("[horizontal%strong,itemwidth=60]\nA::\nB:: two\nC::");
        assert!(html.contains("<dl class=\"hdlist\" style=\"--adoctra-hdlist-itemwidth: 60%;\">\n<div>\n<dt class=\"strong\">A</dt>\n<dt class=\"strong\">B</dt>\n<dd>\n<p>two</p>\n</dd>\n</div>\n<div>\n<dt class=\"strong\">C</dt>\n<dd>\n</dd>\n</div>\n</dl>"), "{html}");
        let html = render("[qanda]\nWhy?:: Because");
        assert!(
            html.contains(
                "<ol class=\"qanda\">\n<li>\n<p><em>Why?</em></p>\n<p>Because</p>\n</li>\n</ol>"
            ),
            "{html}"
        );
        assert!(STYLESHEET.contains("dl.hdlist"));
    }

    #[test]
    fn continuation_paragraph_renders_inside_li() {
        // `+` attaches a paragraph block; it renders inside the <li>, after the
        // item's principal text (the same recursion that renders a sublist).
        let html = render("* one\n+\nattached\n* two");
        assert!(html.contains("<li>one\n<p>attached</p>"), "got: {html}");
        assert!(html.contains("<li>two</li>"), "got: {html}");
    }

    #[test]
    fn continuation_listing_renders_inside_li() {
        let html = render("* one\n+\n----\ncode\n----");
        assert!(
            html.contains("<li>one\n<pre class=\"listing\">code</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn multi_line_item_text_folds_into_one_li() {
        // A wrapped line folds into the item's text (one <li>, no extra item).
        let html = render("* one\n  two");
        assert_eq!(html.matches("<li>").count(), 1, "got: {html}");
        assert!(html.contains("two</li>"), "got: {html}");
    }

    #[test]
    fn a_listing_with_custom_subs_keeps_its_own_typographic_characters() {
        // Ruby writes a listing's own `…` as is; only the characters its
        // stages generate (replacements, typographic quotes) are entities.
        let html = render(
            "[source,java,subs=\"specialchars,replacements\"]\n----\nf(…) and ... (C)\n----",
        );
        assert!(
            html.contains(">f(…) and &#8230;&#8203; &#169;</code>"),
            "got: {html}"
        );
        // The same text in a paragraph keeps the backend's entity encoding.
        assert!(render("f(…)").contains("<p>f(&#8230;)</p>"));
    }

    #[test]
    fn typographic_replacements_render_as_numeric_entities() {
        // The HTML backend encodes the resolved typographic chars as numeric
        // character references, matching asciidoctor.
        let html = render("(C) (R) (TM)");
        assert!(html.contains("<p>&#169; &#174; &#8482;</p>"), "got: {html}");

        let html = render("A -- B and word--word");
        assert!(
            html.contains("<p>A&#8201;&#8212;&#8201;B and word&#8212;&#8203;word</p>"),
            "got: {html}"
        );

        let html = render("Wait... it's done");
        assert!(
            html.contains("<p>Wait&#8230;&#8203; it&#8217;s done</p>"),
            "got: {html}"
        );

        // Arrows, including the `<=>` -> `<` + `⇒` precedence (the `<` then
        // escapes to `&lt;`).
        let html = render("-> => <- <= and <=>");
        assert!(
            html.contains("<p>&#8594; &#8658; &#8592; &#8656; and &lt;&#8658;</p>"),
            "got: {html}"
        );
    }

    #[test]
    fn escaped_replacement_renders_literally() {
        let html = render("escaped \\(C) and \\-> here");
        assert!(
            html.contains("<p>escaped (C) and -&gt; here</p>"),
            "got: {html}"
        );
    }

    #[test]
    fn anchored_paragraph_renders_id_attribute() {
        let html = render("[[pa]]\nHello.");
        assert!(html.contains("<p id=\"pa\">Hello.</p>"), "got: {html}");
    }

    #[test]
    fn xref_to_anchor_reftext_renders_reftext() {
        let html = render("[[pa,The Para]]\nHi.\n\nSee <<pa>>.");
        assert!(html.contains("<a href=\"#pa\">The Para</a>"), "got: {html}");
    }

    #[test]
    fn explicit_anchor_on_section_overrides_auto_id() {
        // `[[custom]]` replaces the auto id `_real_title` on the <h2>.
        let html = render("[[custom]]\n== Real Title\n\nbody");
        assert!(
            html.contains("<h2 id=\"custom\">Real Title</h2>"),
            "got: {html}"
        );
    }

    /// A quote in a role, id, target or link field would end the attribute;
    /// unlike Ruby, which writes it as is, every attribute encodes it.
    #[test]
    fn quote_in_attribute_values_is_encoded() {
        for (src, want) in [
            ("[.a\"b]\nt", r#"<p class="a&quot;b">t</p>"#),
            ("[#a\"b]\nt", r#"<p id="a&quot;b">t</p>"#),
            (
                "[.a\"b]\n----\nx\n----",
                r#"<pre class="listing a&quot;b">"#,
            ),
            ("[.a\"b]\n* x", r#"<ul class="a&quot;b">"#),
            ("[.a\"b]#x#", r#"<span class="a&quot;b">x</span>"#),
            (
                "[source,\"a\\\"b\"]\n----\nx\n----",
                r#"data-lang="a&quot;b""#,
            ),
            (
                "link:a\"b[t,role=r\"s,title=t\"u,window=w\"x]",
                r#"<a href="a&quot;b" class="r&quot;s" title="t&quot;u" target="w&quot;x">"#,
            ),
            ("<<a\"b,t>>", r##"<a href="#a&quot;b">t</a>"##),
            (
                "image:x\"y.png[title=a\"b,link=u\"v,role=r\"s,width=1\"]",
                r#"<span class="image r&quot;s"><a class="image" href="u&quot;v"><img src="x&quot;y.png" alt="x&quot;y" width="1&quot;" title="a&quot;b"></a></span>"#,
            ),
            (
                ":icons: font\n\nicon:a\"b[size=2\"x,title=t\"u]",
                r#"<i class="fa fa-a&quot;b fa-2&quot;x" title="t&quot;u"></i>"#,
            ),
        ] {
            let html = render(src);
            assert!(html.contains(want), "{src:?}: {html}");
        }
    }

    /// An entity reference in a role or a listing language stays literal:
    /// unlike Ruby, which writes it raw (so the browser decodes it), the `&`
    /// is encoded (intentional difference, see compatibility.adoc).
    #[test]
    fn entity_reference_in_attribute_values_stays_literal() {
        for (src, want) in [
            ("[.&mp;]\n}", r#"<p class="&amp;mp;">}</p>"#),
            (
                "```&mp;\nx\n```",
                r#"<code class="language-&amp;mp;" data-lang="&amp;mp;">"#,
            ),
        ] {
            let html = render(src);
            assert!(html.contains(want), "{src:?}: {html}");
        }
    }

    #[test]
    fn shorthand_id_and_role_render_on_paragraph() {
        let html = render("[#intro.lead]\nHello.");
        assert!(
            html.contains("<p id=\"intro\" class=\"lead\">Hello.</p>"),
            "got: {html}"
        );
    }

    #[test]
    fn shorthand_role_only_renders_class_without_id() {
        let html = render("[.lead.big]\nHello.");
        assert!(
            html.contains("<p class=\"lead big\">Hello.</p>"),
            "got: {html}"
        );
    }

    #[test]
    fn shorthand_id_only_renders_id_without_class() {
        let html = render("[#intro]\nHello.");
        assert!(html.contains("<p id=\"intro\">Hello.</p>"), "got: {html}");
    }

    #[test]
    fn shorthand_role_appends_to_listing_base_class() {
        let html = render("[.numbered]\n----\nx = 1\n----");
        assert!(
            html.contains("<pre class=\"listing numbered\">"),
            "got: {html}"
        );
    }

    #[test]
    fn shorthand_role_on_section_renders_class_on_section() {
        // Like Ruby's `<div class="sect1 notice">`: roles on the section, the id
        // on its heading.
        let html = render("[.notice]\n== Hello World\n\nbody");
        assert!(
            html.contains(
                "<section class=\"sect1 notice\">\n<h2 id=\"_hello_world\">Hello World</h2>\n<p>body</p>\n</section>"
            ),
            "got: {html}"
        );
        // A part keeps them on its `sect0` heading, without a wrapper.
        let html = render("Intro\n\n[.notice]\n= Part\n\n== Chapter");
        assert!(
            html.contains(
                "<h1 id=\"_part\" class=\"sect0 notice\">Part</h1>\n<section class=\"sect1\">"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn checklist_keeps_its_style_after_the_checklist_class() {
        // Ruby's wrapper is `ulist checklist <style> <role>`.
        let html = render("[e.r]\n* [ ] n");
        assert!(html.contains(r#"<ul class="checklist e r">"#), "{html}");
    }

    #[test]
    fn shorthand_role_renders_on_list() {
        let html = render("[.compact]\n* one\n* two");
        assert!(html.contains("<ul class=\"compact\">"), "got: {html}");
    }

    #[test]
    fn source_listing_renders_highlight_code_with_language() {
        let html = render("[source,ruby]\n----\nputs 1\n----");
        assert!(
            html.contains(
                "<pre class=\"highlight\"><code class=\"language-ruby\" data-lang=\"ruby\">puts 1</code></pre>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn source_listing_without_language_omits_code_class() {
        let html = render("[source]\n----\nputs 1\n----");
        assert!(
            html.contains("<pre class=\"highlight\"><code>puts 1</code></pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn source_listing_role_appends_to_highlight_class() {
        let html = render("[source,ruby,role=numbered]\n----\nx\n----");
        assert!(
            html.contains("<pre class=\"highlight numbered\"><code class=\"language-ruby\""),
            "got: {html}"
        );
    }

    #[test]
    fn source_listing_id_renders_on_pre() {
        let html = render("[source#snip,ruby]\n----\nx\n----");
        assert!(
            html.contains("<pre class=\"highlight\" id=\"snip\"><code class=\"language-ruby\""),
            "got: {html}"
        );
    }

    #[test]
    fn listing_without_source_style_is_unchanged() {
        let html = render("----\nx = 1\n----");
        assert!(
            html.contains("<pre class=\"listing\">x = 1</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn standalone_document_has_head_metadata_header_and_footer_like_ruby() {
        let html = render_standalone(
            "[#top.big]\n= The *Doc* (C)\nJohn O'Doe <john@example.com>; Jane -- Roe\n\
             v1.2, 2020-01-01: A <remark>\n:toc: left\n:description: D & \"q\"\n\
             :keywords: a, b\n:copyright: (C) Me\n:app-name: App\n:lang: ru\n\
             :favicon: img/icon.png\n\n== Section\n\nText footnote:[Note].\n",
        );
        let head = html.split("<style>").next().unwrap();
        assert_eq!(
            head,
            "<!DOCTYPE html>\n<html lang=\"ru\">\n<head>\n<meta charset=\"UTF-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
             <meta name=\"generator\" content=\"adoctra 0.1.0\">\n\
             <meta name=\"application-name\" content=\"App\">\n\
             <meta name=\"description\" content=\"D &amp; &quot;q&quot;\">\n\
             <meta name=\"keywords\" content=\"a, b\">\n\
             <meta name=\"author\" content=\"John O&#8217;Doe, Jane&#8201;&#8212;&#8201;Roe\">\n\
             <meta name=\"copyright\" content=\"(C) Me\">\n\
             <link rel=\"icon\" type=\"image/png\" href=\"img/icon.png\">\n\
             <title>The Doc &#169;</title>\n"
                .replace("0.1.0", env!("CARGO_PKG_VERSION"))
        );
        let body = html.split("</head>\n").nth(1).unwrap();
        assert!(
            body.starts_with(
                "<body id=\"top\" class=\"article toc2 toc-left big\">\n<header id=\"header\">\n\
                 <h1>The <strong>Doc</strong> &#169;</h1>\n<div class=\"details\">\n\
                 <span id=\"author\" class=\"author\">John O&#8217;Doe</span><br>\n\
                 <span id=\"email\" class=\"email\"><a href=\"mailto:john@example.com\">john@example.com</a></span><br>\n\
                 <span id=\"author2\" class=\"author\">Jane&#8201;&#8212;&#8201;Roe</span><br>\n\
                 <span id=\"revnumber\">version 1.2,</span>\n<span id=\"revdate\">2020-01-01</span>\n\
                 <br><span id=\"revremark\">A &lt;remark&gt;</span>\n</div>\n\
                 <nav id=\"toc\" class=\"toc2\">\n<div id=\"toctitle\">Table of Contents</div>\n"
            ),
            "{body}"
        );
        assert!(
            body.contains(
                "</header>\n<main id=\"content\">\n<section class=\"sect1\">\n<h2 id=\"_section\">"
            ),
            "{body}"
        );
        assert!(
            body.ends_with(
                "</main>\n<div id=\"footnotes\">\n<hr>\n<div class=\"footnote\" id=\"_footnotedef_1\">\n\
                 <a href=\"#_footnoteref_1\">1</a>. Note\n</div>\n</div>\n<footer id=\"footer\">\n\
                 <div id=\"footer-text\">\nVersion 1.2<br>\n</div>\n</footer>\n</body>\n</html>\n"
            ),
            "{body}"
        );
    }

    fn render_with(resources: adoctra_core::MemoryResources) -> Output {
        let mut sources = adoctra_core::SourceMap::new();
        let source_id = sources.load("/d/guide.adoc", None, &resources).unwrap();
        let options = adoctra_core::ParseOptions {
            source_id,
            ..Default::default()
        };
        let doc = adoctra_core::parse_resource(&mut sources, &options, &resources)
            .unwrap()
            .document;
        HtmlBackend::new()
            .with_resources(Arc::new(resources), Some("/d/guide.adoc".into()))
            .render(&doc)
    }

    #[test]
    fn stylesheet_and_docinfo_resolve_from_the_base_directory_like_ruby() {
        // Ruby's `normalize_system_path(…, stylesdir/docinfodir)` starts at
        // `base_dir` (`-B`), not at the document's directory; the start hook
        // (the CLI) and a plain render read the same files.
        let files = [
            (
                "/r/d/guide.adoc",
                "= T\n:stylesheet: my.css\n:stylesdir: css\n:docinfo: shared\n\nx",
            ),
            ("/r/css/my.css", "p.root {}"),
            ("/r/d/css/my.css", "p.docs {}"),
            ("/r/docinfo.html", "<meta name=\"root\">"),
            ("/r/d/docinfo.html", "<meta name=\"docs\">"),
        ];
        let render = |base_dir: Option<&str>, with_start: bool| {
            let resources = memory(&files);
            let mut sources = adoctra_core::SourceMap::new();
            let source_id = sources.load("/r/d/guide.adoc", None, &resources).unwrap();
            let mut options = adoctra_core::ParseOptions {
                source_id,
                base_dir: base_dir.map(str::to_owned),
                ..Default::default()
            };
            options.attributes.set("docdir", "/r/d");
            let backend = HtmlBackend::new()
                .with_resources(Arc::new(memory(&files)), Some("/r/d/guide.adoc".into()));
            if with_start {
                let mut start = backend.start();
                let doc = adoctra_core::parse_resource_with_start(
                    &mut sources,
                    &options,
                    &resources,
                    &mut start,
                )
                .unwrap()
                .document;
                backend.render_with_start(&doc, &start)
            } else {
                let doc = adoctra_core::parse_resource(&mut sources, &options, &resources)
                    .unwrap()
                    .document;
                assert_eq!(doc.base_dir.as_deref(), Some(base_dir.unwrap_or("/r/d")));
                backend.render(&doc)
            }
        };
        for with_start in [false, true] {
            let html = render(Some("/r"), with_start).html;
            assert!(
                html.contains("p.root {}") && html.contains("<meta name=\"root\">"),
                "{html}"
            );
            let html = render(None, with_start).html;
            assert!(
                html.contains("p.docs {}") && html.contains("<meta name=\"docs\">"),
                "{html}"
            );
        }
        // A start outside the jail recovers inside it with Ruby's warning.
        let jailed = [
            (
                "/r/d/guide.adoc",
                "= T\n:stylesheet: my.css\n:stylesdir: ../../css\n\nx",
            ),
            files[1],
        ];
        let resources = memory(&jailed);
        let mut sources = adoctra_core::SourceMap::new();
        let source_id = sources.load("/r/d/guide.adoc", None, &resources).unwrap();
        let options = adoctra_core::ParseOptions {
            source_id,
            base_dir: Some("/r".into()),
            ..Default::default()
        };
        let doc = adoctra_core::parse_resource(&mut sources, &options, &resources)
            .unwrap()
            .document;
        let output = HtmlBackend::new()
            .with_resources(Arc::new(memory(&jailed)), Some("/r/d/guide.adoc".into()))
            .render(&doc);
        assert!(output.html.contains("p.root {}"), "{}", output.html);
        assert!(output.warnings.contains(
            &"stylesheet has illegal reference to ancestor of jail; recovering automatically"
                .to_owned()
        ));
    }

    fn memory(files: &[(&str, &str)]) -> adoctra_core::MemoryResources {
        let mut resources = adoctra_core::MemoryResources::new();
        for (name, text) in files {
            resources.insert(name, *text).unwrap();
        }
        resources
    }

    #[test]
    fn svg_images_embed_like_ruby() {
        // Ruby's SVG branch of `convert_image`/`convert_inline_image`.
        let mut resources = memory(&[(
            "/d/guide.adoc",
            "image::a.svg[opts=inline,width=5]\n\nimage::a.svg[A,100,opts=interactive,fallback=f.png]\n\nimage::gone.svg[Alt *x*,opts=inline]\n\nText image:a.svg[opts=inline] image:a.svg[B,opts=interactive,title=T] after",
        )]);
        resources
            .insert_binary(
                "/d/a.svg",
                b"<?xml version=\"1.0\"?>\n<svg width=\"10\" style=\"a\" viewBox=\"0 0 1 1\">\n<g/></svg>\n".to_vec(),
            )
            .unwrap();
        let mut sources = adoctra_core::SourceMap::new();
        let source_id = sources.load("/d/guide.adoc", None, &resources).unwrap();
        let options = adoctra_core::ParseOptions {
            source_id,
            ..Default::default()
        };
        let doc = adoctra_core::parse_resource(&mut sources, &options, &resources)
            .unwrap()
            .document;
        let html = String::from_utf8(HtmlBackend::embedded().convert(&doc).unwrap()).unwrap();
        for expected in [
            "<figure class=\"imageblock\">\n<svg viewBox=\"0 0 1 1\" width=\"5\">\n<g/></svg>\n</figure>",
            "<object type=\"image/svg+xml\" data=\"a.svg\" width=\"100\"><img src=\"f.png\" alt=\"A\" width=\"100\"></object>",
            "<span class=\"alt\">Alt *x*</span>",
            "<span class=\"image\"><svg width=\"10\" style=\"a\" viewBox=\"0 0 1 1\">\n<g/></svg></span>",
            "<span class=\"image\"><object type=\"image/svg+xml\" data=\"a.svg\" title=\"T\"><span class=\"alt\">B</span></object></span> after",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
    }

    #[test]
    fn incomplete_svg_start_tags_embed_like_ruby() {
        // Ruby's `read_svg_contents` with an unterminated `<svg` (upstream
        // blocks_test.rb:2457): without a `>` the start tag is not found and
        // the markup is kept as read; otherwise Ruby's start tag pattern
        // (`<svg[^>]*>`) runs to the next `>`, drops the dimensions in that
        // span and writes the explicit size before it.
        let mut resources = memory(&[(
            "/d/guide.adoc",
            "image::bare.svg[,200,opts=inline]\n\nimage::child.svg[,200,100,opts=inline]\n\nT image:bare.svg[,9,opts=inline] x",
        )]);
        resources
            .insert_binary("/d/bare.svg", b"<svg\n".to_vec())
            .unwrap();
        resources
            .insert_binary("/d/child.svg", b"<svg width=\"5\"\n<g>x</g>\n".to_vec())
            .unwrap();
        let mut sources = adoctra_core::SourceMap::new();
        let source_id = sources.load("/d/guide.adoc", None, &resources).unwrap();
        let options = adoctra_core::ParseOptions {
            source_id,
            ..Default::default()
        };
        let result = adoctra_core::parse_resource(&mut sources, &options, &resources).unwrap();
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let html =
            String::from_utf8(HtmlBackend::embedded().convert(&result.document).unwrap()).unwrap();
        assert_eq!(
            html,
            "<figure class=\"imageblock\">\n<svg\n</figure>\n\
             <figure class=\"imageblock\">\n<svg\n<g width=\"200\" height=\"100\">x</g>\n</figure>\n\
             <p>T <span class=\"image\"><svg</span> x</p>\n"
        );
    }

    #[test]
    fn stylesheets_follow_ruby_stylesheet_and_linkcss() {
        let head = |src: &str| {
            let html = render_standalone(src);
            let head = html.split("</title>\n").nth(1).unwrap();
            head.split("</head>").next().unwrap().to_owned()
        };
        // The default stylesheet is inlined, or linked under `stylesdir`.
        assert!(head("x").starts_with("<style>\n/* adoctra reference stylesheet."));
        assert_eq!(
            head(":linkcss:\n:stylesdir: my styles\n\nx"),
            "<link rel=\"stylesheet\" href=\"my%20styles/adoctra.css\">\n"
        );
        assert_eq!(
            head(":linkcss:\n:stylesheet: DEFAULT\n\nx"),
            "<link rel=\"stylesheet\" href=\"./adoctra.css\">\n"
        );
        // Explicit web fonts are linked before it; the empty default is not
        // (adoctra's theme uses system fonts).
        assert_eq!(
            head(":linkcss:\n:webfonts: Roboto:400\n:asset-uri-scheme: http\n\nx"),
            "<link rel=\"stylesheet\" href=\"http://fonts.googleapis.com/css?family=Roboto:400\">\n\
             <link rel=\"stylesheet\" href=\"./adoctra.css\">\n"
        );
        // A custom stylesheet is linked (URIs kept) or read and inlined.
        assert_eq!(
            head(":linkcss:\n:stylesheet: https://x.org/a.css\n\nx"),
            "<link rel=\"stylesheet\" href=\"https://x.org/a.css\">\n"
        );
        assert_eq!(head(":stylesheet!:\n\nx"), "");
        let output = render_with(memory(&[
            (
                "/d/guide.adoc",
                "= T\n:stylesheet: my.css\n:stylesdir: css\n\nx",
            ),
            ("/d/css/my.css", "body { color: red; }"),
        ]));
        assert!(
            output
                .html
                .contains("<style>\nbody { color: red; }\n</style>\n</head>"),
            "{}",
            output.html
        );
        assert!(output.warnings.is_empty());
        // An unreadable one warns like Ruby and leaves the style empty.
        let output = render_with(memory(&[(
            "/d/guide.adoc",
            "= T\n:stylesheet: gone.css\n\nx",
        )]));
        assert!(
            output.html.contains("<style>\n\n</style>\n</head>"),
            "{}",
            output.html
        );
        assert_eq!(
            output.warnings,
            ["/d/guide.adoc: stylesheet does not exist or cannot be read: /d/gone.css"]
        );
        let output = HtmlBackend::new().render(
            &adoctra_core::parse(":stylesheet: a.css\n:stylesdir: https://cdn.org\n\nx").document,
        );
        assert_eq!(
            output.warnings,
            ["cannot retrieve contents of stylesheet at URI: https://cdn.org/a.css (allow-uri-read attribute not enabled)"]
        );
    }

    #[test]
    fn docinfo_is_placed_in_head_header_and_footer_like_ruby() {
        let output = render_with(memory(&[
            (
                "/d/guide.adoc",
                "= T\n:docinfo: shared\n:stem:\n\nx\n\n:note: late\n\ny\n",
            ),
            (
                "/d/docinfo.html",
                "<meta name=\"t\" content=\"{doctitle}\">",
            ),
            ("/d/docinfo-header.html", "<div>top</div>"),
            ("/d/docinfo-footer.html", "<script>{note}</script>"),
        ]));
        let html = output.html;
        assert!(html.contains("<meta name=\"t\" content=\"T\">\n</head>\n<body class=\"article\">\n<div>top</div>\n<header"), "{html}");
        // The footer docinfo reads the attributes after conversion and ends
        // the body after the MathJax setup.
        assert!(
            html.contains("</script>\n<script>late</script>\n</body>"),
            "{html}"
        );
        assert!(
            html.contains("</footer>\n<script type=\"text/x-mathjax-config\">"),
            "{html}"
        );
        // Without resources there is no docinfo.
        let html = render_standalone("= T\n:docinfo: shared\n\nx");
        assert!(
            html.contains("</style>\n</head>\n<body class=\"article\">\n<header"),
            "{html}"
        );
    }

    /// Cache activation belongs to permitted URI reads, not local/link-only assets.
    #[test]
    fn stylesheet_activates_cache_only_for_permitted_embedded_uri_content() {
        #[derive(Default)]
        struct Host(std::sync::Mutex<Vec<String>>);
        impl ResourceProvider for Host {
            fn enable_uri_cache(&self) {
                self.0.lock().unwrap().push("enable".into());
            }
            fn load(
                &self,
                request: ResourceRequest<'_>,
            ) -> adoctra_core::ResourceResult<adoctra_core::Resource> {
                self.0.lock().unwrap().push(request.target.into());
                Ok(adoctra_core::Resource {
                    name: request.target.into(),
                    text: "p { color: red; }\n".into(),
                })
            }
        }
        for (source, allow, safe, expected) in [
            (
                ":cache-uri:\n:stylesheet: https://host/a.css\n\nx",
                true,
                adoctra_core::SafeMode::Safe,
                vec!["enable", "https://host/a.css"],
            ),
            (
                ":cache-uri:\n:stylesheet: a.css\n:stylesdir: https://host\n\nx",
                true,
                adoctra_core::SafeMode::Safe,
                vec!["enable", "https://host/a.css"],
            ),
            (
                ":cache-uri:\n:stylesheet: https://host/a.css\n\nx",
                false,
                adoctra_core::SafeMode::Safe,
                vec![],
            ),
            (
                ":cache-uri:\n:stylesheet: https://host/a.css\n\nx",
                true,
                adoctra_core::SafeMode::Secure,
                vec![],
            ),
            (
                ":cache-uri:\n:stylesheet: https://host/a.css\n:linkcss:\n\nx",
                true,
                adoctra_core::SafeMode::Safe,
                vec![],
            ),
            (
                ":stylesheet: https://host/a.css\n\nx",
                true,
                adoctra_core::SafeMode::Safe,
                vec!["https://host/a.css"],
            ),
            (
                ":cache-uri:\n:stylesheet: local.css\n\nx",
                true,
                adoctra_core::SafeMode::Safe,
                vec!["./local.css"],
            ),
        ] {
            let host = Arc::new(Host::default());
            let mut options = adoctra_core::ParseOptions {
                safe,
                ..Default::default()
            };
            if allow {
                options.attributes.set("allow-uri-read", "");
            }
            let doc = adoctra_core::parse_with_options(source, &options).document;
            let backend = HtmlBackend::new().with_resources(host.clone(), None);
            let output = backend.render(&doc);
            assert_eq!(*host.0.lock().unwrap(), expected, "{source}");
            if !expected.is_empty() {
                assert!(output.html.contains("p { color: red; }\n"));
            }
            assert_eq!(output.warnings.len(), usize::from(!allow));
        }
    }

    #[test]
    fn start_reads_the_stylesheet_before_the_body_images_like_ruby() {
        // Ruby's head reads the stylesheet (and enables the URI cache) before
        // the body's data-uri images; core calls the backend's start hook
        // there and the stylesheet's warning precedes the image's.
        struct Host {
            files: adoctra_core::MemoryResources,
            log: std::sync::Mutex<Vec<String>>,
        }
        impl ResourceProvider for Host {
            fn enable_uri_cache(&self) {
                self.log.lock().unwrap().push("enable".into());
            }
            fn load(
                &self,
                request: ResourceRequest<'_>,
            ) -> adoctra_core::ResourceResult<adoctra_core::Resource> {
                if !request.target.starts_with("https://") {
                    return self.files.load(request);
                }
                self.log.lock().unwrap().push(request.target.into());
                match request.target {
                    "https://host/a.css" => Ok(adoctra_core::Resource {
                        name: request.target.into(),
                        text: "p { color: red; }".into(),
                    }),
                    target => Err(adoctra_core::ResourceError::new(
                        adoctra_core::ResourceErrorKind::NotFound,
                        target,
                        "missing",
                    )),
                }
            }
            fn load_binary(
                &self,
                request: ResourceRequest<'_>,
            ) -> adoctra_core::ResourceResult<adoctra_core::BinaryResource> {
                self.log.lock().unwrap().push(request.target.into());
                Err(adoctra_core::ResourceError::new(
                    adoctra_core::ResourceErrorKind::NotFound,
                    request.target,
                    "missing",
                ))
            }
        }
        for (sheet, log, warnings) in [
            (
                "https://host/a.css",
                [
                    "enable",
                    "https://host/a.css",
                    "enable",
                    "https://host/a.png",
                ],
                vec!["could not retrieve image data from URI: https://host/a.png"],
            ),
            (
                "https://host/gone.css",
                [
                    "enable",
                    "https://host/gone.css",
                    "enable",
                    "https://host/a.png",
                ],
                vec![
                    "could not retrieve contents of stylesheet at URI: https://host/gone.css",
                    "could not retrieve image data from URI: https://host/a.png",
                ],
            ),
        ] {
            let source = format!(
                "= T\n:stylesheet: {sheet}\n:cache-uri:\n:data-uri:\n\nimage::https://host/a.png[P]\n"
            );
            let host = Arc::new(Host {
                files: memory(&[("/d/guide.adoc", &source)]),
                log: Default::default(),
            });
            let mut sources = adoctra_core::SourceMap::new();
            let source_id = sources.load("/d/guide.adoc", None, host.as_ref()).unwrap();
            let mut options = adoctra_core::ParseOptions {
                source_id,
                ..Default::default()
            };
            options.attributes.set("allow-uri-read", "");
            let backend =
                HtmlBackend::new().with_resources(host.clone(), Some("/d/guide.adoc".into()));
            let mut start = backend.start();
            let result = adoctra_core::parse_resource_with_start(
                &mut sources,
                &options,
                host.as_ref(),
                &mut start,
            )
            .unwrap();
            assert_eq!(*host.log.lock().unwrap(), log, "{sheet}");
            let messages: Vec<_> = result
                .diagnostics
                .iter()
                .map(|d| d.message.as_str())
                .collect();
            assert_eq!(messages, warnings, "{sheet}");
            // Rendering uses what the start read: no second read or warning.
            let output = backend.render_with_start(&result.document, &start);
            assert_eq!(host.log.lock().unwrap().len(), 4, "{sheet}");
            assert!(output.warnings.is_empty(), "{:?}", output.warnings);
            assert_eq!(
                output.html.contains("<style>\np { color: red; }\n</style>"),
                sheet.ends_with("a.css")
            );
        }
        // Embedded output has no head: its start reads nothing.
        let mut start = HtmlBackend::embedded().start();
        let doc = adoctra_core::parse_with_start(
            ":stylesheet: https://host/a.css\n\nx",
            &Default::default(),
            &mut start,
        );
        assert!(doc.diagnostics.is_empty());
        assert!(start.stylesheet.is_none());
    }

    /// A provider serving one remote stylesheet besides local files.
    struct Remote(adoctra_core::MemoryResources);

    impl ResourceProvider for Remote {
        fn load(
            &self,
            request: ResourceRequest<'_>,
        ) -> adoctra_core::ResourceResult<adoctra_core::Resource> {
            match request.target {
                "https://cdn.org/css/r.css" => Ok(adoctra_core::Resource {
                    name: request.target.into(),
                    text: "body { color: blue; }".into(),
                }),
                target if target.starts_with("https://") => Err(adoctra_core::ResourceError::new(
                    adoctra_core::ResourceErrorKind::NotFound,
                    target,
                    "missing",
                )),
                _ => self.0.load(request),
            }
        }
    }

    fn render_mode(source: &str, safe: adoctra_core::SafeMode, allow: bool) -> Output {
        let resources = Remote(memory(&[
            ("/d/guide.adoc", source),
            ("/d/docinfo.html", "<meta name=\"d\">"),
        ]));
        let mut sources = adoctra_core::SourceMap::new();
        let source_id = sources.load("/d/guide.adoc", None, &resources).unwrap();
        let mut attributes = adoctra_core::Attributes::new();
        if allow {
            attributes.set("allow-uri-read", "");
        }
        let options = adoctra_core::ParseOptions {
            source_id,
            attributes,
            safe,
            ..Default::default()
        };
        let doc = adoctra_core::parse_resource(&mut sources, &options, &resources)
            .unwrap()
            .document;
        HtmlBackend::new()
            .with_resources(Arc::new(resources), Some("/d/guide.adoc".into()))
            .render(&doc)
    }

    #[test]
    fn safe_mode_and_allow_uri_read_control_what_the_document_reads() {
        use adoctra_core::SafeMode::{Safe, Secure, Unsafe};
        // Docinfo below secure mode only.
        let source = "= T\n:docinfo: shared\n\nx";
        assert!(render_mode(source, Unsafe, false)
            .html
            .contains("<meta name=\"d\">\n</head>"));
        assert!(!render_mode(source, Secure, false)
            .html
            .contains("<meta name=\"d\">"));
        // Secure mode links the default stylesheet.
        let html = render_mode("= T\n\nx", Secure, false).html;
        assert!(
            html.contains("<link rel=\"stylesheet\" href=\"./adoctra.css\">"),
            "{html}"
        );
        // A URI stylesheet is read with `allow-uri-read` (the host's provider).
        let remote = "= T\n:stylesheet: r.css\n:stylesdir: https://cdn.org/css\n\nx";
        let output = render_mode(remote, Safe, true);
        assert!(
            output
                .html
                .contains("<style>\nbody { color: blue; }\n</style>"),
            "{}",
            output.html
        );
        assert!(output.warnings.is_empty());
        let output = render_mode(remote, Safe, false);
        assert_eq!(
            output.warnings,
            ["cannot retrieve contents of stylesheet at URI: https://cdn.org/css/r.css (allow-uri-read attribute not enabled)"]
        );
        let output = render_mode(
            "= T\n:stylesheet: https://cdn.org/gone.css\n\nx",
            Safe,
            true,
        );
        assert_eq!(
            output.warnings,
            ["could not retrieve contents of stylesheet at URI: https://cdn.org/gone.css"]
        );
        assert!(output.html.contains("<style>\n\n</style>"));
    }

    #[test]
    fn source_highlighters_format_listings_like_ruby_adapters() {
        // highlight.js: `language-<lang|none> hljs`, data-lang last; id and
        // roles on the `<pre>` like adoctra's plain source listing.
        let html = render(
            ":source-highlighter: highlightjs\n\n[source#s.r,ruby]\n----\nputs 1\n----\n\n\
             [source]\n----\nx\n----\n\n----\nplain\n----\n",
        );
        assert!(
            html.contains(
                "<pre class=\"highlightjs highlight r\" id=\"s\"><code class=\"language-ruby hljs\" data-lang=\"ruby\">puts 1</code></pre>"
            ),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"highlightjs highlight\"><code class=\"language-none hljs\">x</code></pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"listing\">plain</pre>"),
            "{html}"
        );
        // prettify appends `linenums[:start]`, the code keeps only data-lang.
        let html = render(
            ":source-highlighter: prettify\n\n[source,ruby,linenums]\n----\na\n----\n\n\
             [source%nowrap,ruby,linenums,start=3]\n----\nb\n----\n",
        );
        assert!(
            html.contains("<pre class=\"prettyprint highlight linenums\"><code data-lang=\"ruby\">a</code></pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"prettyprint highlight nowrap linenums:3\"><code data-lang=\"ruby\">b</code></pre>"),
            "{html}"
        );
        // html-pipeline: `lang` on Ruby's classless `<pre>` (adoctra's
        // `listing` stands for the wrapper), no nowrap.
        let html = render(
            ":source-highlighter: html-pipeline\n:prewrap!:\n\n[source,ruby]\n----\na\n----\n\n\
             [source.r]\n----\nb\n----\n",
        );
        assert!(
            html.contains("<pre class=\"listing\" lang=\"ruby\"><code>a</code></pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"listing r\"><code>b</code></pre>"),
            "{html}"
        );
    }

    #[test]
    fn unavailable_server_side_highlighters_warn_like_ruby_without_gems() {
        let convert =
            |src: &str| HtmlBackend::embedded().render(&adoctra_core::parse(src).document);
        let output = convert(
            ":source-highlighter: coderay\n\n[source%nowrap,ruby]\n----\na <1>\n----\n<1> x\n\n\
             [source]\n----\nb\n----\n",
        );
        assert!(
            output.html.contains(
                "<pre class=\"CodeRay highlight nowrap\"><code data-lang=\"ruby\">a <b class=\"conum\">(1)</b></code></pre>"
            ),
            "{}",
            output.html
        );
        assert!(output
            .html
            .contains("<pre class=\"CodeRay highlight\"><code>b</code></pre>"));
        // Logged once, only when a source listing asks.
        assert_eq!(
            output.warnings,
            ["optional gem 'coderay' is not available. Functionality disabled."]
        );
        let output = convert(":source-highlighter: pygments\n\n[source,c]\n----\nx\n----\n");
        assert!(output
            .html
            .contains("<pre class=\"pygments highlight\"><code data-lang=\"c\">x</code></pre>"));
        assert_eq!(
            output.warnings,
            ["optional gem 'pygments.rb' is not available (reason: cannot load 'pygments'). Functionality disabled."]
        );
        let output = convert(":source-highlighter: coderay\n\n----\nplain\n----\n");
        assert!(output.warnings.is_empty(), "{:?}", output.warnings);
        // No head or footer docinfo.
        // (adoctra.css itself carries Ruby's `pre.pygments` rules.)
        let html = render_standalone("= T\n:source-highlighter: pygments\n\nx\n");
        assert!(html.contains(STYLESHEET));
        let html = html.replace(STYLESHEET, "");
        assert!(
            !html.contains("<script") && !html.contains("pygments"),
            "{html}"
        );
    }

    #[test]
    fn rouge_line_number_table_has_ruby_stylesheet_rules() {
        // `linenums` renders Ruby's `table.linenotable`; the theme paints the
        // listing, so the stylesheet keeps the table transparent and borderless
        // and lets nested `pre` inherit the theme colour (Ruby's `pre pre`).
        let html = render_standalone(
            "= T\n:source-highlighter: rouge\n\n[source%linenums,java]\n----\nint x;\n----\n",
        );
        assert!(
            html.contains("<table class=\"linenotable\"><tbody><tr><td class=\"linenos gl\"><pre class=\"lineno\">"),
            "{html}"
        );
        for rule in [
            "table.linenotable { border-collapse: separate; border: 0; margin-block-end: 0; background: none; }",
            "table.linenotable td[class] {\n  color: inherit;\n  vertical-align: top;\n  padding: 0;",
            "table.linenotable td.code { padding-inline-start: 0.75em; }",
            ":is(table.linenotable td.linenos, pre.pygments .linenos) {\n  border-inline-end: 1px solid;\n  opacity: 0.35;",
            "pre :is(code, pre) { color: inherit; font-size: inherit; line-height: inherit; }",
            "pre :is(code, pre) { color: inherit; }",
        ] {
            assert!(STYLESHEET.contains(rule), "{rule}");
        }
    }

    #[test]
    fn roles_and_list_styles_have_ruby_stylesheet_rules() {
        // Roles and list styles land on the element itself (Ruby puts them on
        // its wrapper too); adoctra.css carries the rules of Ruby's default
        // stylesheet, adapted to that markup.
        let html = render_standalone(
            "= T\n\n[.hide]\nh\n\n[.subheader]\ns\n\n[inline]\n* a\n\n[unstyled]\n* b\n\n[.thumb]\nimage::i.png[]\n",
        );
        for markup in [
            "<p class=\"hide\">h</p>",
            "<p class=\"subheader\">s</p>",
            "<ul class=\"inline\">",
            "<ul class=\"unstyled\">",
            "<figure class=\"imageblock thumb\">",
        ] {
            assert!(html.contains(markup), "{markup}: {html}");
        }
        for rule in [
            ".hide { display: none; }",
            ".subheader { color: #7a2518; font-weight: 400; }",
            ".print-only { display: none !important; }",
            ".clearfix::after, .float-group::after { clear: both; }",
            ":is(ul, ol):is(.none, .no-bullet, .unstyled), ol.unnumbered { list-style-type: none; }",
            ":is(ul, ol).unstyled { margin-inline-start: 0; }",
            "ul.inline > li { margin-inline-start: 1.25rem; }",
            // Ruby's horizontal description list is a layout table.
            "dl.hdlist { display: table; border-collapse: collapse; border-spacing: 0; overflow-wrap: normal; }",
            "dl.hdlist > div { display: table-row; }",
            ".sidebarblock :is(ul, ol):not([class^=\"sectlevel\"]) > li { font-size: 1em; }",
            ":is(dl.unstyled, .unstyled dl) dt { font-weight: 400; font-style: normal; }",
            ".thumb, .th { line-height: 0; display: inline-block; border: 4px solid #fff; box-shadow: 0 0 0 1px #ddd; }",
            // Image callout rows are Ruby's table cells, without list gaps.
            "ol.colist.icons > li > div { padding: 0.25em 0; margin-block-start: 0; }",
            // Ruby's checklist pulls the item text back by 1em; form controls
            // get Ruby's normalize.
            "ul.checklist > li { margin-inline-start: -1em; }",
            "button, input, select, textarea { font-family: inherit; font-size: 100%; margin: 0; }",
            // An admonition's last list keeps its last item's gap.
            ".admonition-content > :last-child:not(ul, ol) > :last-child { margin-block-end: 0; }",
        ] {
            assert!(STYLESHEET.contains(rule), "{rule}");
        }
    }

    #[test]
    fn rouge_highlights_listings_like_ruby_adapter() {
        // A ported lexer highlights; the theme is embedded in the head.
        let source = "= T\n:source-highlighter: rouge\n\n[source,java]\n----\nint x;\n----\n";
        let html = render_standalone(source);
        assert!(
            html.contains("<pre class=\"rouge highlight\"><code data-lang=\"java\"><span class=\"kt\">int</span> <span class=\"n\">x</span><span class=\"o\">;</span></code></pre>"),
            "{html}"
        );
        let head = &html[..html.find("</head>").unwrap()];
        assert!(
            head.contains("<style>\npre.rouge table td { padding: 5px; }"),
            "{head}"
        );
        // Embedded output has no head docinfo.
        let html = render(source);
        assert!(!html.contains("pre.rouge"), "{html}");
        // Without `specialcharacters` Ruby does not highlight: the substituted
        // content inside the adapter's markup, and no stylesheet is needed.
        // (Custom subs that keep `specialcharacters` highlight first in Ruby;
        // adoctra does not run highlighting inside the subs pipeline yet.)
        let html = render_standalone(
            "= T\n:source-highlighter: rouge\n\n[source,java,subs=quotes]\n----\nint *x*;\n----\n",
        );
        assert!(
            html.contains("<pre class=\"rouge highlight\"><code data-lang=\"java\">int <strong>x</strong>;</code></pre>"),
            "{html}"
        );
        assert!(!html.contains("pre.rouge table"), "{html}");
        // AsciiDoc cells share the adapter: their listing requires the theme.
        let html = render_standalone(
            "= T\n:source-highlighter: rouge\n\n|===\na|\n[source,json]\n----\n1\n----\n|===\n",
        );
        assert!(html.contains("<span class=\"mi\">1</span>"), "{html}");
        assert!(
            html[..html.find("</head>").unwrap()].contains("pre.rouge"),
            "{html}"
        );
        // An unported language and no language fall back to plain text.
        let html = render(":source-highlighter: rouge\n\n[source,cobra]\n----\na<b\n----\n");
        assert!(
            html.contains("<code data-lang=\"cobra\">a&lt;b</code>"),
            "{html}"
        );
    }

    #[test]
    fn source_highlighter_is_chosen_from_the_header_like_ruby() {
        let plain = "<pre class=\"highlight\"><code class=\"language-ruby\" data-lang=\"ruby\">a</code></pre>";
        let listing = "[source,ruby]\n----\na\n----\n";
        // Unknown names, `<name>-unavailable`, a body entry and a non-html
        // basebackend leave the plain source listing.
        for header in [
            ":source-highlighter: rouge\n:rouge-unavailable:\n",
            ":source-highlighter: nope\n",
            ":source-highlighter: highlightjs\n:highlightjs-unavailable:\n",
            ":source-highlighter: prettify\n:basebackend: docbook\n",
        ] {
            let html = render(&format!("= T\n{header}\n{listing}"));
            assert!(html.contains(plain), "{header}: {html}");
        }
        let html = render(&format!(
            "= T\n\n:source-highlighter: highlightjs\n\n{listing}"
        ));
        assert!(html.contains(plain), "{html}");
        // Secure mode locks it unset.
        let options = adoctra_core::ParseOptions {
            safe: adoctra_core::SafeMode::Secure,
            ..Default::default()
        };
        let doc = adoctra_core::parse_with_options(
            &format!(":source-highlighter: highlightjs\n\n{listing}"),
            &options,
        )
        .document;
        let html = String::from_utf8(HtmlBackend::embedded().convert(&doc).unwrap()).unwrap();
        assert!(html.contains(plain), "{html}");
        // AsciiDoc cells share the document's highlighter.
        let html = render(
            ":source-highlighter: highlightjs\n\n|===\na|\n[source,c]\n----\nz\n----\n|===\n",
        );
        assert!(
            html.contains("<pre class=\"highlightjs highlight\"><code class=\"language-c hljs\" data-lang=\"c\">z</code></pre>"),
            "{html}"
        );
    }

    #[test]
    fn source_highlighter_docinfo_uses_final_attributes_and_header_scheme() {
        // Embedded output has no docinfo.
        let embedded = render(":source-highlighter: highlightjs\n\nx\n");
        assert!(
            !embedded.contains("<script") && !embedded.contains("<link"),
            "{embedded}"
        );
        let html = render_standalone(
            "= T\n:source-highlighter: highlightjs\n:asset-uri-scheme: http\n\
             :highlightjs-languages: rust, ,yaml,,\n\n:highlightjs-theme: dark\n\nx\n\n:asset-uri-scheme:\n\ny\n",
        );
        let base = "http://cdnjs.cloudflare.com/ajax/libs/highlight.js/9.18.3";
        assert!(
            html.contains(&format!(
                "<link rel=\"stylesheet\" href=\"{base}/styles/dark.min.css\">\n</head>"
            )),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                "</footer>\n<script src=\"{base}/highlight.min.js\"></script>\n\
                 <script src=\"{base}/languages/rust.min.js\"></script>\n\
                 <script src=\"{base}/languages/.min.js\"></script>\n\
                 <script src=\"{base}/languages/yaml.min.js\"></script>\n<script>\n\
                 if (!hljs.initHighlighting.called) {{"
            )),
            "{html}"
        );
        // Directories and an absolute prettify theme; scripts precede MathJax.
        let html = render_standalone(
            "= T\n:source-highlighter: prettify\n:prettifydir: /js/p\n:stem:\n\nx\n",
        );
        assert!(
            html.contains("<link rel=\"stylesheet\" href=\"/js/p/prettify.min.css\">"),
            "{html}"
        );
        assert!(
            html.contains("<script src=\"/js/p/run_prettify.min.js\"></script>\n<script type=\"text/x-mathjax-config\">"),
            "{html}"
        );
        let html = render_standalone(
            "= T\n:source-highlighter: prettify\n:prettify-theme: https://h/t.css\n\nx\n",
        );
        assert!(
            html.contains("<link rel=\"stylesheet\" href=\"https://h/t.css\">"),
            "{html}"
        );
        // html-pipeline adds nothing.
        let html = render_standalone("= T\n:source-highlighter: html-pipeline\n\nx\n");
        assert!(!html.contains("<script"), "{html}");
    }

    #[test]
    fn embedded_content_hides_the_title_with_notitle() {
        let render_mode = |src: &str| {
            let options = adoctra_core::ParseOptions {
                embedded: true,
                ..Default::default()
            };
            let doc = adoctra_core::parse_with_options(src, &options).document;
            String::from_utf8(HtmlBackend::embedded().convert(&doc).unwrap()).unwrap()
        };
        assert_eq!(render_mode("= T\n\nx"), "<p>x</p>\n");
        assert_eq!(
            render_mode("= T\n:showtitle:\n\nx"),
            "<h1>T</h1>\n<p>x</p>\n"
        );
        // A manual page keeps its NAME section.
        let html = render_mode("= prog(1)\n:doctype: manpage\n\n== NAME\n\nprog - does it\n");
        assert!(
            html.starts_with("<section class=\"sect1\">\n<h2 id=\"_name\">NAME</h2>"),
            "{html}"
        );
        // A standalone parse shows it in embedded output too.
        assert_eq!(render("= T\n\nx"), "<h1>T</h1>\n<p>x</p>\n");
        // Ruby never converts the hidden title: its footnote does not exist,
        // and the body's footnote is the first.
        let html = render_mode("= T footnote:[f]\n\nx footnote:[g]");
        assert!(
            html.contains("_footnotedef_1\">\n<a href=\"#_footnoteref_1\">1</a>. g"),
            "{html}"
        );
        assert!(!html.contains(". f\n"), "{html}");
        // Likewise a nested document's title (an AsciiDoc cell).
        let html = render("|===\na|= T footnote:[f]\n\nx footnote:[g]\n|===");
        assert!(
            html.contains("<a href=\"#_footnoteref_1\">1</a>. g"),
            "{html}"
        );
        assert!(!html.contains(". f\n"), "{html}");
    }

    #[test]
    fn standalone_document_options_follow_ruby() {
        // Without a header the title falls back to the first section, then to
        // `untitled-label`; the header element stays.
        let html = render_standalone("== First *One*\n\ntext\n");
        assert!(html.contains("<title>First One</title>"), "{html}");
        assert!(
            html.contains("<body class=\"article\">\n<header id=\"header\">\n</header>\n<main id=\"content\">"),
            "{html}"
        );
        assert!(render_standalone("x").contains("<title>Untitled</title>"));
        assert!(render_standalone("= D\n:title: pass:q[A *B*  C]\n\nx")
            .contains("<title>A B C</title>"));
        let html = render_standalone(
            "= Doc\nA Author\n:notitle:\n:nolang:\n:max-width: 50em\n\nx footnote:[f]\n\n\
             :revnumber: 9\n:version-label: Rev\n:docdatetime: 2020-02-02 10:00:00 UTC\n\ny\n",
        );
        assert!(html.contains("<html>\n"), "{html}");
        assert!(!html.contains("<h1>"), "{html}");
        assert!(
            html.contains(
                "<header id=\"header\" style=\"max-width: 50em;\">\n<div class=\"details\">"
            ),
            "{html}"
        );
        assert!(
            html.contains("<main id=\"content\" style=\"max-width: 50em;\">"),
            "{html}"
        );
        assert!(
            html.contains("<div id=\"footnotes\" style=\"max-width: 50em;\">"),
            "{html}"
        );
        // The footer reads the attributes after conversion (entries before a
        // block); the last update needs an explicit date (date attributes are
        // not modeled).
        assert!(
            html.contains("<footer id=\"footer\" style=\"max-width: 50em;\">\n<div id=\"footer-text\">\nRev 9<br>\nLast updated 2020-02-02 10:00:00 UTC\n</div>"),
            "{html}"
        );
        let html = render_standalone("= Doc\n:noheader:\n:nofooter:\n:toc:\n\n== S\n");
        assert!(
            !html.contains("<header") && !html.contains("<footer") && !html.contains("id=\"toc\""),
            "{html}"
        );
        let html = render_standalone("= Doc\n:reproducible:\n:docdatetime: now\n\nx");
        assert!(html.contains("<div id=\"footer-text\">\n</div>"), "{html}");
        // An automatic TOC goes in the header; other placements stay in the
        // content and do not classify the body.
        let html = render_standalone("= Book\n:doctype: book\n:toc: right\n\n= P\n\n== C\n");
        assert!(
            html.contains("<body class=\"book toc2 toc-right\">"),
            "{html}"
        );
        let html = render_standalone("= Doc\n:toc: preamble\n\npre\n\n== S\n");
        assert!(html.contains("<body class=\"article\">"), "{html}");
        assert!(
            html.contains("<section id=\"preamble\">\n<p>pre</p>\n<nav id=\"toc\" class=\"toc\">"),
            "{html}"
        );
        // A manual page puts the TOC between its title and the NAME section.
        let html = render_standalone("= prog(1)\n:doctype: manpage\n:toc:\n\n== NAME\n\nprog - does things\n\n== SYNOPSIS\n\nprog\n");
        assert!(
            html.contains("<body class=\"manpage\">\n<header id=\"header\">\n<h1>prog(1) Manual Page</h1>\n<nav id=\"toc\" class=\"toc\">"),
            "{html}"
        );
        assert!(
            html.contains("</nav>\n<section class=\"sect1\">\n<h2 id=\"_name\">NAME</h2>"),
            "{html}"
        );
        // Further authors from `author_N`/`email_N`; a URL email is a link.
        let html = render_standalone("= Doc\nA B <a@b.c>; C D <https://example.org>; E F\n\nx\n");
        assert!(
            html.contains("<span id=\"email2\" class=\"email\"><a href=\"https://example.org\" class=\"bare\">https://example.org</a></span><br>\n<span id=\"author3\" class=\"author\">E F</span><br>\n</div>"),
            "{html}"
        );
    }

    #[test]
    fn section_anchors_and_links_wrap_section_titles_like_ruby() {
        let html = render(
            "= Doc\n:sectanchors:\n:sectlinks:\n:sectnums:\n:showtitle:\n\n== One *B*\n\n\
             [discrete]\n== Float\n\n:sectanchors: after\n\n== Two\n\n:sectlinks!:\n\n\
             [[x]]\n== Three\n\n:sectids!:\n\n== Four\n",
        );
        assert!(html.contains("<h1>Doc</h1>"), "{html}");
        assert!(
            html.contains("<h2 id=\"_one_b\"><a class=\"anchor\" href=\"#_one_b\"></a><a class=\"link\" href=\"#_one_b\">1. One <strong>B</strong></a></h2>"),
            "{html}"
        );
        assert!(
            html.contains("<h2 id=\"_float\" class=\"discrete\">Float</h2>"),
            "{html}"
        );
        assert!(
            html.contains("<h2 id=\"_two\"><a class=\"link\" href=\"#_two\">2. Two</a><a class=\"anchor\" href=\"#_two\"></a></h2>"),
            "{html}"
        );
        assert!(
            html.contains("<h2 id=\"x\">3. Three<a class=\"anchor\" href=\"#x\"></a></h2>"),
            "{html}"
        );
        assert!(html.contains("<h2>4. Four</h2>"), "{html}");
    }

    #[test]
    fn section_anchors_apply_to_book_parts_and_cell_documents() {
        let html = render(
            "= Book\n:doctype: book\n:sectanchors:\n\n= Part\n\n== Chap\n\n|===\na|\n:sectanchors!:\n\n== Cell\n|===\n",
        );
        assert!(
            html.contains("<h1 id=\"_part\" class=\"sect0\"><a class=\"anchor\" href=\"#_part\"></a>Part</h1>"),
            "{html}"
        );
        // The cell's document inherits the locked attribute, like Ruby.
        assert!(
            html.contains("<h2 id=\"_cell\"><a class=\"anchor\" href=\"#_cell\"></a>Cell</h2>"),
            "{html}"
        );
    }

    #[test]
    fn converter_settings_read_conversion_attributes() {
        // An orphan entry and a section-title expression change reading only;
        // a paragraph's expression changes the next block's conversion.
        let html = render(":sectanchors:\n:sectlinks:\n\n====\n:sectanchors!:\n====\n\n== A {set:sectlinks!}\n\n== B\n\nPara {set:prewrap!}\n\n----\nx\n----");
        assert!(
            html.contains(r##"<h2 id="_b"><a class="anchor" href="#_b"></a><a class="link" href="#_b">B</a></h2>"##),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"listing nowrap\">x</pre>"),
            "{html}"
        );
        let html =
            render("= Doc\n:toc: macro\n\n== A\n\n====\n:toc-placement: auto\n====\n\ntoc::[]");
        assert!(html.contains("<nav id=\"toc\" class=\"toc\">"), "{html}");
    }

    #[test]
    fn orphan_container_entries_do_not_reach_conversion() {
        let html = render("====\n:x: one\n====\n\n:y: two\n\n{x}{y}\n\n[comment]\n--\nc\n--\n\n:z: three\n\n[comment]\nc\n\n{z}");
        assert!(html.contains("<p>{x}two</p>"), "{html}");
        assert!(html.contains("<p>{z}</p>"), "{html}");
    }

    #[test]
    fn listing_captions_render_in_titles_and_xrefs_like_ruby() {
        let html = render(":listing-caption: Listing\n:xrefstyle: short\n\nSee <<a>>.\n\n[#a]\n.Code\n----\nx\n----\n\n[source,ruby]\n.Ruby\n----\ny\n----\n\n.Lit\n....\nz\n....\n\n[caption=\"Own: \"]\n.Own\n----\nw\n----");
        assert!(html.contains(r##"<a href="#a">Listing 1</a>"##), "{html}");
        assert!(
            html.contains(
                "<div class=\"title\">Listing 1. Code</div>\n<pre class=\"listing\" id=\"a\">"
            ),
            "{html}"
        );
        assert!(
            html.contains("<div class=\"title\">Listing 2. Ruby</div>\n<pre class=\"highlight\">"),
            "{html}"
        );
        assert!(html.contains("<div class=\"title\">Lit</div>"), "{html}");
        assert!(
            html.contains("<div class=\"title\">Own: Own</div>"),
            "{html}"
        );
        // Without `listing-caption` a titled listing keeps its bare title.
        let html = render(".Code\n----\nx\n----");
        assert!(html.contains("<div class=\"title\">Code</div>"), "{html}");
    }

    #[test]
    fn collapsible_example_renders_details_like_ruby() {
        let html = render(
            ".Show *me*\n[#d.r%collapsible%open]\n====\nBody\n====\n\n\
             [%collapsible]\n====\nHidden\n====\n\n.Plain\n====\nEx\n====\n",
        );
        assert!(
            html.contains("<details id=\"d\" class=\"r\" open>\n<summary class=\"title\">Show <strong>me</strong></summary>\n<p>Body</p>\n</details>\n"),
            "{html}"
        );
        assert!(
            html.contains("<details>\n<summary class=\"title\">Details</summary>\n<p>Hidden</p>\n</details>\n"),
            "{html}"
        );
        // The collapsible examples took no number.
        assert!(
            html.contains(
                "<div class=\"exampleblock\">\n<div class=\"title\">Example 1. Plain</div>"
            ),
            "{html}"
        );
        // A masqueraded open block and named options collapse too.
        let html = render("[example%collapsible]\n--\nx\n--\n\n[open-option=,collapsible-option=]\n====\ny\n====\n");
        assert!(
            html.contains("<details>\n<summary class=\"title\">Details</summary>\n<p>x</p>"),
            "{html}"
        );
        assert!(
            html.contains("<details open>\n<summary class=\"title\">Details</summary>\n<p>y</p>"),
            "{html}"
        );
    }

    #[test]
    fn markdown_and_quoted_paragraph_blockquotes_render_like_ruby() {
        let html = render("> a *b*\n>\n> * item\n> -- *A*, W & X\n\n\"q\"\n-- B\n");
        assert!(
            html.contains(
                "<figure class=\"quoteblock\">\n<blockquote>\n<p>a <strong>b</strong></p>\n<ul>\n<li>item</li>\n</ul>\n</blockquote>\n\
                 <figcaption>&#8212; <strong>A</strong><br>\n<cite>W &amp; X</cite></figcaption>\n</figure>"
            ),
            "{html}"
        );
        // A quoted paragraph is simple content.
        assert!(
            html.contains("<blockquote>\nq\n</blockquote>\n<figcaption>&#8212; B</figcaption>"),
            "{html}"
        );
    }

    #[test]
    fn credit_split_inside_formatting_continues_after_the_cite() {
        let html = render("> a\n> -- *A, B* rest\n");
        assert!(
            html.contains(
                "<figcaption>&#8212; <strong>A</strong><br>\n<cite><strong>B</strong></cite> rest</figcaption>"
            ),
            "{html}"
        );
    }

    #[test]
    fn styled_paragraph_forms_render_simple_content_like_ruby() {
        let html = render(
            "[example%collapsible]\n.T\ncollapsed\n\n[quote,A]\nquoted *q*\n\n\
             [example%hardbreaks]\none\ntwo\n\n====\ndelimited\n====\n",
        );
        assert!(
            html.contains("<details>\n<summary class=\"title\">T</summary>\ncollapsed\n</details>"),
            "{html}"
        );
        assert!(
            html.contains("<blockquote>\nquoted <strong>q</strong>\n</blockquote>"),
            "{html}"
        );
        assert!(
            html.contains("<div class=\"exampleblock\">\n<div class=\"content\">\none<br> two\n</div>\n</div>"),
            "{html}"
        );
        // A delimited example keeps its paragraph.
        assert!(
            html.contains("<div class=\"exampleblock\">\n<div class=\"content\">\n<p>delimited</p>\n</div>\n</div>"),
            "{html}"
        );
        // Ruby's book partintro: a `[partintro]` paragraph is compound, a lone
        // `[open]` paragraph stays simple.
        let html = render(
            "= B\n:doctype: book\n\n= A\n\n[partintro]\nintro\n\n== C\n\nx\n\n\
             = P\n\n[open]\nonly\n\n== D\n\ny\n",
        );
        assert!(
            html.contains("<div class=\"openblock partintro\">\n<p>intro</p>\n</div>"),
            "{html}"
        );
        assert!(
            html.contains("<div class=\"openblock partintro\">\nonly\n</div>"),
            "{html}"
        );
    }

    #[test]
    fn verbatim_blocks_get_nowrap_from_the_option_or_unset_prewrap() {
        let html = render(
            "[%nowrap]\n----\na\n----\n\n[source%nowrap,ruby]\n----\nb\n----\n\n\
             [literal%nowrap.r]\nc\n\n----\nwraps\n----\n",
        );
        assert!(
            html.contains("<pre class=\"listing nowrap\">a</pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"highlight nowrap\"><code class=\"language-ruby\" data-lang=\"ruby\">b</code></pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"literalblock nowrap r\">c</pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"listing\">wraps</pre>"),
            "{html}"
        );
        // `prewrap` is read at each block, like Ruby's replayed attributes.
        let html = render(
            ":prewrap!:\n\n----\na\n----\n\n [source]\n\n....\nb\n....\n\n:prewrap:\n\n----\nc\n----\n",
        );
        assert!(
            html.contains("<pre class=\"listing nowrap\">a</pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"literalblock nowrap\">[source]</pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"literalblock nowrap\">b</pre>"),
            "{html}"
        );
        assert!(html.contains("<pre class=\"listing\">c</pre>"), "{html}");
    }

    #[test]
    fn delimited_literal_renders_literalblock_pre() {
        let html = render("....\nverbatim *not bold*\n....");
        assert!(
            html.contains("<pre class=\"literalblock\">verbatim *not bold*</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn literal_style_paragraph_renders_verbatim_and_escaped() {
        // `[literal]` paragraph: markup stays literal, HTML specials are escaped.
        let html = render("[literal]\na < b & *c*");
        assert!(
            html.contains("<pre class=\"literalblock\">a &lt; b &amp; *c*</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn literal_id_and_role_render_on_pre() {
        let html = render("[literal#lit.special]\nverbatim");
        assert!(
            html.contains("<pre class=\"literalblock special\" id=\"lit\">verbatim</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn delimited_passthrough_renders_raw_unescaped_unwrapped() {
        // `++++` emits its body completely raw: no escaping (`<`/`&` survive), no
        // inline subs (`*c*` stays literal) and no wrapper element (no `<pre>`).
        let html = render("++++\n<div>a < b & *c*</div>\n++++");
        assert!(html.contains("<div>a < b & *c*</div>"), "got: {html}");
        // No verbatim `<pre>` wrapper was emitted for the passthrough body.
        assert!(!html.contains("<pre"), "got: {html}");
    }

    #[test]
    fn pass_style_paragraph_renders_raw() {
        let html = render("[pass]\n<em>a</em> & b *c*");
        assert!(html.contains("<em>a</em> & b *c*"), "got: {html}");
    }

    #[test]
    fn passthrough_drops_id_and_roles() {
        // asciidoctor's `:pass` context has no element to hang id/roles on, so they
        // are dropped on output — unlike every other block.
        let html = render("[#myid.myrole]\n++++\n<p>raw</p>\n++++");
        assert!(html.contains("<p>raw</p>"), "got: {html}");
        assert!(!html.contains("myid"), "id leaked: {html}");
        assert!(!html.contains("myrole"), "role leaked: {html}");
    }

    #[test]
    fn note_style_renders_semantic_aside() {
        // `[NOTE]` → a semantic <aside>; inline markup in the body is processed.
        let html = render("[NOTE]\nThis is a *note*.");
        assert!(
            html.contains("<aside class=\"admonition\" data-type=\"note\" aria-label=\"Note\">"),
            "got: {html}"
        );
        assert!(
            html.contains("<p class=\"admonition-title\">Note</p>"),
            "got: {html}"
        );
        // Ruby's simple content: the paragraph text without a `<p>`.
        assert!(
            html.contains(
                "</p>\n<div class=\"admonition-content\">\nThis is a <strong>note</strong>.\n</div>\n</aside>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn label_form_renders_like_style_form() {
        // `NOTE: ` produces the same admonition; the label is not in the body.
        let html = render("NOTE: This is a *note*.");
        assert!(
            html.contains("<aside class=\"admonition\" data-type=\"note\" aria-label=\"Note\">"),
            "got: {html}"
        );
        assert!(
            html.contains(
                "</p>\n<div class=\"admonition-content\">\nThis is a <strong>note</strong>.\n</div>\n</aside>"
            ),
            "got: {html}"
        );
        assert!(!html.contains("NOTE:"), "label leaked into body: {html}");
    }

    #[test]
    fn all_admonition_types_render_with_type_and_label() {
        for (src, ty, label) in [
            ("[NOTE]\nx", "note", "Note"),
            ("[TIP]\nx", "tip", "Tip"),
            ("[IMPORTANT]\nx", "important", "Important"),
            ("[WARNING]\nx", "warning", "Warning"),
            ("[CAUTION]\nx", "caution", "Caution"),
        ] {
            let html = render(src);
            assert!(
                html.contains(&format!("data-type=\"{ty}\" aria-label=\"{label}\"")),
                "got: {html}"
            );
            assert!(
                html.contains(&format!("<p class=\"admonition-title\">{label}</p>")),
                "got: {html}"
            );
        }
    }

    #[test]
    fn admonition_id_and_role_render_on_aside() {
        let html = render("[NOTE#warn.box]\ntext");
        assert!(
            html.contains(
                "<aside id=\"warn\" class=\"admonition box\" data-type=\"note\" aria-label=\"Note\">"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn delimited_admonition_renders_block_body() {
        // `[NOTE]` on a `====` block: one semantic <aside> with the title, then the
        // rendered child blocks (two paragraphs here) — no exampleblock wrapper.
        let html = render("[NOTE]\n====\nFirst.\n\nSecond.\n====");
        assert!(
            html.contains("<aside class=\"admonition\" data-type=\"note\" aria-label=\"Note\">"),
            "got: {html}"
        );
        assert!(
            html.contains("<p class=\"admonition-title\">Note</p>"),
            "got: {html}"
        );
        assert!(html.contains("<p>First.</p>"), "got: {html}");
        assert!(html.contains("<p>Second.</p>"), "got: {html}");
        // The `[NOTE]` style replaced the example container — no exampleblock
        // wrapper survives (the stylesheet still mentions `.exampleblock`, so check
        // for the element, not the substring).
        assert!(!html.contains("<div class=\"exampleblock\""), "got: {html}");
    }

    #[test]
    fn delimited_admonition_id_and_roles_on_aside() {
        // As in the paragraph form, id/roles hang on the <aside> itself.
        let html = render("[NOTE#warn.box]\n====\ntext\n====");
        assert!(
            html.contains(
                "<aside id=\"warn\" class=\"admonition box\" data-type=\"note\" aria-label=\"Note\">"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn reference_stylesheet_is_embedded_in_head() {
        // The converter inlines the reference stylesheet so output is styled out
        // of the box.
        let html = render_standalone("Hello.");
        assert!(html.contains("<meta charset=\"UTF-8\">"), "got: {html}");
        assert!(html.contains("<style>"), "got: {html}");
        assert!(html.contains(".admonition"), "stylesheet missing: {html}");
    }

    #[test]
    fn example_block_renders_content_wrapper_with_children() {
        // `<div class="exampleblock">` holds the children in Ruby's
        // `<div class="content">` (the box below the title), the body parsed
        // normally (`*world*` → `<strong>`).
        let html = render("====\nHello *world*.\n====");
        assert!(
            html.contains(
                "<div class=\"exampleblock\">\n<div class=\"content\">\n<p>Hello <strong>world</strong>.</p>\n</div>\n</div>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn example_block_id_and_roles_on_wrapper() {
        // id/roles hang on the `exampleblock` div (no extra wrapper), as elsewhere.
        let html = render("[#ex.box]\n====\nhi\n====");
        assert!(
            html.contains("<div class=\"exampleblock box\" id=\"ex\">"),
            "got: {html}"
        );
    }

    #[test]
    fn example_style_paragraph_renders_as_example() {
        let html = render("[example]\nJust text.");
        assert!(
            html.contains(
                "<div class=\"exampleblock\">\n<div class=\"content\">\nJust text.\n</div>\n</div>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn example_stylesheet_rule_is_shipped() {
        let html = render_standalone("Hello.");
        assert!(html.contains(".exampleblock"), "stylesheet missing: {html}");
    }

    #[test]
    fn sidebar_block_renders_aside_with_children() {
        // One semantic `<aside class="sidebarblock">` wrapping the rendered children
        // (no nested `.content`), the body parsed normally (`*world*` → `<strong>`).
        let html = render("****\nHello *world*.\n****");
        assert!(
            html.contains(
                "<aside class=\"sidebarblock\">\n<p>Hello <strong>world</strong>.</p>\n</aside>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn sidebar_block_id_and_roles_on_aside() {
        // id/roles hang on the `sidebarblock` aside (no extra wrapper), as elsewhere.
        let html = render("[#sb.box]\n****\nhi\n****");
        assert!(
            html.contains("<aside class=\"sidebarblock box\" id=\"sb\">"),
            "got: {html}"
        );
    }

    #[test]
    fn sidebar_style_paragraph_renders_as_sidebar() {
        let html = render("[sidebar]\nJust text.");
        assert!(
            html.contains("<aside class=\"sidebarblock\">\nJust text.\n</aside>"),
            "got: {html}"
        );
    }

    #[test]
    fn sidebar_title_renders_inside_aside() {
        // The `.Title` goes just inside the `<aside>`, before the body (sidebars are
        // not caption-numbered, so the title carries no `Example N.` prefix).
        let html = render(".My note\n****\nhi\n****");
        assert!(
            html.contains(
                "<aside class=\"sidebarblock\">\n<header class=\"title\">My note</header>\n<p>hi</p>\n</aside>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn sidebar_child_block_title_stays_a_block_title() {
        // Without Ruby's content wrapper a child's title is a direct child of the
        // aside too; only the sidebar's own title is its `header`, so the
        // stylesheet styles them apart (an untitled sidebar starting with a
        // titled listing has no `header`).
        let html = render("****\n.Listing title\n----\ncode\n----\n****");
        assert!(
            html.contains(
                "<aside class=\"sidebarblock\">\n<div class=\"title\">Listing title</div>"
            ),
            "got: {html}"
        );
        assert!(!html.contains("<header"), "got: {html}");
        let css = render_standalone("Hello.");
        assert!(css.contains(".sidebarblock > header.title {"), "got: {css}");
    }

    #[test]
    fn sidebar_stylesheet_rule_is_shipped() {
        let html = render_standalone("Hello.");
        assert!(html.contains(".sidebarblock"), "stylesheet missing: {html}");
    }

    #[test]
    fn open_block_renders_div_with_children() {
        // One `<div class="openblock">` wrapping the rendered children (no nested
        // `.content`), the body parsed normally (`*world*` → `<strong>`).
        let html = render("--\nHello *world*.\n--");
        assert!(
            html.contains(
                "<div class=\"openblock\">\n<p>Hello <strong>world</strong>.</p>\n</div>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn open_block_id_and_roles_on_div() {
        let html = render("[#o.box]\n--\nhi\n--");
        assert!(
            html.contains("<div class=\"openblock box\" id=\"o\">"),
            "got: {html}"
        );
    }

    #[test]
    fn open_style_paragraph_renders_as_open() {
        let html = render("[open]\nJust text.");
        assert!(
            html.contains("<div class=\"openblock\">\nJust text.\n</div>"),
            "got: {html}"
        );
    }

    #[test]
    fn quote_style_on_open_renders_as_quote_not_openblock() {
        // The masquerade is a parser concern; by render time a `[quote]` on `--` is a
        // genuine quote block, so it renders the `quoteblock` figure, not an openblock.
        let html = render("[quote]\n--\nMasqueraded.\n--");
        assert!(
            html.contains("<figure class=\"quoteblock\">"),
            "got: {html}"
        );
        // No openblock *element* is rendered (the shipped stylesheet still defines a
        // `.openblock` rule, so we check the rendered tag, not the CSS).
        assert!(!html.contains("<div class=\"openblock\""), "got: {html}");
    }

    #[test]
    fn open_block_has_no_box_of_its_own_like_ruby() {
        // Ruby's openblock has no border, background or margin: the children's
        // margins pass through it, so the stylesheet styles no `.openblock`.
        let html = render("--\nHello.\n--");
        assert!(html.contains("<div class=\"openblock\">"), "{html}");
        assert!(!STYLESHEET.contains(".openblock {"));
        assert!(!STYLESHEET.contains(".openblock > :last-child"));
    }

    #[test]
    fn paragraph_title_renders_before_the_element() {
        // adoctra has no wrapping `<div class="paragraph">`, so the title is a
        // sibling `<div class="title">` rendered immediately before the `<p>`.
        let html = render(".A caption\nBody.");
        assert!(
            html.contains("<div class=\"title\">A caption</div>\n<p>Body.</p>"),
            "got: {html}"
        );
    }

    #[test]
    fn block_title_renders_inline_markup() {
        let html = render(".A *bold* caption\nBody.");
        assert!(
            html.contains("<div class=\"title\">A <strong>bold</strong> caption</div>"),
            "got: {html}"
        );
    }

    #[test]
    fn listing_title_renders_before_pre() {
        let html = render(".Code\n----\nx\n----");
        assert!(
            html.contains("<div class=\"title\">Code</div>\n<pre"),
            "got: {html}"
        );
    }

    #[test]
    fn example_title_renders_above_the_content_box() {
        // The title goes inside `<div class="exampleblock">` but before the
        // content box, as in Ruby. A titled example is numbered, so the title
        // carries the `Example 1. ` caption prefix.
        let html = render(".Demo\n====\nhi\n====");
        assert!(
            html.contains(
                "<div class=\"exampleblock\">\n<div class=\"title\">Example 1. Demo</div>\n<div class=\"content\">\n<p>hi</p>\n</div>\n</div>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn data_uri_images_render_embedded_sources() {
        let mut resources = adoctra_core::MemoryResources::new();
        resources
            .insert(
                "/d/main.adoc",
                ":data-uri:\n:icons:\n:iconsdir: .\n\nimage::a.png[A]\n\nimage:a.png[] x\n\nNOTE: n",
            )
            .unwrap();
        for name in ["/d/a.png", "/d/note.png"] {
            resources.insert_binary(name, b"foo".to_vec()).unwrap();
        }
        let mut sources = adoctra_core::SourceMap::new();
        let source_id = sources.load("/d/main.adoc", None, &resources).unwrap();
        let options = adoctra_core::ParseOptions {
            source_id,
            ..Default::default()
        };
        let doc = adoctra_core::parse_resource(&mut sources, &options, &resources)
            .unwrap()
            .document;
        let html = String::from_utf8(HtmlBackend::embedded().convert(&doc).unwrap()).unwrap();
        assert!(
            html.contains("<img src=\"data:image/png;base64,Zm9v\" alt=\"A\">"),
            "{html}"
        );
        assert_eq!(
            html.matches("src=\"data:image/png;base64,Zm9v\"").count(),
            3,
            "{html}"
        );
    }

    #[test]
    fn admonition_icons_replace_the_label_like_ruby() {
        // `icons=font`: Ruby's glyph titled with the label (a raw `caption=`
        // value, as Ruby inserts it, with quotes kept inside the attribute).
        let html = render(":icons: font\n\n[NOTE,caption=Say \"hi\" & go]\nx");
        assert!(
            html.contains(
                "<p class=\"admonition-title\"><i class=\"fa icon-note\" title=\"Say &quot;hi&quot; & go\"></i></p>\n<div class=\"admonition-content\">\nx\n</div>"
            ),
            "got: {html}"
        );
        // A block `icon` is an image even with font icons; other modes are
        // images under `iconsdir`.
        let html = render(":icons: font\n\n[TIP,icon=bulb]\nx\n\n:icons:\n\nWARNING: y");
        assert!(
            html.contains(
                "<p class=\"admonition-title\"><img src=\"./images/icons/bulb.png\" alt=\"Tip\"></p>"
            ),
            "got: {html}"
        );
        assert!(
            html.contains(
                "<p class=\"admonition-title\"><img src=\"./images/icons/warning.png\" alt=\"Warning\"></p>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn admonition_title_renders_after_the_label() {
        // A `.Title` on an admonition is the block's own title (distinct from the
        // `Note` label), rendered just below the label.
        let html = render(".My note\n[NOTE]\nbody");
        assert!(
            html.contains(
                "<p class=\"admonition-title\">Note</p>\n<div class=\"admonition-content\">\n<div class=\"title\">My note</div>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn untitled_block_emits_no_title_div() {
        let html = render("Just body.");
        assert!(!html.contains("class=\"title\""), "got: {html}");
    }

    #[test]
    fn block_title_stylesheet_rule_is_shipped() {
        let html = render_standalone("Hello.");
        assert!(html.contains(".title {"), "stylesheet missing: {html}");
    }

    #[test]
    fn titled_example_caption_prefixes_the_title() {
        // The resolved `"Example 1. "` caption renders verbatim inside the title
        // div, before the title text (asciidoctor's `#{caption}#{title}`).
        let html = render(".First\n====\none\n====\n\n.Second\n====\ntwo\n====");
        assert!(
            html.contains("<div class=\"title\">Example 1. First</div>"),
            "got: {html}"
        );
        assert!(
            html.contains("<div class=\"title\">Example 2. Second</div>"),
            "got: {html}"
        );
    }

    #[test]
    fn untitled_example_renders_no_caption() {
        // No title → no caption (and the counter is untouched, asserted in core).
        let html = render("====\nbody\n====");
        assert!(!html.contains("class=\"title\""), "got: {html}");
    }

    #[test]
    fn titled_listing_renders_bare_title_without_caption() {
        // Only example blocks are numbered; a titled listing keeps its bare title.
        let html = render(".Code\n----\nputs 1\n----");
        assert!(
            html.contains("<div class=\"title\">Code</div>"),
            "got: {html}"
        );
    }

    // --- quote & verse blocks ---

    #[test]
    fn quote_block_renders_figure_blockquote_and_attribution() {
        let html = render("[quote, Albert Einstein, Theory]\n____\nA *bold* quote.\n____");
        assert!(
            html.contains("<figure class=\"quoteblock\">"),
            "got: {html}"
        );
        assert!(
            html.contains("<blockquote>\n<p>A <strong>bold</strong> quote.</p>\n</blockquote>"),
            "got: {html}"
        );
        assert!(
            html.contains(
                "<figcaption>&#8212; Albert Einstein<br>\n<cite>Theory</cite></figcaption>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn quote_without_attribution_has_no_figcaption() {
        let html = render("____\nx\n____");
        assert!(
            html.contains("<figure class=\"quoteblock\">"),
            "got: {html}"
        );
        assert!(!html.contains("<figcaption>"), "got: {html}");
    }

    #[test]
    fn quote_id_and_roles_on_figure() {
        let html = render("[#q.box]\n____\nx\n____");
        assert!(
            html.contains("<figure class=\"quoteblock box\" id=\"q\">"),
            "got: {html}"
        );
    }

    #[test]
    fn quote_citetitle_only_omits_the_em_dash() {
        // `[quote, , Fog]` — no author, so no em dash, just the `<cite>`.
        let html = render("[quote, , Fog]\n____\nx\n____");
        assert!(
            html.contains("<figcaption><cite>Fog</cite></figcaption>"),
            "got: {html}"
        );
    }

    #[test]
    fn quote_attribution_uses_ruby_field_keys() {
        // A named field occupies the author slot; a quoted empty author keeps
        // the em dash, as asciidoctor renders it.
        let html = render("[quote, role=x, Fog]\n____\nx\n____");
        assert!(
            html.contains("<figcaption><cite>Fog</cite></figcaption>"),
            "got: {html}"
        );
        let html = render("[quote,\"\",W]\nx");
        assert!(
            html.contains("<figcaption>&#8212; <br>\n<cite>W</cite></figcaption>"),
            "got: {html}"
        );
    }

    #[test]
    fn unquoted_attribution_is_raw_and_single_quoted_is_substituted() {
        // asciidoctor emits an unquoted value as is; attribute values keep the
        // protection from their definition; single quotes run normal subs.
        let html = render(":who: A<b>\n\n[quote, *Ann* & <i>x</i> {who}, '*W* & (C)']\nx");
        assert!(
            html.contains(
                "<figcaption>&#8212; *Ann* & <i>x</i> A&lt;b&gt;<br>\n<cite><strong>W</strong> &amp; &#169;</cite></figcaption>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn list_titles_and_reftext_render_like_dot_titles_and_anchors() {
        let html = render("[#p,title=*T* & U,reftext='*R*']\npara\n\n<<p>>");
        assert!(
            html.contains("<div class=\"title\"><strong>T</strong> &amp; U</div>"),
            "got: {html}"
        );
        assert!(
            html.contains("<a href=\"#p\"><strong>R</strong></a>"),
            "got: {html}"
        );
        // A block title is carried past a section heading.
        let html = render(".T\n== S\n\npara");
        assert!(
            html.contains("<h2 id=\"_s\">S</h2>\n<div class=\"title\">T</div>"),
            "got: {html}"
        );
    }

    #[test]
    fn cataloged_inline_anchors_resolve_and_escaped_anchors_are_text() {
        let html = render(
            "p\n\nA [[a,*R* {counter:n}]] \\[[b,S]]\n\n[NOTE]\nC [[c,T]]\n\n<<a>> <<b>> <<c>>",
        );
        assert!(html.contains("A <a id=\"a\"></a> [[b,S]]"), "got: {html}");
        assert!(
            html.contains("<a href=\"#a\"><strong>R</strong> 1</a> <a href=\"#b\">[b]</a> <a href=\"#c\">[c]</a>"),
            "got: {html}"
        );
    }

    #[test]
    fn admonition_labels_and_heading_classes_follow_core() {
        // A `caption` attribute is emitted raw, as in asciidoctor; aria-label escapes.
        let html =
            render("[NOTE,caption=\"Say \\\"hi\\\" & <go>\"]\nx\n\n:tip-caption!:\n\nTIP: y");
        assert!(
            html.contains("aria-label=\"Say &quot;hi&quot; &amp; &lt;go&gt;\">\n<p class=\"admonition-title\">Say \"hi\" & <go></p>"),
            "got: {html}"
        );
        assert!(
            html.contains("data-type=\"tip\">\n<p class=\"admonition-title\"></p>"),
            "got: {html}"
        );
        let html = render("= Doc\n\n[float#f.r]\n=== F\n\n= Part");
        assert!(html.contains("<h1>Doc</h1>"), "got: {html}");
        assert!(
            html.contains("<h3 id=\"f\" class=\"float r\">F</h3>"),
            "got: {html}"
        );
        assert!(
            html.contains("<h1 id=\"_part\" class=\"sect0\">Part</h1>"),
            "got: {html}"
        );
    }

    #[test]
    fn verse_block_renders_pre_preserving_newlines() {
        let html = render("[verse]\n____\nThe fog comes\non little cat feet.\n____");
        assert!(
            html.contains("<figure class=\"verseblock\">"),
            "got: {html}"
        );
        assert!(
            html.contains("<pre class=\"verse\">The fog comes\non little cat feet.</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn verse_renders_attribution_figcaption() {
        let html = render("[verse, Carl Sandburg, Fog]\n____\nx\n____");
        assert!(
            html.contains("<figcaption>&#8212; Carl Sandburg<br>\n<cite>Fog</cite></figcaption>"),
            "got: {html}"
        );
    }

    #[test]
    fn quote_and_verse_stylesheet_rules_are_shipped() {
        let html = render_standalone("Hello.");
        assert!(
            html.contains(".quoteblock"),
            "stylesheet missing quote: {html}"
        );
        assert!(
            html.contains(".verseblock"),
            "stylesheet missing verse: {html}"
        );
    }

    // --- verbatim masquerades on a `--` open block ---

    #[test]
    fn source_style_on_open_renders_highlight_like_listing() {
        // `[source,ruby]` on a `--` block renders the same source highlight form as
        // the `----` listing: verbatim, no inline subs.
        let html = render("[source,ruby]\n--\nputs *x*\n--");
        assert!(
            html.contains(
                "<pre class=\"highlight\"><code class=\"language-ruby\" data-lang=\"ruby\">puts *x*</code></pre>"
            ),
            "got: {html}"
        );
    }

    #[test]
    fn literal_style_on_open_renders_literalblock() {
        let html = render("[literal]\n--\nverbatim *not bold*\n--");
        assert!(
            html.contains("<pre class=\"literalblock\">verbatim *not bold*</pre>"),
            "got: {html}"
        );
    }

    #[test]
    fn verse_style_on_open_renders_verseblock_preserving_newlines() {
        // `[verse, …]` on a `--` block renders the verseblock idiom: inline subs
        // apply (`*fog*` → `<strong>`), the line break survives, attribution shows.
        let html = render("[verse, Carl Sandburg, Fog]\n--\nThe *fog* comes\non feet.\n--");
        assert!(
            html.contains("<pre class=\"verse\">The <strong>fog</strong> comes\non feet.</pre>"),
            "got: {html}"
        );
        assert!(
            html.contains("<figcaption>&#8212; Carl Sandburg<br>\n<cite>Fog</cite></figcaption>"),
            "got: {html}"
        );
    }

    #[test]
    fn late_anchors_render_from_nodes_and_parts_and_drop_from_borrowed_labels() {
        let html = render(":attribute-missing: drop\n:a: [[q]]x\n\nA [[b,{nope}]] z\n\nQ {a}\n\nC [[c,{nope}]] {a}\n\n[[t]]\n.T {a}\n====\nB\n====\n\n<<t>>");
        assert!(html.contains("<p>A [[b,]] z</p>"), "{html}");
        assert!(html.contains("<p>Q <a id=\"q\"></a>x</p>"), "{html}");
        // As in Ruby, the lazy reftext reaches into the expanded value.
        assert!(html.contains("<p>C <a id=\"c\"></a>x</p>"), "{html}");
        assert!(html.contains("T <a id=\"q\"></a>x</div>"), "{html}");
        assert!(html.contains(r##"<a href="#t">T x</a>"##), "{html}");
    }

    #[test]
    fn late_xrefs_render_from_nodes_and_parts_with_roles() {
        let html = render(":id: sec\n:r: <<sec>>\n\n[[sec]]\n== S&T\n\nA <<{id}>> {r} xref:sec[x,role=r&s] \\<<sec>> <<sec,*a>> b*\n\n.T {r}\n====\nB\n====");
        assert!(
            html.contains(r##"<p>A <a href="#sec">S&amp;T</a> <a href="#sec">S&amp;T</a> <a href="#sec" class="r&amp;s">x</a> &lt;&lt;sec&gt;&gt; <a href="#sec"><strong>a</a> b</strong></p>"##),
            "{html}"
        );
        assert!(
            html.contains(r##"T <a href="#sec">S&amp;T</a></div>"##),
            "{html}"
        );
        // A value-generated reference to a missing id shows the fallback.
        let html = render(":r: xref:nope[]\n\n{r}");
        assert!(
            html.contains(r##"<p><a href="#nope">[nope]</a></p>"##),
            "{html}"
        );
    }

    #[test]
    fn xrefstyle_labels_render_captions_quotes_and_chapters() {
        let html = render(":xrefstyle: full\n\n[[ex]]\n.My *Ex*\n====\nx\n====\n\nA <<ex>> B xref:ex[xrefstyle=short]");
        assert!(
            html.contains(r##"<p>A <a href="#ex">Example 1, &#8220;My <strong>Ex</strong>&#8221;</a> B <a href="#ex">Example 1</a></p>"##),
            "{html}"
        );
        let html = render("= B\n:doctype: book\n:xrefstyle: basic\n\n[[c]]\n== Chap\n\n<<c>>");
        assert!(
            html.contains(r##"<a href="#c"><em>Chap</em></a>"##),
            "{html}"
        );
    }

    #[test]
    fn passthrough_macros_render_cross_references() {
        let html = render("[[sec]]\n== S&T\n\nA pass:c,m[<<sec>>] B pass:c,q,m[<<sec,*b*>>] C pass:c,m[<<other.adoc#f>>]");
        assert!(
            html.contains(r##"<p>A <a href="#sec">S&amp;T</a> B <a href="#sec"><strong>b</strong></a> C <a href="other.html#f">other.html</a></p>"##),
            "{html}"
        );
    }

    #[test]
    fn definition_cross_references_render_labels_fixed_at_the_definition() {
        let html = render(
            ":r: pass:c,m[<<sec>>]\n\n[[sec]]\n== S&T\n\n:s: pass:c,m[<<sec>>]\n\nA {r} B {s}",
        );
        assert!(
            html.contains(r##"<p>A <a href="#sec">[sec]</a> B <a href="#sec">S&amp;T</a></p>"##),
            "{html}"
        );
    }

    #[test]
    fn numbered_sections_render_their_number_inside_the_heading() {
        let html = render(":sectnums:\n:sectnumlevels: 2\n\n== A&B\n\n=== Sub\n\n==== Deep\n\nSee xref:_sub[xrefstyle=full].");
        assert!(html.contains(r#"<h2 id="_ab">1. A&amp;B</h2>"#), "{html}");
        assert!(html.contains(r#"<h3 id="_sub">1.1. Sub</h3>"#), "{html}");
        assert!(html.contains(r#"<h4 id="_deep">Deep</h4>"#), "{html}");
        assert!(
            html.contains(r##"<a href="#_sub">Section 1.1, &#8220;Sub&#8221;</a>"##),
            "{html}"
        );
        let html = render("= B\n:doctype: book\n:partnums:\n:sectnums:\n\n= P\n\n== C");
        assert!(
            html.contains(r#"<h1 id="_p" class="sect0">I: P</h1>"#),
            "{html}"
        );
        assert!(html.contains(r#"<h2 id="_c">1. C</h2>"#), "{html}");
    }

    fn body(html: &str) -> &str {
        html
    }

    #[test]
    fn breaks_render_like_ruby_without_metadata() {
        let html = render("[#hr.r]\n.T\n'''\n\n<<<\n\n* * *");
        assert_eq!(
            body(&html),
            "<hr>\n<div style=\"page-break-after: always;\"></div>\n<hr>\n"
        );
    }

    #[test]
    fn verbatim_paragraphs_and_source_defaults_render_like_ruby() {
        let html = render(
            ":source-language: ruby\n:tabsize: 4\n\n----\n\ta <b>\n----\n\n[listing]\n*plain*\n\n[verse,indent=1]\n   *v*",
        );
        assert!(
            html.contains(r#"<pre class="highlight"><code class="language-ruby" data-lang="ruby">    a &lt;b&gt;</code></pre>"#),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"listing\">*plain*</pre>"),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"verse\"> <strong>v</strong></pre>"),
            "{html}"
        );
    }

    #[test]
    fn fenced_code_renders_as_a_source_listing() {
        let html = render("```ruby\nputs 1 <1>\n```\n<1> x\n\n```\n<b>\n```");
        assert!(
            html.contains(r#"<pre class="highlight"><code class="language-ruby" data-lang="ruby">puts 1 <b class="conum">(1)</b></code></pre>"#),
            "{html}"
        );
        assert!(
            html.contains("<pre class=\"highlight\"><code>&lt;b&gt;</code></pre>"),
            "{html}"
        );
    }

    #[test]
    fn toc_entries_number_sections_with_the_attributes_of_the_toc() {
        // Ruby's `convert_outline` reads `sectnumlevels` and the signifiers
        // when the TOC converts, not at each heading.
        let html = render("= D\n:toc: macro\n:sectnums:\n\ntoc::[]\n\n== One\n\n:sectnumlevels: 1\n\n=== One.One\n\n== Two");
        assert!(
            html.contains(r##"<li><a href="#_one_one">1.1. One.One</a></li>"##),
            "{html}"
        );
        assert!(html.contains(r#"<h3 id="_one_one">One.One</h3>"#), "{html}");
        let html = render("= B\n:doctype: book\n:toc: macro\n:sectnums:\n:chapter-signifier: Chapter\n\n[preface]\n== P\n\ntoc::[]\n\n:chapter-signifier: Kapitel\n\n== C");
        assert!(
            html.contains(r##"<li><a href="#_c">Chapter 1. C</a></li>"##),
            "{html}"
        );
        assert!(html.contains(r#"<h2 id="_c">Kapitel 1. C</h2>"#), "{html}");
        // A signifier's markup renders in the entry as in the heading.
        let html = render(
            "= B\n:doctype: book\n:toc:\n:sectnums:\n:chapter-signifier: pass:q[*Ch* &]\n\n== C",
        );
        assert!(
            html.contains(r##"<li><a href="#_c"><strong>Ch</strong> & 1. C</a></li>"##),
            "{html}"
        );
    }

    #[test]
    fn automatic_toc_follows_the_title_and_nests_to_toclevels() {
        let html = render("= Doc\n:toc:\n\nPre\n\n== A *b* [[x]]\n\n=== A1\n\n==== A11\n\n== B link:http://x[L] anchor:q[]");
        assert!(
            body(&html).starts_with(
                "<h1>Doc</h1>\n<nav id=\"toc\" class=\"toc\">\n<div id=\"toctitle\">Table of Contents</div>\n<ul class=\"sectlevel1\">\n<li><a href=\"#x\">A <strong>b</strong></a>\n<ul class=\"sectlevel2\">\n<li><a href=\"#_a1\">A1</a></li>\n</ul>\n</li>\n<li><a href=\"#_b_l\">B L </a></li>\n</ul>\n</nav>\n<section id=\"preamble\">"
            ),
            "{html}"
        );
        // Without a title the TOC comes first; numbers and appendix captions
        // precede the titles, and toclevels deepens the outline.
        let html = render(":toc: left\n:toclevels: 3\n:sectnums:\n:toc-title: Содержание & co\n\n== A\n\n=== A1\n\n==== A11\n\n[appendix]\n== App");
        assert!(
            body(&html).starts_with("<nav id=\"toc\" class=\"toc\">\n<div id=\"toctitle\">Содержание &amp; co</div>\n<ul class=\"sectlevel1\">\n<li><a href=\"#_a\">1. A</a>\n<ul class=\"sectlevel2\">\n<li><a href=\"#_a1\">1.1. A1</a>\n<ul class=\"sectlevel3\">\n<li><a href=\"#_a11\">1.1.1. A11</a></li>"),
            "{html}"
        );
        assert!(
            html.contains("<li><a href=\"#_app\">Appendix A: App</a></li>"),
            "{html}"
        );
        // A book outline starts at its parts.
        let html = render("= B\n:doctype: book\n:toc:\n:toclevels: 1\n\n= P\n\n== C\n\n=== S");
        assert!(
            html.contains("<ul class=\"sectlevel0\">\n<li><a href=\"#_p\">P</a>\n<ul class=\"sectlevel1\">\n<li><a href=\"#_c\">C</a></li>\n</ul>\n</li>\n</ul>"),
            "{html}"
        );
        // No sections, no TOC; a body `:toc:` does not enable it.
        assert!(!body(&render("= D\n:toc:\n\ntext")).contains("<nav"));
        assert!(!body(&render("= D\n\n:toc:\n\n== A")).contains("<nav"));
    }

    #[test]
    fn containers_register_after_their_content_like_ruby() {
        let html = render("[[q,Quote]]\n____\n[[q2,Quote]]\nin\n____\n\n[#o]\n.T {empty}<<i>>\n====\n[[i,Inner]]\nx\n====\n\n<<Quote>> <<o>>");
        assert!(
            html.contains("<p><a href=\"#q2\">Quote</a> <a href=\"#o\">T Inner</a></p>"),
            "{html}"
        );
    }

    #[test]
    fn nested_documents_render_their_title_like_ruby() {
        // Ruby's `convert_embedded` of the inner document: hidden by default.
        let html = render("|===\na|\n= In\n\npre\n\n== S\n\nx\n|===");
        assert!(!html.contains("<h1"), "{html}");
        assert!(
            html.contains("<section id=\"preamble\">\n<p>pre</p>"),
            "{html}"
        );
        let html = render("|===\na|\n= In *b*\n:showtitle:\n\nc\n|===");
        assert!(
            html.contains("<div class=\"content\"><h1>In <strong>b</strong></h1>\n<p>c</p>"),
            "{html}"
        );
    }

    #[test]
    fn nested_documents_render_their_own_toc_like_ruby() {
        // After the title, with the inner document's sections and header
        // (an inherited `toc-title` stays locked, like Ruby's overrides).
        let html = render("= Out\n:toc:\n\n== O\n\n|===\na|\n= In\n:toc:\n:toc-title: Inner\n:showtitle:\n\n== S\n\nx\n|===");
        assert!(
            html.contains("<div class=\"content\"><h1>In</h1>\n<nav id=\"toc\" class=\"toc\">\n<div id=\"toctitle\">Table of Contents</div>\n<ul class=\"sectlevel1\">\n<li><a href=\"#_s\">S</a></li>\n</ul>\n</nav>"),
            "{html}"
        );
        // At the end of its preamble, or at its macro.
        let html = render("|===\na|\n= In\n:toc: preamble\n\npre\n\n== S\n|===");
        assert!(
            html.contains("<p>pre</p>\n<nav id=\"toc\" class=\"toc\">"),
            "{html}"
        );
        let html = render("|===\na|\n= In\n:toc: macro\n\ntoc::[]\n\n== S\n|===");
        assert!(
            html.contains("<div id=\"toctitle\" class=\"title\">"),
            "{html}"
        );
        // A cell without its own `toc` lists nothing, even in a TOC document.
        let html = render("= Out\n:toc:\n\n== O\n\n|===\na|\n== S\n|===");
        assert_eq!(html.matches("<nav id=\"toc\"").count(), 1, "{html}");
    }

    #[test]
    fn doctitle_replacements_convert_their_stored_value_like_ruby() {
        // A whole-value passthrough stores markup, which the title escapes;
        // a partial one is literal and converts in the title.
        for (source, expected) in [
            ("pass:q[*New*]", "<h1>&lt;strong&gt;New&lt;/strong&gt;</h1>"),
            (
                "pass:q[*New*] {empty}*x*",
                "<h1><strong>New</strong> <strong>x</strong></h1>",
            ),
        ] {
            let doc = adoctra_core::parse(&format!("= D\n:doctitle: {source}\n:showtitle:\n\nb"))
                .document;
            let html = String::from_utf8(HtmlBackend::embedded().convert(&doc).unwrap()).unwrap();
            assert!(html.contains(expected), "{html}");
        }
    }

    #[test]
    fn captions_render_their_markup_like_ruby() {
        // Attribute values and `caption=` keep Ruby's stored markup.
        let html = render(":example-caption: pass:q[*Ex*]\n:table-caption: pass:q[_T_]\n\n.A\n====\nx\n====\n\n.B\n|===\n|c\n|===\n\n[caption=\"<i>C</i> \"]\n.D\n====\ny\n====\n\n[NOTE,caption='*Hi* &']\nz");
        for expected in [
            "<div class=\"title\"><strong>Ex</strong> 1. A</div>",
            "<caption class=\"title\"><em>T</em> 1. B</caption>",
            "<div class=\"title\"><i>C</i> D</div>",
            "<p class=\"admonition-title\"><strong>Hi</strong> &amp;</p>",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
        // Section signifiers too, in the heading and the TOC.
        let html = render(":doctype: book\n:sectnums:\n:toc:\n:chapter-signifier: pass:q[*Ch*]\n:appendix-caption: pass:q[_Ap_]\n\n== A\n\n[appendix]\n== B");
        for expected in [
            "<li><a href=\"#_a\"><strong>Ch</strong> 1. A</a></li>",
            "<h2 id=\"_a\"><strong>Ch</strong> 1. A</h2>",
            "<h2 id=\"_b\"><em>Ap</em> A: B</h2>",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
        // A plain caption is escaped text.
        let html = render(":example-caption: A <b>\n\n.T\n====\nx\n====");
        assert!(
            html.contains("<div class=\"title\">A &lt;b&gt; 1. T</div>"),
            "{html}"
        );
    }

    #[test]
    fn reference_labels_convert_their_titles_in_the_macros_stage() {
        // Ruby converts the target title inside the macros stage, before the
        // paragraph's footnote.
        let html = render("<<t>> footnote:[one]\n\n[#t]\n.T footnote:[two]\n----\nx\n----");
        assert!(
            html.contains("<p><a href=\"#t\">T <sup class=\"footnote\">[1]</sup></a> <sup class=\"footnote\">[<a id=\"_footnoteref_2\" class=\"footnote\" href=\"#_footnotedef_2\" title=\"View footnote.\">2</a>]</sup></p>"),
            "{html}"
        );
        assert!(
            html.contains(
                "<div class=\"title\">T <sup class=\"footnote\">[<a id=\"_footnoteref_1\""
            ),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"#_footnoteref_1\">1</a>. two\n"),
            "{html}"
        );
    }

    #[test]
    fn titles_without_ids_convert_in_the_toc_first() {
        // Ruby converts such titles at their first use: the TOC.
        let html = render(
            "= D\n:sectids!:\n:toc:\n\n== A {counter:n} *b*\n\np {n}\n\n== B {counter:n}\n\nq {n}",
        );
        assert!(
            html.contains(
                "<li><a href=\"#\">A 1 <strong>b</strong></a></li>\n<li><a href=\"#\">B 2</a></li>"
            ),
            "{html}"
        );
        assert!(
            html.contains("<h2>A 1 <strong>b</strong></h2>\n<p>p 2</p>"),
            "{html}"
        );
        assert!(html.contains("<h2>B 2</h2>\n<p>q 2</p>"), "{html}");
        // A standalone `<title>` converts the first section's title.
        let html = render_standalone(":sectids!:\n\npara\n\n:x: 1\n\n== A {x}\n\np {x}");
        assert!(html.contains("<title>A {x}</title>"), "{html}");
        assert!(html.contains("<h2>A {x}</h2>\n<p>p 1</p>"), "{html}");
    }

    #[test]
    fn preamble_toc_closes_the_preamble() {
        let html = render("= D\n:toc: preamble\n:toc-class: side\n\nPre\n\n== A");
        assert!(
            html.contains("<section id=\"preamble\">\n<p>Pre</p>\n<nav id=\"toc\" class=\"side\">\n<div id=\"toctitle\">Table of Contents</div>\n<ul class=\"sectlevel1\">\n<li><a href=\"#_a\">A</a></li>\n</ul>\n</nav>\n</section>"),
            "{html}"
        );
        // Without a preamble there is no TOC at all.
        assert!(!body(&render("= D\n:toc: preamble\n\n== A")).contains("<nav"));
    }

    #[test]
    fn toc_macro_renders_at_its_position_only_with_macro_placement() {
        let html = render("= D\n:toc: macro\n:toc-class: tc\n\n====\n.Contents *x*\ntoc::[levels=1]\n====\n\n[[t2]]\ntoc::[role=side,title=Second]\n\n== A\n\n=== B");
        assert!(
            html.contains("<div class=\"exampleblock\">\n<div class=\"content\">\n<nav id=\"toc\" class=\"tc\">\n<div id=\"toctitle\" class=\"title\">Contents <strong>x</strong></div>\n<ul class=\"sectlevel1\">\n<li><a href=\"#_a\">A</a></li>\n</ul>\n</nav>\n</div>\n</div>"),
            "{html}"
        );
        assert!(
            html.contains("<nav id=\"t2\" class=\"side\">\n<div id=\"t2title\" class=\"title\">Second</div>\n<ul class=\"sectlevel1\">\n<li><a href=\"#_a\">A</a>\n<ul class=\"sectlevel2\">"),
            "{html}"
        );
        // Any other placement disables the macro (and keeps the automatic TOC).
        let html = render("= D\n:toc:\n\ntoc::[]\n\n== A");
        assert_eq!(body(&html).matches("<nav").count(), 1, "{html}");
        assert!(html.contains("<!-- toc disabled -->"), "{html}");
        assert!(render("= D\n\ntoc::[]\n\n== A").contains("<!-- toc disabled -->"));
        assert!(render("= D\n:toc: macro\n\ntoc::[]").contains("<!-- toc disabled -->"));
    }

    #[test]
    fn toc_helpers_follow_ruby() {
        assert_eq!(
            drop_anchors(
                "<a id=\"x\"></a>A <a href=\"#y\" class=\"bare\">y</a> <abbr>z</abbr> <a>w</a> <b"
            ),
            "A y <abbr>z</abbr> w <b"
        );
        for (value, expected) in [
            ("3", 3),
            (" 2x", 2),
            ("-1", -1),
            ("+4", 4),
            ("x", 0),
            ("", 0),
        ] {
            assert_eq!(ruby_to_i(value), expected, "{value}");
        }
        assert_eq!(ruby_to_i("99999999999999999999"), i64::MAX);
    }

    #[test]
    fn book_partintro_renders_only_inside_a_part() {
        let html = render("= B\n:doctype: book\n\n= P\n\nIntro *a*.\n\nMore.\n\n== C\n\n[partintro]\n--\nhidden\n--");
        assert!(
            html.contains("<h1 id=\"_p\" class=\"sect0\">P</h1>\n<div class=\"openblock partintro\">\n<p>Intro <strong>a</strong>.</p>\n<p>More.</p>\n</div>\n<section class=\"sect1\">"),
            "{html}"
        );
        // A partintro outside a part is excluded, like Ruby's converter.
        assert!(!html.contains("hidden"), "{html}");
        // Outside a book there is no partintro container at all.
        let html = render("= A\n\n= P\n\n[partintro]\nhidden\n\n== C");
        let body = &html;
        assert!(
            !body.contains("hidden") && !body.contains("partintro"),
            "{html}"
        );
    }

    #[test]
    fn abstract_and_styled_open_blocks_render_like_ruby() {
        let html =
            render("= A\n\n[abstract.r#a]\n.T\nAbs *b*.\n\n[foo]\n--\nx\n--\n\n[open]\n--\ny\n--");
        assert!(
            html.contains("<figure class=\"quoteblock abstract r\" id=\"a\">\n<div class=\"title\">T</div>\n<blockquote>\nAbs <strong>b</strong>.\n</blockquote>\n</figure>"),
            "{html}"
        );
        // Any style that does not masquerade becomes a class; `open` does not.
        assert!(
            html.contains("<div class=\"openblock foo\">\n<p>x</p>"),
            "{html}"
        );
        assert!(
            html.contains("<div class=\"openblock\">\n<p>y</p>"),
            "{html}"
        );
        // A headerless book starting with an abstract has no preamble, so
        // every abstract directly in the document is excluded...
        let html = render(":doctype: book\n\n[abstract]\nhidden\n\nx\n\n[abstract]\nhidden");
        assert!(
            !html.contains("hidden") && html.contains("<p>x</p>"),
            "{html}"
        );
        // ...while one inside the preamble renders.
        let html = render(":doctype: book\n\nx\n\n[abstract]\nshown");
        assert!(
            html.contains(
                "<section id=\"preamble\">\n<p>x</p>\n<figure class=\"quoteblock abstract\">"
            ),
            "{html}"
        );
    }

    #[test]
    fn preface_title_is_not_rendered() {
        let html = render("= B\n:doctype: book\n:preface-title: Fore\n\nPre\n\n== C");
        assert!(!html.contains("Fore"), "{html}");
        assert!(
            html.contains("<section id=\"preamble\">\n<p>Pre</p>\n</section>"),
            "{html}"
        );
    }

    #[test]
    fn appendix_sections_render_localized_captions() {
        let html = render("= Doc\n:appendix-caption: Приложение\n:appendix-refsig: Прил.\n\n[appendix]\n= A&B\n\n=== Sub\n\nSee xref:_ab[xrefstyle=full].");
        assert!(
            html.contains("<section class=\"sect1\">\n<h2 id=\"_ab\">Приложение A: A&amp;B</h2>"),
            "{html}"
        );
        assert!(html.contains(r#"<h3 id="_sub">Sub</h3>"#), "{html}");
        assert!(
            html.contains(r##"<a href="#_ab">Прил. A, <em>A&amp;B</em></a>"##),
            "{html}"
        );
    }

    #[test]
    fn interdocument_and_natural_xrefs_render_resolved_targets() {
        let html = render(
            ":p: xref:o&p.adoc#v[V,window=_blank]\n:n: <<Sec Title>>\n\n[[sec]]\n== Sec Title\n\nA <<other.adoc#f>> B xref:other.adoc#f[T,role=r,window=_blank,opts=nofollow] C {p} D <<Sec Title>> E {n} F <<#>>",
        );
        assert!(
            html.contains(concat!(
                r##"<p>A <a href="other.html#f">other.html</a> "##,
                r##"B <a href="other.html#f" class="r" target="_blank" rel="nofollow noopener">T</a> "##,
                r##"C <a href="o&amp;p.html#v" target="_blank" rel="noopener">V</a> "##,
                r##"D <a href="#sec">Sec Title</a> E <a href="#sec">Sec Title</a> "##,
                r##"F <a href="#">Sec Title</a></p>"##
            )),
            "{html}"
        );
    }

    #[test]
    fn a_dropped_asciidoc_cell_is_not_rendered_but_lends_its_title() {
        // Ruby registers the dropped cell's section id: the later section
        // keeps its id in the output, the reference shows the dropped title.
        let html = render(
            "[cols=\"a,a\"]\n|===\n|a |b\n|[[y]]\n== S\n\n.Blk\n[#q]\n====\nx\n====\n|===\n\n[[y]]\n== T\n\n<<y>> <<q>>",
        );
        assert!(!html.contains("<p>x</p>"), "{html}");
        assert!(!html.contains(">S</h"), "{html}");
        assert!(html.contains(r#"<h2 id="y">T</h2>"#), "{html}");
        assert!(
            html.contains(r##"<a href="#y">S</a> <a href="#q">Blk</a>"##),
            "{html}"
        );
    }

    #[test]
    fn a_top_reference_in_a_section_title_renders_the_early_document_title() {
        // The document title converts once, for the reference while reading
        // (its counter steps there); the heading and the label show it.
        let html = render("= T {counter:c}\n:showtitle:\n\n== n<<#>> {c}");
        assert!(html.contains("<h1>T 2</h1>"), "{html}");
        assert!(
            html.contains(r##"<h2 id="_nt_2_1">n<a href="#">T 2</a> 1</h2>"##),
            "{html}"
        );
        // A reference inside the title being converted shows `[^top]`.
        let html = render("= T <<#>>\n:showtitle:\n\n== n<<#>>");
        assert!(
            html.contains(r##"<h1>T <a href="#">[^top]</a></h1>"##),
            "{html}"
        );
        assert!(
            html.contains(r##"<h2 id="_nt_top">n<a href="#">T [^top]</a></h2>"##),
            "{html}"
        );
    }

    #[test]
    fn single_quoted_link_fields_keep_replacement_references() {
        let html = render("mailto:a@b[l,'x--y z'] https://e.org['x--y',role='a--b']");
        assert!(
            html.contains(r#"href="mailto:a@b?subject=x%26%238212%3B%26%238203%3By%20z""#),
            "{html}"
        );
        assert!(html.contains(r#"class="a&#8212;&#8203;b""#), "{html}");
    }

    #[test]
    fn base_typography_and_column_follow_asciidoctor_stylesheet() {
        // Ruby's fonts, colours, sizes and column; the visual-v1 profile
        // (scripts/visual.py) checks the rendered result.
        for rule in [
            r#"--adoctra-font: "Noto Serif", "DejaVu Serif", serif;"#,
            r#"--adoctra-heading-font: "Open Sans", "DejaVu Sans", sans-serif;"#,
            r#"--adoctra-mono: "Droid Sans Mono", "DejaVu Sans Mono", monospace;"#,
            "--adoctra-fg: rgb(0 0 0 / 0.8);",
            "--adoctra-heading-fg: #ba3925;",
            "--adoctra-title-fg: #7a2518;",
            "--adoctra-link: #2156a5;",
            "--adoctra-code-bg: #f7f7f8;",
            "  margin: 0 0 1.25rem;\n  font-size: 1.0625rem;",
            // Ruby's layout rules select by id, unscoped, like `#header,
            // #content,#footnotes,#footer{...margin:0 auto...}`: a section
            // whose id is `header` or `footer` takes them too.
            ":is(#header, #content, #footnotes, #footer) {\n  position: relative;\n  width: 100%;\n  max-width: 62.5em;\n  margin: 0 auto;\n  padding-inline: 0.9375em;",
            "#footer {\n  max-width: none;\n  padding: 1.25em;\n  background: rgb(0 0 0 / 0.8);",
            "h1 { font-size: 2.125em; }",
            "  h1 { font-size: 2.75em; }",
            "section.sect1 + section.sect1 { border-block-start: 1px solid var(--adoctra-section-rule); }",
        ] {
            assert!(STYLESHEET.contains(rule), "{rule}");
        }
        assert!(!STYLESHEET.contains("system-ui"));
        // Ruby's block boxes and layouts.
        for rule in [
            "  line-height: 1;\n  color: var(--adoctra-fg);",
            "  border: 1px solid #e0e0dc;\n  border-radius: 4px;\n  background: #fffef7;",
            "  border: 1px solid #dbdbd6;\n  border-radius: 4px;\n  background: #f3f3f2;",
            "  content: \"\\201c\";",
            "aside.admonition {\n  display: table;",
            "table.grid-all > * > tr > * { border-width: 1px; }",
            "dl dd { margin: 0 0 1.25em 1.125em; }",
            "figure:is(.imageblock, .videoblock, .audioblock) { margin: 0 0 1.25em; }",
            "#content #toc {\n  border: 1px solid #e0e0dc;",
        ] {
            assert!(STYLESHEET.contains(rule), "{rule}");
        }
        // A `max-width` inline style narrows the footer band, centred.
        let html = render_standalone(":max-width: 60em\n\nx");
        assert!(html.contains(r#"<footer id="footer" style="max-width: 60em;">"#));
    }

    #[test]
    fn inline_doctype_outputs_the_first_blocks_content_like_ruby() {
        // Ruby's `Document#convert` with `doctype=inline`: the first block's
        // content only, standalone or embedded alike, no newline.
        let inline = |source: &str| {
            let mut options = adoctra_core::ParseOptions::default();
            options.attributes.set("doctype", "inline");
            let doc = adoctra_core::parse_with_options(source, &options).document;
            let standalone = HtmlBackend::new().render(&doc);
            assert_eq!(standalone, HtmlBackend::embedded().render(&doc), "{source}");
            standalone
        };
        // paragraphs_test.rb: only the first paragraph, formatted.
        let output = inline(
            "http://asciidoc.org[AsciiDoc] is a _lightweight_ markup language...\n\nignored",
        );
        assert_eq!(
            output.html,
            "<a href=\"http://asciidoc.org\">AsciiDoc</a> is a <em>lightweight</em> markup language&#8230;&#8203;"
        );
        assert!(output.warnings.is_empty());
        for (source, html) in [
            ("----\nx < y\n----", "x &lt; y"),
            ("....\nlit\n....", "lit"),
            ("++++\n<b>raw</b>\n++++", "<b>raw</b>"),
            ("[stem]\n++++\nx^2\n++++", "x^2"),
            ("[verse]\na *b*\nc", "a <strong>b</strong>\nc"),
            ("NOTE: a *note*", "a <strong>note</strong>"),
            ("[example]\nex", "ex"),
            ("[quote, Author]\nq", "q"),
            ("= Title\n\npara", "para"),
            ("// only a comment", ""),
        ] {
            let output = inline(source);
            assert_eq!(output.html, html, "{source}");
            assert!(output.warnings.is_empty(), "{source}");
        }
        // Compound or empty content is no candidate: a warning, no output.
        for source in [
            "* bullet",
            "== Section",
            "image::tiger.png[]",
            "= Title",
            "|===\n|a\n|===",
            "====\ncompound\n====",
            "<<<",
        ] {
            let output = inline(source);
            assert_eq!(output.html, "", "{source}");
            assert_eq!(
                output.warnings,
                ["no inline candidate; use the inline doctype to convert a single paragragh, verbatim, or raw block"],
                "{source}"
            );
        }
    }

    #[test]
    fn inline_doctype_highlights_a_source_listing_with_rouge_like_ruby() {
        // `Block#content` of a source listing applies Rouge's `highlight`
        // (line numbers count the blank edge lines); highlight.js works in
        // the client, so its content stays text. An empty body is not
        // highlighted.
        let inline = |source: &str, highlighter: &str| {
            let mut options = adoctra_core::ParseOptions::default();
            options.attributes.set("doctype", "inline");
            options.attributes.set("source-highlighter", highlighter);
            let doc = adoctra_core::parse_with_options(source, &options).document;
            HtmlBackend::new().render(&doc).html
        };
        for (source, highlighter, html) in [
            (
                "[source%linenums,java]\n----\n\nint a; // <1>\n----",
                "rouge",
                "<table class=\"linenotable\"><tbody><tr><td class=\"linenos gl\"><pre class=\"lineno\">1\n2\n</pre></td><td class=\"code\"><pre>\n<span class=\"kt\">int</span> <span class=\"n\">a</span><span class=\"o\">;</span> // <b class=\"conum\">(1)</b>\n</pre></td></tr></tbody></table>",
            ),
            (
                "[source,java]\n----\nint b;\n----",
                "rouge",
                "<span class=\"kt\">int</span> <span class=\"n\">b</span><span class=\"o\">;</span>",
            ),
            ("[source,java]\n----\n----", "rouge", ""),
            ("[source,java]\n----\nint c;\n----", "highlightjs", "int c;"),
            (
                "[source,java]\nint d;",
                "rouge",
                "<span class=\"kt\">int</span> <span class=\"n\">d</span><span class=\"o\">;</span>",
            ),
        ] {
            assert_eq!(inline(source, highlighter), html, "{source}");
        }
        // An AsciiDoc cell's inner document uses the same highlighter.
        let mut options = adoctra_core::ParseOptions::default();
        options.attributes.set("source-highlighter", "rouge");
        let doc = adoctra_core::parse_with_options(
            "|===\na|\n:doctype: inline\n\n[source,java]\n----\nint e;\n----\n|===",
            &options,
        )
        .document;
        let html = HtmlBackend::embedded().render(&doc).html;
        assert!(
            html.contains("<div class=\"content\"><span class=\"kt\">int</span> <span class=\"n\">e</span><span class=\"o\">;</span></div></td>"),
            "{html}"
        );
    }

    #[test]
    fn header_details_need_a_document_title_like_ruby() {
        // attributes_test.rb: author attributes from the API without a title.
        let mut options = adoctra_core::ParseOptions::default();
        options.attributes.set("author", "Linus Torvalds");
        options.attributes.set("revnumber", "1.0");
        let doc = adoctra_core::parse_with_options("x", &options).document;
        let html = HtmlBackend::new().render(&doc).html;
        assert!(html.contains("<header id=\"header\">\n</header>"), "{html}");
        let doc = adoctra_core::parse_with_options("= T\n\nx", &options).document;
        let html = HtmlBackend::new().render(&doc).html;
        assert!(html.contains("<span id=\"author\" class=\"author\">Linus Torvalds</span>"));
    }

    #[test]
    fn an_asciidoc_cell_with_the_inline_doctype_renders_inline() {
        // tables_test.rb: the inner document converts like Ruby's inline doctype.
        let doc = adoctra_core::parse("|===\na|\n:doctype: inline\n\ncontent\n|===").document;
        let html = HtmlBackend::embedded().render(&doc).html;
        assert!(
            html.contains("<div class=\"content\">content</div></td>"),
            "{html}"
        );
    }

    #[test]
    fn built_in_roles_follow_asciidoctor_stylesheet() {
        // Ruby's text roles with its colours, defined after the components.
        let roles = STYLESHEET
            .split("--- Built-in roles")
            .nth(1)
            .expect("roles section");
        for rule in [
            ".big { font-size: larger; }",
            ".small { font-size: smaller; }",
            ".underline { text-decoration: underline; }",
            ".overline { text-decoration: overline; }",
            ".line-through { text-decoration: line-through; }",
            ".red { color: #bf0000; }",
            ".red-background { background: #fa0000; }",
            ".green { color: #006000; }",
            ".yellow-background { background: #fafa00; }",
            ".white { color: #bfbfbf; }",
            ".black-background { background: #000; }",
        ] {
            assert!(roles.contains(rule), "{rule}");
        }
        assert_eq!(roles.matches("-background { background:").count(), 16);
        // Content that sets its own colour in Ruby keeps it under a block role.
        assert!(roles.contains("pre:is(.listing, .literalblock, .highlight) {"));
        assert!(
            roles.contains("aside.admonition > .admonition-title { color: var(--adoctra-fg); }")
        );
        assert!(!STYLESHEET.contains("sup.footnoteref.red"));
        // Roles reach the elements: inline spans, blocks and the unresolved
        // footnote reference.
        let html = render("x [.red]#a# [.white.navy-background]#b# footnote:x[]\n\n[.big.underline]\nc\n\n[.maroon]\n----\nd\n----");
        assert!(
            html.contains(
                "<span class=\"red\">a</span> <span class=\"white navy-background\">b</span>"
            ),
            "{html}"
        );
        assert!(html.contains("<sup class=\"footnoteref red\""), "{html}");
        assert!(html.contains("<p class=\"big underline\">c</p>"), "{html}");
        assert!(
            html.contains("<pre class=\"listing maroon\">d</pre>"),
            "{html}"
        );
    }

    #[test]
    fn font_icons_link_the_icon_font_stylesheet_like_ruby() {
        let link = |src: &str| {
            render_standalone(src)
                .lines()
                .filter(|l| l.starts_with("<link rel=\"stylesheet\""))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let cdn = "//cdnjs.cloudflare.com/ajax/libs/font-awesome/4.7.0/css/font-awesome.min.css";
        assert_eq!(
            link(":icons: font\n\nx"),
            [format!("<link rel=\"stylesheet\" href=\"https:{cdn}\">")]
        );
        assert_eq!(
            link(":icons: font\n:asset-uri-scheme:\n\nx"),
            [format!("<link rel=\"stylesheet\" href=\"{cdn}\">")]
        );
        assert_eq!(
            link(":icons: font\n:iconfont-cdn: //c/fa.css?a&b\n\nx"),
            ["<link rel=\"stylesheet\" href=\"//c/fa.css?a&amp;b\">"]
        );
        assert_eq!(
            link(":icons: font\n:iconfont-remote!:\n\nx"),
            ["<link rel=\"stylesheet\" href=\"./font-awesome.css\">"]
        );
        assert_eq!(
            link(
                ":icons: font\n:iconfont-remote!:\n:stylesdir: css/a b\n:iconfont-name: fa 5\n\nx"
            ),
            ["<link rel=\"stylesheet\" href=\"css/a%20b/fa%205.css\">"]
        );
        // The head reads the header: image icons, a body assignment and an
        // unset mode link nothing.
        for src in [
            ":icons:\n\nx",
            "x\n\n:icons: font",
            ":icons: font\n:icons!:\n\nx",
        ] {
            assert!(link(src).is_empty(), "{src}");
        }
        // The icon font renders `icon:` glyphs.
        let html = render_standalone(":icons: font\n\nicon:heart[2x]");
        assert!(
            html.contains("font-awesome.min.css\">\n</head>")
                || html.contains("font-awesome.min.css\">\n<"),
            "{html}"
        );
        assert!(
            html.contains("<i class=\"fa fa-heart fa-2x\"></i>"),
            "{html}"
        );
    }

    #[test]
    fn inline_images_and_icons_render_ruby_spans() {
        let html = render(
            ":imagesdir: img\n:img: image:v.png[V \"q\"]\n\n\
             A image:a b.png[Alt *b* & (C),20,title=T,role=r,float=left,link=l,window=_blank,opts=nofollow] \
             icon:heart[2x] {img}\n\n:icons: font\n\nicon:heart[2x,flip=h,title=L]\n\n\
             :icons:\n\nicon:x[icon=y,width=5]",
        );
        assert_eq!(
            body(&html),
            "<p>A <span class=\"image left r\"><a class=\"image\" href=\"l\" target=\"_blank\" rel=\"nofollow noopener\"><img src=\"img/a%20b.png\" alt=\"Alt <strong>b</strong> &amp; &#169;\" width=\"20\" title=\"T\"></a></span> \
             <span class=\"icon\">[heart&#93;</span> <span class=\"image\"><img src=\"img/v.png\" alt=\"V &quot;q&quot;\"></span></p>\n\
             <p><span class=\"icon\"><i class=\"fa fa-heart fa-2x fa-flip-h\" title=\"L\"></i></span></p>\n\
             <p><span class=\"icon\"><img src=\"./images/icons/y.png\" alt=\"x\" width=\"5\"></span></p>\n"
        );
    }

    #[test]
    fn video_and_audio_render_figures_with_leading_titles_and_players() {
        let html = render(
            ":imagesdir: m\n\n.A *clip*\n[[v]]\nvideo::a b.mp4[p.png,640,360,start=5,opts=\"autoplay,muted,loop\",preload=none,float=left,align=center,role=r]\n\n\
             video::id[youtube,opts=\"nofullscreen\",theme=<&>]\n\nvideo::7[vimeo]\n\n\
             .Theme\naudio::s.ogg[end=3,opts=\"autoplay,nocontrols\",role=q]\n\naudio::t.ogg[]",
        );
        assert_eq!(
            body(&html),
            "<figure id=\"v\" class=\"videoblock left text-center r\">\n<figcaption class=\"title\">A <strong>clip</strong></figcaption>\n<video src=\"m/a%20b.mp4#t=5\" width=\"640\" height=\"360\" poster=\"m/p.png\" autoplay muted controls loop preload=\"none\">\nYour browser does not support the video tag.\n</video>\n</figure>\n\
             <figure class=\"videoblock\">\n<iframe src=\"https://www.youtube.com/embed/id?rel=0&amp;fs=0&amp;theme=&lt;&amp;&gt;\"></iframe>\n</figure>\n\
             <figure class=\"videoblock\">\n<iframe src=\"https://player.vimeo.com/video/7\" allowfullscreen></iframe>\n</figure>\n\
             <figure class=\"audioblock q\">\n<figcaption class=\"title\">Theme</figcaption>\n<audio src=\"m/s.ogg#t=,3\" autoplay>\nYour browser does not support the audio tag.\n</audio>\n</figure>\n\
             <figure class=\"audioblock\">\n<audio src=\"m/t.ogg\" controls>\nYour browser does not support the audio tag.\n</audio>\n</figure>\n"
        );
    }

    #[test]
    fn stem_macros_emit_math_delimiters_and_selected_content() {
        let html = render(
            r"A stem:[x < y & {a} *b*] latexmath:[$\sqrt{4}$] stem:q[*x*] stem:none[<b>raw</b>]",
        );
        assert!(html.contains(r"<p>A \$x &lt; y &amp; {a} *b*\$ \(\sqrt{4}\) \$<strong>x</strong>\$ \$<b>raw</b>\$</p>"), "{}", body(&html));
        let html = render("[[t]]Target.\n\nstem:c,m[<<t>>] stem:m[footnote:[Note\\]]");
        assert!(
            html.contains(r##"\$<a href="#t">[t]</a>\$"##),
            "{}",
            body(&html)
        );
        assert!(
            html.contains(r#"\$<sup class="footnote">"#),
            "{}",
            body(&html)
        );
        assert!(html.contains("1</a>. Note\n</div>"), "{}", body(&html));
    }

    #[test]
    fn index_terms_render_flow_text_and_hide_concealed_terms() {
        let html = render(":t: ((<tag>))\n\n((A))(((B)))indexterm2:[*C*] indexterm:[D] {t} ((https://example.org))");
        assert!(html.contains("<p>A<strong>C</strong>  &lt;tag&gt; <a href=\"https://example.org\" class=\"bare\">https://example.org</a></p>"), "{}", body(&html));
        // Flow terms have no wrapper: formatting can cross their boundaries.
        let html = render("*a ((b* c)) and ((d *e)) f* and https://example.org(((hidden)))/x");
        assert!(html.contains("<p><strong>a b</strong> c and d <strong>e f</strong> and <a href=\"https://example.org/x\" class=\"bare\">https://example.org/x</a></p>"), "{}", body(&html));
    }

    #[test]
    fn ui_macros_render_ruby_kbd_button_and_menu_markup() {
        let html = render(
            ":experimental:\n:k: kbd:[Alt+<]\n\nkbd:[F1] kbd:[*Ctrl*+T] btn:[OK] menu:File[Save] menu:A[B > C] menu:Tools[] {k}\n\n:icons: font\n\n\"A > B\"",
        );
        assert!(
            html.contains("<p><kbd>F1</kbd> <span class=\"keyseq\"><kbd><strong>Ctrl</strong></kbd>+<kbd>T</kbd></span> <b class=\"button\">OK</b> <span class=\"menuseq\"><b class=\"menu\">File</b>&#160;<b class=\"caret\">&#8250;</b> <b class=\"menuitem\">Save</b></span> <span class=\"menuseq\"><b class=\"menu\">A</b>&#160;<b class=\"caret\">&#8250;</b> <b class=\"submenu\">B</b>&#160;<b class=\"caret\">&#8250;</b> <b class=\"menuitem\">C</b></span> <b class=\"menuref\">Tools</b> <span class=\"keyseq\"><kbd>Alt</kbd>+<kbd>&lt;</kbd></span></p>"),
            "{html}"
        );
        // Font icons switch the caret, as in Ruby.
        assert!(
            html.contains("<p><span class=\"menuseq\"><b class=\"menu\">A</b>&#160;<i class=\"fa fa-angle-right caret\"></i> <b class=\"menuitem\">B</b></span></p>"),
            "{html}"
        );
        assert!(STYLESHEET.contains(".keyseq") && STYLESHEET.contains("b.button::before"));
        // Nested macros render inside the labels, well-formed where Ruby
        // misnests tags; formatting crossing the markup is split.
        let html = render(
            ":experimental:\n\nbtn:[link:x[y]] kbd:[Ctrl+link:k[a+b]] menu:A[link:m[x,y] > Z] btn:[OK footnote:[Press.]] kbd:[*a+b*] *x kbd:[a*] end",
        );
        assert!(
            html.contains("<p><b class=\"button\"><a href=\"x\">y</a></b> <span class=\"keyseq\"><kbd>Ctrl</kbd>+<kbd><a href=\"k\">a+b</a></kbd></span> <span class=\"menuseq\"><b class=\"menu\">A</b>&#160;<b class=\"caret\">&#8250;</b> <b class=\"submenu\"><a href=\"m\">x,y</a></b>&#160;<b class=\"caret\">&#8250;</b> <b class=\"menuitem\">Z</b></span> <b class=\"button\">OK <sup class=\"footnote\">[<a id=\"_footnoteref_1\" class=\"footnote\" href=\"#_footnotedef_1\" title=\"View footnote.\">1</a>]</sup></b> <span class=\"keyseq\"><kbd><strong>a</strong></kbd>+<kbd><strong>b</strong></kbd></span> <strong>x </strong><kbd><strong>a</strong></kbd> end</p>"),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"#_footnoteref_1\">1</a>. Press.\n</div>"),
            "{html}"
        );
        // Without `experimental` the macros stay text.
        let html = render("kbd:[F1] menu:A[B]");
        assert!(html.contains("<p>kbd:[F1] menu:A[B]</p>"), "{html}");
    }

    #[test]
    fn footnotes_render_markers_and_the_list() {
        let html =
            render("A footnote:[*note* <x>] B footnote:x[named] C footnote:x[] D footnote:y[]");
        assert!(html.contains("A <sup class=\"footnote\">[<a id=\"_footnoteref_1\" class=\"footnote\" href=\"#_footnotedef_1\" title=\"View footnote.\">1</a>]</sup> B <sup class=\"footnote\" id=\"_footnote_x\">[<a id=\"_footnoteref_2\""), "{html}");
        assert!(html.contains("C <sup class=\"footnoteref\">[<a class=\"footnote\" href=\"#_footnotedef_2\" title=\"View footnote.\">2</a>]</sup>"), "{html}");
        assert!(html.contains("D <sup class=\"footnoteref red\" title=\"Unresolved footnote reference.\">[y]</sup>"), "{html}");
        assert!(html.contains("<div id=\"footnotes\">\n<hr>\n<div class=\"footnote\" id=\"_footnotedef_1\">\n<a href=\"#_footnoteref_1\">1</a>. <strong>note</strong> &lt;x&gt;\n</div>\n<div class=\"footnote\" id=\"_footnotedef_2\">\n<a href=\"#_footnoteref_2\">2</a>. named\n</div>\n</div>\n"), "{html}");
        assert!(STYLESHEET.contains("#footnotes"));
        let html = render(":nofootnotes:\n\nA footnote:[hidden]");
        assert!(!html.contains("id=\"footnotes\""), "{html}");
        // An AsciiDoc cell lists its nested document's footnotes inside it.
        let html = render("|===\na|in footnote:[cell note]\n|===");
        assert!(html.contains("</p>\n<div id=\"footnotes\">\n<hr>\n<div class=\"footnote\" id=\"_footnotedef_1\">\n<a href=\"#_footnoteref_1\">1</a>. cell note\n</div>\n</div>\n</div></td>"), "{html}");
    }

    #[test]
    fn tables_render_ruby_tableblock_markup() {
        let html = render(
            "[[t]]\n.Data\n[.r,cols=\"1,2e\",width=40%,float=right]\n|===\n|H |I\n\n|<a> |{set:cellbgcolor:#eee}x\n\ny\nl|  <l> m|`c`\n|===",
        );
        assert!(
            html.contains("<table id=\"t\" class=\"tableblock frame-all grid-all right r\" style=\"width: 40%;\">"),
            "{html}"
        );
        assert!(
            html.contains("<caption class=\"title\">Table 1. Data</caption>"),
            "{html}"
        );
        assert!(
            html.contains("<col style=\"width: 33.3333%;\">\n<col style=\"width: 66.6667%;\">"),
            "{html}"
        );
        assert!(
            html.contains("<thead>\n<tr>\n<th class=\"tableblock halign-left valign-top\">H</th>"),
            "{html}"
        );
        assert!(
            html.contains("<p class=\"tableblock\">&lt;a&gt;</p>"),
            "{html}"
        );
        assert!(html.contains("style=\"background-color: #eee;\"><p class=\"tableblock\"><em>x</em></p>\n<p class=\"tableblock\"><em>y</em></p></td>"), "{html}");
        assert!(
            html.contains("<div class=\"literal\"><pre>  &lt;l&gt;</pre></div>"),
            "{html}"
        );
        assert!(
            html.contains("<p class=\"tableblock\"><code><code>c</code></code></p>"),
            "{html}"
        );
    }

    #[test]
    fn unknown_reference_labels_keep_generated_markup() {
        // Ruby writes `[refid]` verbatim: generated tags stay markup, the
        // href escapes them (same attribute value), protected text stays text.
        let html = render("D<<y *e*>>");
        assert!(
            html.contains(
                "<a href=\"#y &lt;strong&gt;e&lt;/strong&gt;\">[y <strong>e</strong>]</a>"
            ),
            "{html}"
        );
        let html = render("D<<y +*e*+>>");
        assert!(html.contains(">[y *e*]</a>"), "{html}");
    }

    #[test]
    fn empty_tables_and_asciidoc_cells() {
        assert!(STYLESHEET.contains("table.tableblock"));
        let html = render("|===\n|===\n\n[cols=a]\n|===\n|*x*\n\ny\n|===");
        assert!(
            html.contains("<table class=\"tableblock frame-all grid-all stretch\">\n</table>"),
            "{html}"
        );
        // The nested document's blocks render like the parent's, joined by
        // LF without a trailing one (Ruby's inner `convert`).
        assert!(
            html.contains("<td class=\"tableblock halign-left valign-top\"><div class=\"content\"><p><strong>x</strong></p>\n<p>y</p></div></td>"),
            "{html}"
        );
        // A passthrough's text therefore ends at the wrapper, even unterminated.
        for source in ["[cols=a]\n|===\n|++++\n}\n|===", "[cols=a]\n|===\n++++\n}"] {
            let html = render(source);
            assert!(html.contains("<div class=\"content\">}</div>"), "{html}");
        }
        let html = render("[cols=a]\n|===\n|\n----\n<code>\n----\n!===\n!in\n!===\n|===");
        assert!(
            html.contains("<div class=\"content\"><pre class=\"listing\">&lt;code&gt;</pre>\n<table class=\"tableblock frame-all grid-all stretch\">"),
            "{html}"
        );
        let html = render("[%autowidth]\n|===\n|a\n|===");
        assert!(
            html.contains("fit-content\">\n<colgroup>\n<col>\n</colgroup>"),
            "{html}"
        );
    }

    #[test]
    fn images_render_figures_with_links_classes_and_captions() {
        let html = render(
            ":imagesdir: img/\n\n.A *bold* title\n[[fig1]]\nimage::../a b.png[Alt \"q\" (C) it's,200,100,link=https://x.org,window=_blank,float=left,align=center,role=r1]\n\nimage::b.png[link=l.html,opts=nofollow]\n\nimage::c.png[link=l.html,window=w,opts=\"nofollow,noopener\"]\n\nimage::d<&>.png[]",
        );
        assert_eq!(
            body(&html),
            "<figure id=\"fig1\" class=\"imageblock left text-center r1\">\n<a class=\"image\" href=\"https://x.org\" target=\"_blank\" rel=\"noopener\"><img src=\"a%20b.png\" alt=\"Alt &quot;q&quot; &#169; it&#8217;s\" width=\"200\" height=\"100\"></a>\n<figcaption class=\"title\">Figure 1. A <strong>bold</strong> title</figcaption>\n</figure>\n\
             <figure class=\"imageblock\">\n<a class=\"image\" href=\"l.html\" rel=\"nofollow\"><img src=\"img/b.png\" alt=\"b\"></a>\n</figure>\n\
             <figure class=\"imageblock\">\n<a class=\"image\" href=\"l.html\" target=\"w\" rel=\"nofollow noopener\"><img src=\"img/c.png\" alt=\"c\"></a>\n</figure>\n\
             <figure class=\"imageblock\">\n<img src=\"img/d&lt;&amp;&gt;.png\" alt=\"d&lt;&amp;&gt;\">\n</figure>\n"
        );
    }

    #[test]
    fn character_references_in_fields_and_raw_targets_stay_references() {
        // Ruby inserts lexical xref fields and raw media targets/links as
        // written: a character reference stays one, any other `&` is encoded.
        let html = render(
            "xref:a&#38;b[] xref:a&amp;copy;b[] xref:x[t,role=r&#38;s]\n\n\
             image::a&#38;b.png[link=x&#38;y]\n\n\
             image::c&d.png[link=\"u&amp;#38;v\"]\n\n\
             video::v&#38;w.mp4[poster=p&#38;q.png]\n\n\
             audio::s&#38;t.ogg[]\n\n\
             image:i&#38;j.png[]",
        );
        for expected in [
            r##"<a href="#a&#38;b">[a&#38;b]</a>"##,
            r##"<a href="#a&amp;copy;b">[a&amp;copy;b]</a>"##,
            r##"<a href="#x" class="r&#38;s">t</a>"##,
            r#"<a class="image" href="x&#38;y"><img src="a&#38;b.png" alt="a&amp;#38;b"></a>"#,
            r#"<a class="image" href="u&amp;#38;v"><img src="c&amp;d.png" alt="c&amp;d"></a>"#,
            r#"<video src="v&#38;w.mp4" poster="p&#38;q.png" controls>"#,
            r#"<audio src="s&#38;t.ogg" controls>"#,
            r#"<img src="i&#38;j.png" alt="i&#38;j">"#,
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
    }

    /// Ruby's `@xml_mode`: the header's `htmlsyntax` (as of its last
    /// `backend` entry, like `update_backend_attributes`) picks the syntax
    /// for one render; the next document renders in its own.
    #[test]
    fn xml_syntax_follows_the_header_htmlsyntax() {
        let xml = render(":htmlsyntax: xml\n:backend: html5\n\n---\n\none +\ntwo");
        assert!(xml.contains("<hr/>"), "{xml}");
        assert!(xml.contains("one<br/>"), "{xml}");
        // Assigned after the backend entry, htmlsyntax no longer applies.
        let html = render(":backend: html5\n:htmlsyntax: xml\n\n---");
        assert!(html.contains("<hr>") && !html.contains("<hr/>"), "{html}");
        // The mode ends with its render, also for a render inside it.
        assert!(render("---").contains("<hr>\n"));
        {
            let _outer = XmlMode::enter(true);
            assert!(render("---").contains("<hr>\n"));
            assert_eq!(slash(), "/");
        }
        assert_eq!(slash(), "");
        assert_eq!(boolean_attr("loop"), " loop");
    }

    #[test]
    fn xhtml_backend_closes_void_elements_and_spells_boolean_attributes() {
        let source = "= T\nA\n:backend: xhtml\n:icons:\n:favicon:\n\n\
                      [%interactive]\n* [x] done\n\n[%reversed]\n. a\n\n\
                      [%autoplay%loop]\nvideo::v.ogg[]\n\nvideo::1[vimeo]\n\n\
                      audio::a.ogg[]\n\n|===\n|x\n|===\n\nNOTE: n\n\n\
                      [stem]\n++++\na\n\nb\n++++\n\nfootnote:[f]";
        let html = render_standalone(source);
        for expected in [
            "<html xmlns=\"http://www.w3.org/1999/xhtml\" lang=\"en\">",
            "<meta charset=\"UTF-8\"/>",
            "<link rel=\"icon\" type=\"image/x-icon\" href=\"favicon.ico\"/>",
            "<span id=\"author\" class=\"author\">A</span><br/>",
            "<input type=\"checkbox\" data-item-complete=\"1\" checked=\"checked\"/> ",
            "<ol class=\"arabic\" reversed=\"reversed\">",
            "<video src=\"v.ogg\" autoplay=\"autoplay\" controls=\"controls\" loop=\"loop\">",
            "allowfullscreen=\"allowfullscreen\"></iframe>",
            "<audio src=\"a.ogg\" controls=\"controls\">",
            "<col style=\"width: 100%;\"/>",
            "<img src=\"./images/icons/note.png\" alt=\"Note\"/>",
            "\\$a\\$\n<br/>\n\\$b\\$",
            "<div id=\"footnotes\">\n<hr/>",
        ] {
            assert!(html.contains(expected), "{expected}\n{html}");
        }
        // A passthrough keeps its own markup.
        assert!(render(":backend: xhtml\n\n++++\n<br>\n++++").contains("<br>\n"));
    }
}
