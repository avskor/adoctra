//! Export a snapshot without changing the editable file or its save baseline.
use crate::appearance;
use crate::i18n::tr;
use crate::{
    App, files,
    resources::{Buffers, Images, Input},
    tabs::Event,
};
use adoctra_core::Severity;
use adoctra_docx::DocxBackend;
use adoctra_html::HtmlBackend;
use iced::{
    Element, Length, Task,
    widget::{button, center, checkbox, column, container, row, scrollable, text},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Html,
    Docx,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Docx => "docx",
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct Options {
    format: Format,
    fragment: bool,
    template: Option<PathBuf>,
    numbered: bool,
}

// Keep paths to local templates out of shared project files. Scope and
// output path are deliberately selected anew for each export.
#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    standalone: Options,
    projects: BTreeMap<PathBuf, Options>,
}

impl Preferences {
    pub fn dialog(&self, tab: &App, root: Option<&Path>) -> Dialog {
        let project = root.filter(|root| {
            root.to_str().is_some() && tab.file.path.as_ref().is_some_and(|p| p.starts_with(root))
        });
        let options = match project {
            Some(root) => self.projects.get(root).cloned().unwrap_or_default(),
            None => self.standalone.clone(),
        };
        Dialog {
            project: project.map(Path::to_owned),
            options,
            main: tab
                .book
                .clone()
                .filter(|p| Some(p) != tab.file.path.as_ref()),
            ..Default::default()
        }
    }

    pub fn remember(&mut self, dialog: &Dialog) {
        let target = match &dialog.project {
            Some(root) => self.projects.entry(root.clone()).or_default(),
            None => &mut self.standalone,
        };
        target.format = dialog.options.format;
        target.numbered = dialog.options.numbered;
        match target.format {
            Format::Html => target.fragment = dialog.options.fragment,
            Format::Docx => {
                target.template = dialog
                    .options
                    .template
                    .clone()
                    .filter(|p| p.to_str().is_some())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    Select(Format),
    Book(bool),
    Fragment(bool),
    Numbered(bool),
    Template,
    ClearTemplate,
    Save,
    Done(Result<String, String>),
    Close,
}

#[derive(Default)]
pub struct Dialog {
    project: Option<PathBuf>,
    main: Option<PathBuf>,
    book: bool,
    options: Options,
    pub busy: bool,
    result: Option<Result<String, String>>,
}

struct Snapshot {
    source: Option<PathBuf>,
    text: String,
    buffers: Buffers,
    images: Images,
}

impl Snapshot {
    fn capture(tab: &App, buffers: Buffers) -> Self {
        let mut images = tab.file.images.clone();
        images.diagrams = tab
            .diagrams
            .as_ref()
            .map(crate::diagrams::Session::revision);
        Self {
            source: tab.file.path.clone(),
            text: tab.text.clone(),
            buffers,
            images,
        }
    }

    fn from_disk(main: PathBuf, buffers: Buffers) -> Result<Self, String> {
        if !main.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err(format!(
                "{} · {}",
                main.display(),
                tr("Главный документ недоступен", "Main document unavailable")
            ));
        }
        let file =
            files::File::read(main.clone()).map_err(|e| format!("{} · {e}", main.display()))?;
        Ok(Self {
            source: Some(main),
            text: file.saved,
            buffers,
            images: Images::default(),
        })
    }

    fn render(self, options: &Options) -> Result<(Vec<u8>, Vec<String>), String> {
        let mut input = Input::new(self.source.as_deref(), self.buffers, self.images);
        if options.numbered {
            input.options.attributes.set("sectnums", "");
        }
        let (parsed, bytes, mut warnings) = match options.format {
            Format::Html => {
                input.options.embedded = options.fragment;
                let backend = if options.fragment {
                    HtmlBackend::embedded()
                } else {
                    HtmlBackend::new()
                };
                let (parsed, backend, start, _) =
                    input.html(&self.text, backend.with_math_renderer(adoctra_math::html));
                let output = backend.render_with_start(&parsed.document, &start);
                (parsed, output.html.into_bytes(), output.warnings)
            }
            Format::Docx => {
                let mut backend = DocxBackend::new().with_math_renderer(adoctra_math::omml);
                if let Some((name, provider)) = &input.local {
                    backend = backend.with_resources(provider.clone(), Some(name.clone()));
                }
                if let Some(path) = &options.template {
                    let bytes = std::fs::read(path).map_err(|e| {
                        ui_format!(
                            "Не удалось прочитать шаблон «{}». {e}",
                            "Could not read template “{}”. {e}",
                            path.display()
                        )
                    })?;
                    backend = backend.with_template(bytes);
                }
                let parsed = input.parse(&self.text, None);
                let output = backend
                    .render(&parsed.document)
                    .map_err(|e| e.to_string())?;
                (parsed, output.bytes, output.warnings)
            }
        };
        for diagnostic in parsed.diagnostics {
            match diagnostic.severity {
                Severity::Error => return Err(diagnostic.message),
                Severity::Warning => warnings.push(diagnostic.message),
                Severity::Info => {}
            }
        }
        Ok((bytes, warnings))
    }

    fn write(self, options: &Options, path: &Path) -> Result<String, String> {
        let (bytes, warnings) = self.render(options)?;
        files::write_atomic(path, &bytes).map_err(|e| e.to_string())?;
        let mut message = ui_format!("Файл сохранён\n{}", "File saved\n{}", path.display());
        if !warnings.is_empty() {
            message.push_str(&ui_format!(
                "\n\nПредупреждения ({})\n{}",
                "\n\nWarnings ({})\n{}",
                warnings.len(),
                warnings.join("\n")
            ));
        }
        Ok(message)
    }
}

fn destination(mut path: PathBuf, open: &[PathBuf], ext: &str) -> Result<PathBuf, String> {
    if path.extension().is_none() {
        path.set_extension(ext);
        // The native dialog did not confirm overwriting this corrected name.
        if path.symlink_metadata().is_ok() {
            return Err(ui_format!(
                "«{}» уже существует. Выберите его явно для замены.",
                "“{}” already exists. Select it explicitly to replace it.",
                path.display()
            ));
        }
    }
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
    {
        return Err(ui_format!(
            "Выберите файл с расширением .{ext}",
            "Choose a file with the .{ext} extension"
        ));
    }
    if open.iter().any(|other| files::same_file(other, &path)) {
        return Err(tr(
            "Этот файл открыт в редакторе. Выберите другое имя.",
            "This file is open in the editor. Choose another name.",
        )
        .into());
    }
    Ok(path)
}

pub(crate) fn table_csv(source: Option<&Path>, open: &[PathBuf], data: &str) -> Result<(), String> {
    let mut dialog = rfd::FileDialog::new()
        .set_title(tr("Экспорт таблицы в CSV", "Export table to CSV"))
        .add_filter("CSV", &["csv"])
        .set_file_name("table.csv");
    if let Some(parent) = source.and_then(Path::parent) {
        dialog = dialog.set_directory(parent);
    }
    let Some(path) = dialog.save_file() else {
        return Ok(());
    };
    let path = destination(path, open, "csv")?;
    // A BOM lets Excel detect Cyrillic and other UTF-8 data on Windows.
    files::write_atomic(&path, format!("\u{feff}{data}").as_bytes())
        .map_err(|e| ui_format!("Не удалось сохранить CSV. {e}", "Could not save CSV. {e}"))
}

impl Options {
    fn destination(&self, path: PathBuf, open: &[PathBuf]) -> Result<PathBuf, String> {
        let path = destination(path, open, self.format.extension())?;
        if self.format == Format::Docx
            && self
                .template
                .as_ref()
                .is_some_and(|p| files::same_file(p, &path))
        {
            return Err(tr(
                "Выберите имя, отличное от имени шаблона.",
                "Choose a name different from the template name.",
            )
            .into());
        }
        Ok(path)
    }

    fn choose(&self, source: Option<&Path>) -> Option<PathBuf> {
        let ext = self.format.extension();
        let name = source
            .and_then(Path::file_stem)
            .and_then(|s| s.to_str())
            .unwrap_or("document");
        let mut dialog = rfd::FileDialog::new()
            .set_title(tr("Экспорт документа", "Export document"))
            .add_filter(ext.to_uppercase(), &[ext])
            .set_file_name(format!("{name}.{ext}"));
        if let Some(dir) = source.and_then(Path::parent) {
            dialog = dialog.set_directory(dir);
        }
        dialog.save_file()
    }
}

impl Dialog {
    pub fn book_path(&self) -> Option<&Path> {
        self.main.as_deref().filter(|_| self.book)
    }

    pub fn update(
        &mut self,
        action: Action,
        source: Option<&App>,
        buffers: Buffers,
        open: &[PathBuf],
    ) -> Task<Event> {
        use Action::*;
        if self.busy && !matches!(action, Done(_)) {
            return Task::none();
        }
        self.result = None;
        match action {
            Book(value) => self.book = value && self.main.is_some(),
            Select(format) => self.options.format = format,
            Fragment(value) => self.options.fragment = value,
            Numbered(value) => self.options.numbered = value,
            Template => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(tr("Шаблон Word", "Word template"))
                    .add_filter("Word", &["docx", "dotx"])
                    .pick_file()
                {
                    self.options.template = Some(path);
                }
            }
            ClearTemplate => self.options.template = None,
            Close => {}
            Save => {
                let document = self.book_path().or_else(|| source?.file.path.as_deref());
                let Some(path) = self.options.choose(document) else {
                    return Task::none();
                };
                let path = match self.options.destination(path, open) {
                    Ok(path) => path,
                    Err(error) => {
                        self.result = Some(Err(error));
                        return Task::none();
                    }
                };
                let main = self.book_path().map(Path::to_owned);
                let snapshot = source.map(|tab| Snapshot::capture(tab, buffers.clone()));
                let options = self.options.clone();
                self.busy = true;
                return Task::perform(
                    blocking::unblock(move || {
                        let snapshot = match snapshot {
                            Some(snapshot) => snapshot,
                            None => Snapshot::from_disk(
                                main.ok_or_else(|| {
                                    tr("Нет главного документа", "No main document").to_owned()
                                })?,
                                buffers,
                            )?,
                        };
                        snapshot.write(&options, &path)
                    }),
                    |r| Event::Export(Done(r)),
                );
            }
            Done(result) => {
                self.busy = false;
                self.result = Some(result);
            }
        }
        Task::none()
    }

    pub fn view(&self, tab: &App) -> Element<'_, Event> {
        use Action::*;
        let mut form = column![
            text(tr("Экспорт документа", "Export document")).size(23),
            text(
                self.book_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| tab.display_name())
            )
            .size(15)
        ]
        .spacing(16);
        if self.busy {
            form = form.push(text(tr("Создаём файл…", "Creating file…")));
        } else if let Some(Ok(result)) = &self.result {
            form = form
                .push(text(result))
                .push(button(tr("Готово", "Done")).on_press(Event::Export(Close)));
        } else {
            if let Some(main) = &self.main {
                let name = main.file_name().unwrap_or_default().to_string_lossy();
                form = form.push(
                    checkbox(self.book)
                        .label(ui_format!(
                            "Экспортировать всю книгу ({name})",
                            "Export entire book ({name})"
                        ))
                        .on_toggle(|v| Event::Export(Book(v))),
                );
            }
            let option = |format, label: &'static str| {
                button(label)
                    .style(if self.options.format == format {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Event::Export(Select(format)))
            };
            form = form
                .push(
                    row![
                        option(Format::Html, "HTML"),
                        option(Format::Docx, "Word (.docx)")
                    ]
                    .spacing(8),
                )
                .push(
                    checkbox(self.options.numbered)
                        .label(tr("Добавить нумерацию разделов", "Number sections"))
                        .on_toggle(|v| Event::Export(Numbered(v))),
                );
            match self.options.format {
                Format::Html => {
                    form = form.push(
                        checkbox(self.options.fragment)
                            .label(tr(
                                "Только HTML-фрагмент без оформления страницы",
                                "HTML fragment only, without page styling",
                            ))
                            .on_toggle(|v| Event::Export(Fragment(v))),
                    )
                }
                Format::Docx => {
                    let mut controls = row![
                        button(tr("Выбрать шаблон…", "Choose template…"))
                            .style(button::secondary)
                            .on_press(Event::Export(Template))
                    ]
                    .spacing(8);
                    if let Some(path) = &self.options.template {
                        form = form.push(text(path.display().to_string()).size(14));
                        controls = controls.push(
                            button(tr("Сбросить", "Reset"))
                                .style(button::text)
                                .on_press(Event::Export(ClearTemplate)),
                        );
                    }
                    form = form.push(controls);
                }
            }
            let hint = if self.book {
                tr(
                    "Экспорт учитывает правки подключённых глав. Если главный документ открыт, редактор использует его разрешения для изображений и диаграмм.",
                    "Export includes changes to included chapters. If the main document is open, its image and diagram permissions apply.",
                )
            } else {
                tr(
                    "Экспорт учитывает несохранённые правки в этом документе и подключённых файлах. Диаграммы используют настройки превью.",
                    "Export includes unsaved changes in this document and its included files. Diagrams use the preview settings.",
                )
            };
            form = form.push(text(hint).size(14));
            if let Some(Err(error)) = &self.result {
                form = form.push(
                    text(ui_format!(
                        "Не удалось экспортировать документ. {error}",
                        "Could not export the document. {error}"
                    ))
                    .color(appearance::choose(
                        iced::Color::from_rgb8(160, 40, 25),
                        appearance::ERROR,
                    )),
                );
            }
            form = form.push(
                row![
                    button(tr("Сохранить…", "Save…")).on_press(Event::Export(Save)),
                    button(tr("Отмена", "Cancel"))
                        .style(button::secondary)
                        .on_press(Event::Export(Close))
                ]
                .spacing(10),
            );
        }
        center(
            scrollable(
                container(
                    container(form)
                        .width(Length::Fill)
                        .max_width(640)
                        .padding(26)
                        .style(container::rounded_box),
                )
                .center_x(Length::Fill),
            )
            .height(Length::Fixed(450.)),
        )
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Arc};

    fn new(text: &str) -> Snapshot {
        Snapshot {
            source: None,
            text: text.into(),
            buffers: Default::default(),
            images: Default::default(),
        }
    }

    #[test]
    fn offline_equations_in_preview_and_both_html_modes() {
        let source = include_str!("../../../../examples/math.adoc");
        let preview = crate::analysis::analyze(source);
        assert_eq!(preview.body.matches("data:image/png;base64,").count(), 5);
        for fragment in [false, true] {
            let (bytes, _) = new(source)
                .render(&Options {
                    format: Format::Html,
                    fragment,
                    ..Default::default()
                })
                .unwrap();
            let html = String::from_utf8(bytes).unwrap();
            assert_eq!(html.matches("class=\"stem\"").count(), 5);
            assert!(html.contains("data:image/svg+xml;base64,"));
            assert!(!html.to_lowercase().contains("mathjax"));
        }
    }

    #[test]
    fn successful_exports_remember_only_the_active_format_per_project() {
        use crate::tabs::Workspace;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("chapter.adoc");
        fs::write(&path, "source").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.add(files::File::read(path).unwrap());
        let tab = &w.tabs[0];
        let mut preferences = Preferences::default();
        let mut docx = preferences.dialog(tab, Some(root));
        docx.options.format = Format::Docx;
        docx.options.numbered = true;
        docx.options.template = Some(root.join("style.dotx"));
        docx.book = true;
        preferences.remember(&docx);
        let mut html = preferences.dialog(tab, Some(root));
        assert_eq!(html.options.format, Format::Docx);
        assert!(html.options.numbered && !html.book);
        html.options.template = None;
        html.options.format = Format::Html;
        html.options.fragment = true;
        preferences.remember(&html);
        let restored: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&preferences).unwrap()).unwrap();
        let dialog = restored.dialog(tab, Some(root));
        assert!(dialog.options.fragment && dialog.options.numbered);
        assert_eq!(dialog.options.template, docx.options.template);
        assert!(!restored.dialog(tab, None).options.numbered);
    }

    #[test]
    fn closed_main_exports_chapter_draft_in_both_formats() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.adoc");
        let part = dir.path().join("part.adoc");
        fs::write(&main, "= Book\n\ninclude::part.adoc[]").unwrap();
        fs::write(&part, "Saved").unwrap();
        for format in [Format::Html, Format::Docx] {
            let snapshot =
                Snapshot::from_disk(main.clone(), Arc::new(vec![(part.clone(), "Draft".into())]))
                    .unwrap();
            let (bytes, _) = snapshot
                .render(&Options {
                    format,
                    ..Default::default()
                })
                .unwrap();
            let text = match format {
                Format::Html => String::from_utf8(bytes).unwrap(),
                Format::Docx => adoctra_docx::extract_text(&bytes).unwrap(),
            };
            assert!(
                text.contains("Book") && text.contains("Draft") && !text.contains("Saved"),
                "{text}"
            );
        }
        assert_eq!(fs::read_to_string(part).unwrap(), "Saved");
    }

    #[test]
    fn both_formats_use_the_live_buffers_and_embed_local_images() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("main.adoc");
        let chapter = dir.path().join("chapter.adoc");
        fs::write(&root, "old main").unwrap();
        fs::write(&chapter, "old chapter").unwrap();
        let image = fs::File::create(dir.path().join("pixel.png")).unwrap();
        png::Encoder::new(image, 1, 1)
            .write_header()
            .unwrap()
            .write_image_data(&[0])
            .unwrap();
        for format in [Format::Html, Format::Docx] {
            let mut snapshot = new(
                "= Тест\n\nНовая версия\n\ninclude::chapter.adoc[]\n\nimage::pixel.png[Пиксель]",
            );
            snapshot.source = Some(root.clone());
            snapshot.buffers = Arc::new(vec![(chapter.clone(), "Правки главы".to_owned())]);
            let path = root.with_extension(format.extension());
            let status = snapshot
                .write(
                    &Options {
                        format,
                        ..Default::default()
                    },
                    &path,
                )
                .unwrap();
            assert!(!status.contains("Предупреждения"), "{status}");
            let bytes = fs::read(path).unwrap();
            let text = if format == Format::Html {
                let html = String::from_utf8(bytes).unwrap();
                assert!(
                    html.contains("<!DOCTYPE html>") && html.contains("data:image/png;base64,")
                );
                assert!(!html.contains("data-source-start"));
                html
            } else {
                assert!(
                    bytes
                        .windows(b"word/media/".len())
                        .any(|s| s == b"word/media/")
                );
                adoctra_docx::extract_text(&bytes).unwrap()
            };
            assert!(text.contains("Новая версия") && text.contains("Правки главы"));
            assert!(!text.contains("old chapter"));
        }
        assert_eq!(fs::read_to_string(root).unwrap(), "old main");
        assert_eq!(fs::read_to_string(chapter).unwrap(), "old chapter");
    }

    #[test]
    fn fragment_and_numbering_are_applied_to_an_untitled_buffer() {
        let (bytes, _) = new("= Title\n\n== Part\n\nText")
            .render(&Options {
                fragment: true,
                numbered: true,
                ..Default::default()
            })
            .unwrap();
        let html = String::from_utf8(bytes).unwrap();
        assert!(!html.contains("<html"));
        assert!(html.contains("1. Part"), "{html}");
    }

    #[test]
    fn invalid_template_preserves_existing_output() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("output.docx");
        let template = dir.path().join("template.docx");
        fs::write(&out, "previous").unwrap();
        fs::write(&template, "not a template").unwrap();
        let options = Options {
            format: Format::Docx,
            template: Some(template.clone()),
            ..Default::default()
        };
        assert!(options.destination(template, &[]).is_err());
        assert!(new("text").write(&options, &out).is_err());
        assert_eq!(fs::read_to_string(out).unwrap(), "previous");
    }

    #[test]
    fn avoid_source_files_and_unconfirmed_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("new");
        let html = name.with_extension("html");
        let options = Options::default();
        assert_eq!(options.destination(name.clone(), &[]).unwrap(), html);
        assert!(
            options
                .destination(name.with_extension("adoc"), &[])
                .is_err()
        );
        fs::write(&html, "existing").unwrap();
        assert!(options.destination(name, &[]).is_err());
        assert!(options.destination(html.clone(), &[html]).is_err());
    }
}
