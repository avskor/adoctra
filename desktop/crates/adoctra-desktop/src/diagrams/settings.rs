use super::kroki;
use crate::Message;
use crate::appearance;
use crate::i18n::tr;
use iced::{
    Element, Length,
    widget::{button, center, checkbox, column, container, row, scrollable, text, text_input},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Off,
    Local,
    Online,
    Auto,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Отключено", "Off"),
            Self::Local => tr("Локальный", "Local"),
            Self::Online => "Kroki",
            Self::Auto => tr("Автоматический", "Automatic"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Document,
    Project,
    Global,
}

pub struct Draft {
    pub scope: Scope,
    pub project: Option<PathBuf>,
    pub settings: Settings,
    pub inherited: Option<Settings>,
    pub inherit: bool,
    pub inherits_project: bool,
}

#[derive(Debug, Clone)]
pub enum Action {
    Open,
    Target(Scope),
    Inherit,
    Select(Mode),
    Address(String),
    Consent(bool),
    Apply,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub mode: Mode,
    pub address: String,
    pub consent: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            address: "https://kroki.io".into(),
            consent: false,
        }
    }
}

impl Settings {
    pub fn checked(&self) -> Result<Self, &'static str> {
        let mut settings = self.clone();
        if matches!(self.mode, Mode::Auto | Mode::Online) {
            settings.address = kroki::endpoint(&self.address)?;
            if self.mode == Mode::Online && !self.consent {
                return Err(tr(
                    "Для онлайн-режима разрешите отправку на выбранный сервер.",
                    "Allow sending data to the selected server to use online mode.",
                ));
            }
        } else {
            settings.consent = false;
        }
        Ok(settings)
    }
}

impl Draft {
    pub fn view(&self, name: String, missing: bool) -> Element<'_, Message> {
        let settings = &self.settings;
        let mut scopes = row![].spacing(6);
        for (scope, label) in [
            (Scope::Document, tr("Документ", "Document")),
            (Scope::Project, tr("Проект", "Project")),
            (Scope::Global, tr("Все документы", "All documents")),
        ] {
            let mut item = button(label).style(if scope == self.scope {
                button::primary
            } else {
                button::secondary
            });
            if scope != Scope::Project || self.project.is_some() {
                item = item.on_press(Message::Diagram(Action::Target(scope)));
            }
            scopes = scopes.push(item);
        }
        let target = match self.scope {
            Scope::Document => ui_format!(
                "«{name}» до закрытия вкладки",
                "“{name}” until the tab closes"
            ),
            Scope::Project => ui_format!(
                "Для файлов открытого проекта «{}», кроме вкладок со своим режимом.",
                "Files in the open project “{}”, except tabs with their own mode.",
                self.project.as_ref().unwrap().display()
            ),
            Scope::Global => tr(
                "Для открытых и будущих документов без отдельных настроек вкладки или проекта.",
                "Open and future documents without a tab or project override.",
            )
            .to_owned(),
        };
        use Action::*;
        let mut modes = row![].spacing(6);
        if let Some(parent) = &self.inherited {
            let label = if self.inherits_project {
                ui_format!(
                    "Как в проекте · {}",
                    "Use project · {}",
                    parent.mode.label()
                )
            } else {
                ui_format!("Как для всех · {}", "Use global · {}", parent.mode.label())
            };
            modes = modes.push(
                button(text(label))
                    .style(if self.inherit {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Message::Diagram(Inherit)),
            );
        }
        for mode in [Mode::Off, Mode::Local, Mode::Online, Mode::Auto] {
            modes = modes.push(
                button(mode.label())
                    .style(if !self.inherit && mode == settings.mode {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Message::Diagram(Select(mode))),
            );
        }
        let mut form = column![
            text(tr("Диаграммы в превью", "Diagrams in preview")).size(23),
            scopes.wrap(), text(target).size(15),
            modes.wrap(),
            text(match settings.mode {
                Mode::Off => tr("Показывать исходный текст блоков без запуска программ и отправки данных.", "Show the source of each block without running programs or sending data."),
                Mode::Local => tr("Запускать установленные Graphviz, PlantUML и Mermaid. Включайте только для доверенных документов и подключённых файлов.", "Run installed Graphviz, PlantUML and Mermaid tools. Enable only if you trust the document and its included files."),
                Mode::Online => tr("Отправлять блоки Graphviz, PlantUML и Mermaid в Kroki при изменениях.", "Send Graphviz, PlantUML and Mermaid blocks to Kroki when they change."),
                Mode::Auto => tr("Запускать локальные программы для доверенных документов. Kroki используется только при отсутствии программы и с вашего разрешения.", "Run local tools for trusted documents. Use Kroki only when a tool is missing and you have given permission."),
            }),
        ].spacing(14);
        if self.inherit {
            if settings.consent {
                form = form.push(text(ui_format!(
                    "Разрешена отправка диаграмм на {}",
                    "Sending diagram source to {} is allowed",
                    settings.address
                )));
            }
        } else if matches!(settings.mode, Mode::Auto | Mode::Online) {
            if missing && settings.mode == Mode::Auto {
                form = form.push(
                    text(tr(
                        "Для части диаграмм нет локального генератора. Можно разрешить Kroki.",
                        "Some diagrams have no local renderer. You can allow Kroki to render them.",
                    ))
                    .size(15),
                );
            }
            form = form.push(text(tr("Сервер Kroki", "Kroki server"))).push(
                text_input("https://kroki.io", &settings.address)
                    .on_input(|s| Message::Diagram(Address(s)))
                    .padding(9),
            );
            if let Ok(server) = kroki::endpoint(&settings.address) {
                if server.starts_with("http://") {
                    form = form.push(
                        text(tr(
                            "HTTP передаёт данные без шифрования.",
                            "HTTP sends data without encryption.",
                        ))
                        .color(appearance::choose(
                            iced::Color::from_rgb8(173, 65, 15),
                            appearance::WARNING,
                        )),
                    );
                }
                let label = ui_format!(
                    "Разрешаю отправлять текст диаграмм, в том числе из подключённых файлов, на {server}",
                    "Allow sending diagram source, including diagrams from included files, to {server}"
                );
                form = form.push(
                    checkbox(settings.consent)
                        .label(label)
                        .on_toggle(|v| Message::Diagram(Consent(v))),
                );
            }
        }
        if self.scope != Scope::Document && settings.mode != Mode::Off {
            form = form.push(text(tr(
                "Настройка сохранится после перезапуска. Включайте только для доверенных файлов. При открытии документов возможен запуск программ или отправка исходников диаграмм на разрешённый сервер.",
                "This setting persists across restarts. Enable only for trusted files. Opening documents may run tools or send diagram source to the approved server."
            )).size(15).color(appearance::choose(iced::Color::from_rgb8(173,65,15),appearance::WARNING)));
        }
        let mut apply = button(tr("Применить", "Apply"));
        match settings.checked() {
            Ok(_) => apply = apply.on_press(Message::Diagram(Apply)),
            Err(reason) => form = form.push(text(reason).size(14)),
        }
        form = form.push(
            row![
                apply,
                button(tr("Отмена", "Cancel"))
                    .style(button::secondary)
                    .on_press(Message::Diagram(Cancel))
            ]
            .spacing(10),
        );
        center(
            scrollable(
                container(
                    container(form)
                        .width(Length::Fill)
                        .max_width(690)
                        .padding(26)
                        .style(container::rounded_box),
                )
                .center_x(Length::Fill),
            )
            .height(Length::Shrink),
        )
        .into()
    }
}
