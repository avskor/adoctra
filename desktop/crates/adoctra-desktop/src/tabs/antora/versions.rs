use super::{Action, Catalog, Event, Workspace, tr};
use iced::{
    Element, Length, Task,
    widget::{button, column, pick_list, row, text},
};
use std::{collections::BTreeSet, path::PathBuf};

#[derive(Clone, PartialEq, Eq)]
struct Choice(String, Option<PathBuf>);
impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
fn select(choice: Choice) -> Event {
    Event::Antora(Action::Version(choice.1))
}

impl Workspace {
    pub(super) fn select_antora_version(&mut self, root: Option<PathBuf>) -> Task<Event> {
        let Some(cat) = self.antora.catalog.clone() else {
            return Task::none();
        };
        let Some(path) = root else {
            self.antora.selected = None;
            self.antora.missing = false;
            return Task::none();
        };
        let Some(index) = cat.components.iter().position(|c| c.root == path) else {
            return Task::none();
        };
        self.antora.selected = Some(path);
        self.antora.missing = false;
        if let Some(from) = self.current().file.path.as_ref()
            && let Some(item) = cat.items.get(from)
            && item.family == "page"
            && item.component != index
            && cat.components[item.component].name == cat.components[index].name
        {
            if let Some(page) = cat.counterpart(from, index) {
                return self.antora_action(Action::Open(page.clone(), None));
            }
            self.antora.missing = true;
        }
        Task::none()
    }

    pub(super) fn version_controls(&self, cat: &Catalog) -> Element<'static, Event> {
        let mut controls = column![].spacing(4);
        if cat.components.len() < 2 {
            return controls.into();
        }
        let selected = self
            .antora
            .selected
            .as_ref()
            .and_then(|path| cat.components.iter().position(|c| c.root == *path));
        let all = Choice(tr("Все компоненты", "All components").into(), None);
        let mut components = vec![all.clone()];
        let mut active = all;
        for name in cat
            .components
            .iter()
            .map(|c| &c.name)
            .collect::<BTreeSet<_>>()
        {
            let i = cat
                .select_version(name, None)
                .unwrap_or_else(|_| cat.versions(name)[0]);
            let choice = Choice(name.clone(), Some(cat.components[i].root.clone()));
            if selected.is_some_and(|s| cat.components[s].name == *name) {
                active = choice.clone();
            }
            components.push(choice);
        }
        let single = components.len() == 2;
        let mut bar = row![].spacing(4);
        if !single {
            bar = bar.push(
                pick_list(components, Some(active), select)
                    .width(Length::FillPortion(3))
                    .text_size(14),
            );
        }
        if let Some(i) = selected.or_else(|| single.then_some(0)) {
            let ids = cat.versions(&cat.components[i].name);
            if ids.len() > 1 {
                let option = |i: usize| {
                    let c = &cat.components[i];
                    let label = if c.prerelease {
                        format!("{} · pre", c.version_label())
                    } else {
                        c.version_label()
                    };
                    Choice(label, Some(c.root.clone()))
                };
                let mut options = ids.into_iter().map(option).collect::<Vec<_>>();
                let all = Choice(tr("Все версии", "All versions").into(), None);
                if single {
                    options.insert(0, all.clone());
                }
                bar = bar.push(
                    pick_list(options, Some(selected.map(option).unwrap_or(all)), select)
                        .width(Length::FillPortion(2))
                        .text_size(14),
                );
            }
        }
        controls = controls.push(bar);
        if self.antora.missing
            && let Some(i) = selected
        {
            controls = controls.push(
                text(tr(
                    "В этой версии нет открытой страницы.",
                    "This page is missing in this version.",
                ))
                .size(13),
            );
            if let Some(page) = cat.lookup(i, "ROOT", &cat.components[i].start, "page") {
                controls = controls.push(
                    button(text(tr("Открыть главную", "Open start page")).size(13))
                        .on_press(Event::Antora(Action::Open(page.clone(), None))),
                );
            }
        }
        controls.into()
    }
}
