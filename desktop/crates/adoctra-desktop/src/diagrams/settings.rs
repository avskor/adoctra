use super::{Session, kroki};
use crate::appearance;
use crate::i18n::tr;
use crate::{App, Message};
use iced::{
    Element, Length, Task,
    widget::{button, center, checkbox, column, container, row, scrollable, text, text_input},
};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    Local,
    Online,
    Auto,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Отключено", "Off"),
            Self::Local => tr("Локальный", "Local"),
            Self::Online => tr("Онлайн", "Online"),
            Self::Auto => tr("Автоматический", "Automatic"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    Open,
    Select(Mode),
    Address(String),
    Consent(bool),
    Apply,
    Cancel,
}

#[derive(Clone)]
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
    fn checked(&self) -> Result<Self, &'static str> {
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

    pub fn view(&self, name: String, missing: bool) -> Element<'_, Message> {
        use Action::*;
        let mut modes = row![].spacing(6);
        for mode in [Mode::Off, Mode::Local, Mode::Online, Mode::Auto] {
            modes = modes.push(
                button(mode.label())
                    .style(if mode == self.mode {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Message::Diagram(Select(mode))),
            );
        }
        let mut form = column![
            text(tr("Диаграммы в превью", "Diagrams in preview")).size(23),
            text(ui_format!("Только для вкладки «{name}» до её закрытия", "Applies only to “{name}” until you close the tab")).size(15),
            modes.wrap(),
            text(match self.mode {
                Mode::Off => tr("Показывать исходный текст блоков без запуска программ и отправки данных.", "Show the source of each block without running programs or sending data."),
                Mode::Local => tr("Запускать установленные Graphviz, PlantUML и Mermaid. Включайте только для доверенных документов и подключённых файлов.", "Run installed Graphviz, PlantUML and Mermaid tools. Enable only if you trust the document and its included files."),
                Mode::Online => tr("Отправлять блоки Graphviz, PlantUML и Mermaid в Kroki при изменениях.", "Send Graphviz, PlantUML and Mermaid blocks to Kroki when they change."),
                Mode::Auto => tr("Запускать локальные программы для доверенных документов. Kroki используется только при отсутствии программы и с вашего разрешения.", "Run local tools for trusted documents. Use Kroki only when a tool is missing and you have given permission."),
            }),
        ].spacing(14);
        if matches!(self.mode, Mode::Auto | Mode::Online) {
            if missing && self.mode == Mode::Auto {
                form = form.push(
                    text(tr(
                        "Для части диаграмм нет локального генератора. Можно разрешить Kroki.",
                        "Some diagrams have no local renderer. You can allow Kroki to render them.",
                    ))
                    .size(15),
                );
            }
            form = form.push(text(tr("Сервер Kroki", "Kroki server"))).push(
                text_input("https://kroki.io", &self.address)
                    .on_input(|s| Message::Diagram(Address(s)))
                    .padding(9),
            );
            if let Ok(server) = kroki::endpoint(&self.address) {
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
                    checkbox(self.consent)
                        .label(label)
                        .on_toggle(|v| Message::Diagram(Consent(v))),
                );
            }
        }
        let mut apply = button(tr("Применить", "Apply"));
        match self.checked() {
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
            .height(Length::Fixed(500.)),
        )
        .into()
    }
}

impl App {
    pub fn diagram_settings(&mut self, action: Action) -> Task<Message> {
        use Action::*;
        if matches!(action, Open) {
            self.diagram_draft = Some(self.diagram_config.clone());
            return Task::none();
        }
        let Some(draft) = &mut self.diagram_draft else {
            return Task::none();
        };
        match action {
            Open => unreachable!(),
            Select(mode) => {
                if draft.mode != mode {
                    draft.consent = false;
                }
                draft.mode = mode;
            }
            Address(s) => {
                draft.address = s;
                draft.consent = false;
            }
            Consent(v) => draft.consent = v,
            Cancel => self.diagram_draft = None,
            Apply => {
                let Ok(settings) = draft.checked() else {
                    return Task::none();
                };
                self.diagram_draft = None;
                self.diagram_config = settings;
                self.diagrams = (self.diagram_config.mode != Mode::Off)
                    .then(|| Session::new(&self.diagram_config));
                return self.refresh();
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    #[test]
    fn consent_is_specific_to_this_tab_mode_and_address() {
        let (mut tab, _) = App::with_mode(String::new(), true);
        let change = |tab: &mut App, action| {
            let _ = tab.diagram_settings(action);
        };
        change(&mut tab, Open);
        change(&mut tab, Select(Mode::Online));
        change(&mut tab, Apply);
        assert!(tab.diagrams.is_none() && tab.prompting());
        change(&mut tab, Consent(true));
        change(&mut tab, Address("https://example.org/kroki/".into()));
        change(&mut tab, Apply);
        assert!(tab.diagrams.is_none());
        change(&mut tab, Consent(true));
        change(&mut tab, Apply);
        assert_eq!(tab.diagram_config.address, "https://example.org/kroki");
        assert!(tab.diagrams.is_some() && !tab.prompting());
        change(&mut tab, Open);
        change(&mut tab, Select(Mode::Auto));
        assert!(!tab.diagram_draft.as_ref().unwrap().consent);
        change(&mut tab, Cancel);
        assert_eq!(tab.diagram_config.mode, Mode::Online);
        change(&mut tab, Open);
        change(&mut tab, Select(Mode::Off));
        change(&mut tab, Apply);
        assert!(tab.diagrams.is_none() && !tab.diagram_config.consent);
    }
}
