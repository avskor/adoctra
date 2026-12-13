use super::{
    Element, Event, Length, Task, Workspace, button, column, container, keyboard, route, row, text,
};
use crate::analysis::links::Target;
use keyboard::{Key, key::Named};
use std::path::Path;

pub(super) fn modifiers(
    event: iced::Event,
    _: iced::event::Status,
    _: iced::window::Id,
) -> Option<Event> {
    match event {
        iced::Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
            Some(Event::LinkMode(m.command() && !m.alt() && !m.shift()))
        }
        iced::Event::Window(iced::window::Event::Unfocused) => Some(Event::LinkMode(false)),
        _ => None,
    }
}

pub(super) fn dismiss(
    event: iced::Event,
    _: iced::event::Status,
    _: iced::window::Id,
) -> Option<Event> {
    match event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(key),
            modifiers,
            ..
        }) if key == Named::Escape || (key == Named::ArrowLeft && modifiers.alt()) => {
            Some(Event::DismissDialog)
        }
        _ => None,
    }
}

impl Workspace {
    pub(super) fn follow_link(&mut self, index: usize) -> Task<Event> {
        let tab = &mut self.tabs[self.active];
        if !self.show_links || tab.parsing || tab.prompting() {
            return Task::none();
        }
        let Some(link) = tab.analysis.links.get(index) else {
            return Task::none();
        };
        match &link.target {
            Target::Here(_, point) => route(tab.id, tab.go_to(*point)),
            Target::Image(path) | Target::Document(path, _)
                if !path.is_file()
                    || adoctra_host::canonicalize(path).as_ref().ok() != Some(path) =>
            {
                tab.file.error = Some(ui_format!(
                    "Файл недоступен — {}",
                    "File unavailable — {}",
                    path.display()
                ));
                Task::none()
            }
            Target::Image(path) => {
                self.picture = Some(path.clone());
                Task::none()
            }
            Target::Document(path, id) => {
                let (path, id) = (path.clone(), id.clone());
                self.open_anchor(path, id)
            }
        }
    }

    pub(super) fn open_anchor(
        &mut self,
        path: std::path::PathBuf,
        anchor: Option<String>,
    ) -> Task<Event> {
        let task = self.open(path.clone());
        if self.index_of_path(&path) == Some(self.active) {
            let tab = &mut self.tabs[self.active];
            tab.pending_anchor = None;
            if let Some(id) = anchor {
                if tab.parsing {
                    tab.pending_anchor = Some(id);
                } else {
                    return Task::batch([task, route(tab.id, tab.go_anchor(id))]);
                }
            }
        }
        task
    }
}

pub(super) fn picture(path: &Path) -> Element<'_, Event> {
    use iced::widget::{image, svg};
    let content: Element<'_, Event> = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        svg(svg::Handle::from_path(path))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        image::viewer(image::Handle::from_path(path))
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    };
    container(
        column![
            row![
                text(path.display().to_string()).width(Length::Fill),
                button("×").on_press(Event::DismissDialog)
            ],
            content
        ]
        .spacing(10),
    )
    .padding(12)
    .into()
}

#[cfg(test)]
mod tests {
    use super::{Event, Workspace};
    use crate::{Message, analysis, menu};
    use std::{fs, sync::Arc};

    fn parsed(w: &mut Workspace) {
        let t = w.current();
        let m = Message::Parsed {
            revision: t.revision,
            analysis: Arc::new(analysis::analyze_file(
                &t.text,
                t.file.path.as_deref(),
                Default::default(),
            )),
            ms: 0.,
        };
        let _ = w.update(Event::Tab(t.id, m));
    }

    #[test]
    fn anchor_commands_on_reference_and_definition() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.adoc");
        fs::write(&path, "<<intro,Go>>\n\n[[intro]]\n== Intro").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(path);
        parsed(&mut w);
        let _ = w.update(Event::Menu(menu::Action::Definition));
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (2, 2)
        );
        let _ = w.update(Event::Menu(menu::Action::References));
        assert!(w.project_search.open);
        let _ = w.update(Event::DismissDialog);
        let _ = w.update(Event::Menu(menu::Action::Travel(true)));
        assert_eq!(
            w.current().document.as_ref().unwrap().char_position(),
            (0, 0)
        );
    }
    #[test]
    fn jumps_use_live_tabs_and_return_to_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.adoc");
        fs::write(&path,"= Book\n\nxref:part.adoc#_details[] <<_section>>\n\n== Section\n\nimage::example.png[]\n").unwrap();
        fs::write(dir.path().join("part.adoc"), "= Part\n\n== Details\n").unwrap();
        fs::write(dir.path().join("example.png"), "").unwrap();
        let mut w = Workspace::empty(true, false);
        let _ = w.open(path);
        parsed(&mut w);
        let id = w.current().id;
        let follow = |i| Event::Tab(id, Message::Follow(i));
        let back = || Event::Menu(menu::Action::Travel(true));
        let pos = |w: &Workspace| w.current().document.as_ref().unwrap().char_position();
        let _ = w.update(follow(0));
        assert_eq!(w.tabs.len(), 1);
        let _ = w.update(Event::LinkMode(true));
        let _ = w.update(follow(1));
        assert_eq!(pos(&w), (4, 0));
        let _ = w.update(back());
        assert_eq!(pos(&w), (0, 0));
        let _ = w.update(follow(0));
        assert_eq!(w.tabs.len(), 2);
        parsed(&mut w);
        assert_eq!(pos(&w), (2, 0));
        let _ = w.update(back());
        assert_eq!(w.current().id, id);
        // Returning to a document with images refreshes its resources.
        parsed(&mut w);
        let _ = w.update(follow(0));
        assert_eq!(w.tabs.len(), 2);
        assert_eq!(pos(&w), (2, 0));
        let _ = w.update(back());
        parsed(&mut w);
        let _ = w.update(follow(2));
        assert!(w.picture.as_ref().unwrap().ends_with("example.png"));
        let _ = w.update(Event::DismissDialog);
        assert!(w.picture.is_none());
        assert_eq!(pos(&w), (0, 0));
    }
}
