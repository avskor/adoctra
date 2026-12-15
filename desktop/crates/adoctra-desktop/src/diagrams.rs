//! Diagram preview with a separate rendering session per tab. Only block contents reach the selected backend.
//! Unlike CLI conversion, document attributes cannot choose commands, pass
//! arguments, name output files or select a diagram server.
mod kroki;
mod settings;
use crate::i18n::tr;
use adoctra_core::{
    BlockContext, BlockMacroProcessor, BlockMacroRequest, BlockProcessor, BlockRequest,
    ExtensionAttributes, NewBlock, ProcessContext, Registry,
};
use adoctra_ext_diagram::{Command, DiagramHost, SystemHost};
pub use settings::{Action, Draft, Mode, Scope, Settings};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

type Png = Arc<[u8]>;
type Key = (&'static str, String);
#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Png>,
    bytes: usize,
}

pub struct Session {
    cache: Arc<Mutex<Cache>>,
    current: Arc<()>,
    settings: Settings,
}

impl Default for Session {
    fn default() -> Self {
        Self::new(&Settings {
            mode: Mode::Local,
            ..Default::default()
        })
    }
}
impl Session {
    pub fn new(settings: &Settings) -> Self {
        Self {
            cache: Default::default(),
            current: Arc::new(()),
            settings: settings.clone(),
        }
    }

    pub fn invalidate(&mut self) {
        self.current = Arc::new(());
    }

    pub fn revision(&self) -> Revision {
        Revision {
            cached_only: false,
            session: Arc::downgrade(&self.cache),
            current: Arc::downgrade(&self.current),
            settings: self.settings.clone(),
            missing: Default::default(),
            ready: Instant::now() + Duration::from_millis(400),
            images: Default::default(),
        }
    }

    fn render(
        cache: &Mutex<Cache>,
        key: Key,
        generate: impl FnOnce(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Png, String> {
        if let Some(png) = cache.lock().unwrap().entries.get(&key) {
            return Ok(png.clone());
        }
        let png: Png = generate(&key.1)?.into();
        let size = key.1.len() + png.len();
        const LIMIT: usize = 16 * 1024 * 1024;
        if size <= LIMIT {
            let mut cache = cache.lock().unwrap();
            if cache.bytes + size > LIMIT || cache.entries.len() >= 128 {
                *cache = Cache::default();
            }
            cache.bytes += size;
            cache.entries.insert(key, png.clone());
        }
        Ok(png)
    }
}

// Keep images alive for conversion even if the session cache fills up.
#[derive(Clone)]
pub struct Revision {
    // Filesystem events alone must never run programs or send new text to Kroki.
    pub cached_only: bool,
    // A queued parse must not keep the permission alive after the tab closes.
    session: Weak<Mutex<Cache>>,
    current: Weak<()>,
    settings: Settings,
    missing: Arc<AtomicBool>,
    ready: Instant,
    images: Arc<Mutex<HashMap<String, Png>>>,
}

impl Revision {
    pub fn missing(&self) -> bool {
        self.missing.load(Ordering::Relaxed)
    }

    // Only a cache miss waits for typing to settle. All blocks in a parse
    // share the deadline. Edits invalidate the old snapshot before dispatch.
    fn generate(&self, kind: &str, code: &str) -> Result<Vec<u8>, String> {
        if self.cached_only {
            return Err(tr(
                "Для обновления диаграммы заново примените настройки диаграмм",
                "Reapply diagram settings to update this diagram",
            )
            .into());
        }
        std::thread::sleep(self.ready.saturating_duration_since(Instant::now()));
        if self.current.upgrade().is_none() {
            return Err(tr("Документ изменился", "The document has changed").into());
        }
        self.dispatch(kind, code, local)
    }

    fn dispatch(
        &self,
        kind: &str,
        code: &str,
        try_local: impl FnOnce(&str, &str) -> Result<Option<Vec<u8>>, String>,
    ) -> Result<Vec<u8>, String> {
        let settings = &self.settings;
        if settings.mode == Mode::Off {
            return Err(tr("Генерация отключена", "Diagram generation is off").into());
        }
        if settings.mode != Mode::Online {
            match try_local(kind, code)? {
                Some(png) => return Ok(png),
                None if settings.mode == Mode::Local => {
                    return Err(ui_format!(
                        "В PATH не найдена программа {}",
                        "Could not find {} in PATH",
                        tools(kind).0.join(tr(" или ", " or "))
                    ));
                }
                None => {}
            }
        }
        if !settings.consent {
            self.missing.store(true, Ordering::Relaxed);
            return Err(tr(
                "Нет локального генератора. Можно разрешить Kroki в настройках диаграмм.",
                "No local renderer found. You can enable Kroki in diagram settings.",
            )
            .into());
        }
        kroki::render(&settings.address, kind, code)
    }

    pub fn registry(&self, local: Option<Arc<crate::resources::Local>>) -> Arc<Registry> {
        let mut registry = Registry::new();
        for name in ["graphviz", "plantuml", "mermaid"] {
            registry.register_block(Block(name, self.clone()));
            registry.register_block_macro(External(Block(name, self.clone()), local.clone()));
        }
        Arc::new(registry)
    }

    pub fn image(&self, target: &str) -> Option<Vec<u8>> {
        self.images.lock().unwrap().get(target).map(|p| p.to_vec())
    }
}

struct Block(&'static str, Revision);

impl BlockProcessor for Block {
    fn name(&self) -> &str {
        self.0
    }
    fn contexts(&self) -> &[BlockContext] {
        &[
            BlockContext::Listing,
            BlockContext::Literal,
            BlockContext::Open,
        ]
    }
    fn positional_attributes(&self) -> &[&str] {
        &["target", "format"]
    }
    fn process(&self, request: BlockRequest, context: &mut ProcessContext<'_>) -> Option<NewBlock> {
        self.render(request.lines.join("\n"), request.attributes, context)
    }
}

struct External(Block, Option<Arc<crate::resources::Local>>);
impl BlockMacroProcessor for External {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn positional_attributes(&self) -> &[&str] {
        &["format"]
    }
    fn process(
        &self,
        request: BlockMacroRequest,
        context: &mut ProcessContext<'_>,
    ) -> Option<NewBlock> {
        let kind = self.name();
        let extensions: &[&str] = match kind {
            "graphviz" => &["dot", "gv", "graphviz"],
            "plantuml" => &["puml", "plantuml", "pu", "iuml"],
            _ => &["mmd", "mermaid"],
        };
        let name = &request.target;
        let Some(code) = self
            .1
            .as_ref()
            .and_then(|local| local.asset(name, extensions))
        else {
            context.error(ui_format!(
                "Не удалось прочитать {kind} — {name}. Нужен локальный файл UTF-8 до 1 МиБ ({})",
                "Cannot read {kind} — {name}. Expected a local UTF-8 file up to 1 MiB ({})",
                extensions.join(", ")
            ));
            return Some(NewBlock::listing(
                format!("{kind}::{name}[]"),
                request.attributes,
            ));
        };
        self.0.render(code, request.attributes, context)
    }
}
impl Block {
    fn render(
        &self,
        code: String,
        mut attrs: ExtensionAttributes,
        context: &mut ProcessContext<'_>,
    ) -> Option<NewBlock> {
        let Some(cache) = self.1.session.upgrade() else {
            return Some(NewBlock::listing(code, attrs));
        };
        let png = match Session::render(&cache, (self.0, code.clone()), |s| {
            self.1.generate(self.0, s)
        }) {
            Ok(png) => png,
            Err(error) => {
                context.error(format!("{} — {error}", self.0));
                return Some(NewBlock::listing(code, attrs));
            }
        };
        let mut images = self.1.images.lock().unwrap();
        let target = format!(".adoctra-preview/diagram-{}.png", images.len());
        images.insert(target.clone(), png);
        attrs.set("target", target.clone());
        if attrs.get("alt").is_none() {
            attrs.set("alt", self.0);
        }
        Some(NewBlock::image(target, attrs))
    }
}

fn tools(kind: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match kind {
        "graphviz" => (&["dot"], &["-Tpng"]),
        "plantuml" => (
            &["plantuml-full", "plantuml-headless", "plantuml"],
            &["-pipe", "-tpng", "-charset", "UTF-8", "-failfast2"],
        ),
        "mermaid" => (&["mmdc"], &["-i", "-", "-o", "-", "-e", "png", "-q"]),
        _ => unreachable!(),
    }
}

fn local(kind: &str, code: &str) -> Result<Option<Vec<u8>>, String> {
    let host = SystemHost::new();
    let (tools, args) = tools(kind);
    let Some(program) = tools
        .iter()
        .find_map(|name| host.which(name))
        .filter(|path| std::path::Path::new(path).is_absolute())
    else {
        return Ok(None);
    };
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let input = if kind == "plantuml" && !code.contains("@start") {
        format!("@startuml\n{code}\n@enduml\n")
    } else {
        format!("{code}\n")
    };
    let result = host.run(&Command {
        program,
        args: args.iter().map(|s| s.to_string()).collect(),
        env: [("PLANTUML_SECURITY_PROFILE".into(), "SANDBOX".into())].into(),
        chdir: Some(dir.path().to_string_lossy().into_owned()),
        stdin: Some(input.into_bytes()),
    })?;
    if result.status == 0 && result.stdout.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok(Some(result.stdout))
    } else {
        let message = String::from_utf8_lossy(&result.stderr);
        Err(if message.trim().is_empty() {
            ui_format!(
                "Нет изображения PNG (код {})",
                "No PNG image returned (exit status {})",
                result.status
            )
        } else {
            message.trim().chars().take(500).collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analysis, resources::Images};

    fn preview(session: &Session, text: &str) -> analysis::Analysis {
        let mut images = Images::default();
        images.diagrams = Some(session.revision());
        analysis::analyze_preview(text, None, Default::default(), images)
    }

    #[test]
    fn filesystem_refresh_can_only_reuse_existing_diagrams() {
        let session = Session::default();
        let mut rev = session.revision();
        rev.cached_only = true;
        let key = ("graphviz", "graph {}".to_string());
        assert!(
            Session::render(&session.cache, key.clone(), |s| rev.generate("graphviz", s)).is_err()
        );
        Session::render(&session.cache, key.clone(), |_| Ok(vec![1])).unwrap();
        assert_eq!(
            &*Session::render(&session.cache, key, |s| rev.generate("graphviz", s)).unwrap(),
            &[1]
        );
    }

    #[test]
    fn cache_is_scoped_to_the_tab_tool_and_source() {
        let session = Session::default();
        let key = ("graphviz", "graph {}".to_string());
        Session::render(&session.cache, key.clone(), |_| Ok(vec![1])).unwrap();
        assert_eq!(
            &*Session::render(&session.cache, key.clone(), |_| panic!()).unwrap(),
            &[1]
        );
        for (tab, key) in [
            (&session, ("plantuml", key.1.clone())),
            (&session, ("graphviz", "graph { a }".into())),
            (&Session::default(), key),
        ] {
            assert!(Session::render(&tab.cache, key, |_| Err("missing".into())).is_err());
        }
    }

    #[test]
    fn diagram_images_are_opt_in_and_available_in_unsaved_documents() {
        let text = ":imagesdir: pictures\n\n[graphviz,example,svg]\n----\ngraph {}\n----";
        assert!(!analysis::analyze(text).body.contains("data:image/"));
        let session = Session::default();
        Session::render(&session.cache, ("graphviz", "graph {}".into()), |_| {
            Ok(vec![1, 2, 3])
        })
        .unwrap();
        let result = preview(&session, text);
        assert!(result.marks.is_empty(), "{:?}", result.marks);
        assert!(
            result.body.contains("data:image/png;base64,AQID"),
            "{}",
            result.body
        );
    }

    #[test]
    fn preview_assets_external_diagrams_use_scoped_files_cache_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        std::fs::write(&main, "").unwrap();
        let session = Session::default();
        for (kind, name) in [
            ("graphviz", "a.dot"),
            ("plantuml", "a.puml"),
            ("mermaid", "a.mmd"),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, "test source").unwrap();
            let src = format!("{kind}::{name}[]");
            let disabled = analysis::analyze_file(&src, Some(&main), Default::default());
            assert!(disabled.has_diagrams);
            assert!(!disabled.body.contains("data:image/"));
            Session::render(&session.cache, (kind, "test source".into()), |_| {
                Ok(vec![1, 2, 3])
            })
            .unwrap();
            let analyze = |src: &str| {
                let mut images = Images::default();
                let mut rev = session.revision();
                rev.cached_only = true;
                images.diagrams = Some(rev);
                analysis::analyze_preview(src, Some(&main), Default::default(), images)
            };
            let a = analyze(&src);
            assert!(
                a.body.contains("data:image/png;base64,AQID"),
                "{} {:?}",
                a.body,
                a.marks
            );
            assert!(
                a.dependencies
                    .contains_key(&adoctra_host::canonicalize(&path).unwrap())
            );
            std::fs::write(&path, "changed").unwrap();
            assert!(!analyze(&src).marks.is_empty());
            for target in [
                "../other.dot",
                "https://example.org/a.dot",
                "main.adoc",
                "missing.dot",
            ] {
                let b = analyze(&format!("{kind}::{target}[]"));
                assert!(!b.marks.is_empty(), "{target} {}", b.body);
                assert!(!b.body.contains("data:image/"));
            }
        }
    }

    #[test]
    fn disabled_diagrams_offer_activation() {
        assert!(analysis::analyze(include_str!("../../../../examples/diagrams.adoc")).has_diagrams);
        assert!(analysis::analyze("[mermaid]\n----\ngraph TD\n----").has_diagrams);
        assert!(!analysis::analyze("[source,rust]\n----\n[graphviz]\n----").has_diagrams);
    }

    #[test]
    fn automatic_only_offers_kroki_for_missing_programs() {
        let session = Session::new(&Settings {
            mode: Mode::Auto,
            ..Default::default()
        });
        let rev = session.revision();
        assert_eq!(
            rev.dispatch("graphviz", "a", |_, _| Ok(Some(vec![1])))
                .unwrap(),
            vec![1]
        );
        assert_eq!(
            rev.dispatch("graphviz", "b", |_, _| Err("syntax".into()))
                .unwrap_err(),
            "syntax"
        );
        assert!(!rev.missing());
        assert!(
            rev.dispatch("mermaid", "c", |_, _| Ok(None))
                .unwrap_err()
                .contains("разрешить")
        );
        assert!(rev.missing());
    }

    #[test]
    fn stale_revisions_cannot_dispatch() {
        let mut session = Session::default();
        let rev = session.revision();
        session.invalidate();
        assert_eq!(
            rev.generate("graphviz", "a").unwrap_err(),
            "Документ изменился"
        );
    }

    #[test]
    fn queued_revision_loses_permission_when_disabled() {
        let session = Session::default();
        let revision = session.revision();
        assert!(revision.session.upgrade().is_some());
        drop(session);
        assert!(revision.session.upgrade().is_none());
    }

    #[test]
    #[ignore = "requires local Graphviz and PlantUML"]
    fn installed_tools_and_syntax_errors() {
        let session = Session::default();
        let result = preview(
            &session,
            "[graphviz]\n----\ndigraph { A -> B }\n----\n\n[plantuml]\n....\nAlice -> Bob: Привет\n....",
        );
        assert!(result.marks.is_empty(), "{:?}", result.marks);
        assert_eq!(
            result.body.matches("data:image/png;base64,iVBOR").count(),
            2
        );
        let invalid = preview(&session, "[graphviz]\n----\nbroken\n----");
        assert!(invalid.body.contains("broken"));
        assert!(
            invalid.marks.iter().any(|m| m.message.contains("graphviz")),
            "{:?}",
            invalid.marks
        );
    }
}
