//! Shared policies live in the user's profile. Keep tab overrides and renderer
//! caches out of the session and never take permissions from a project file.
use super::{Event, Workspace, manage, route};
use crate::{
    App,
    diagrams::{Action, Draft, Mode, Scope, Session, Settings},
};
use iced::Task;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Preferences {
    global: Settings,
    projects: BTreeMap<PathBuf, Settings>,
}

impl Preferences {
    pub(super) fn validated(mut self) -> Self {
        for setting in self.projects.values_mut().chain([&mut self.global]) {
            *setting = setting.checked().unwrap_or_default();
        }
        self
    }

    fn project(&self, root: Option<&Path>, tab: &App) -> Option<&Settings> {
        root.and_then(|folder| {
            let settings = self.projects.get(folder)?;
            manage::check_entry(folder, tab.file.path.as_deref()?, false).ok()?;
            Some(settings)
        })
    }

    pub(super) fn configure(&self, root: Option<&Path>, tab: &mut App, force: bool) -> Task<Event> {
        if tab.document.is_none() {
            return Task::none();
        }
        let settings = tab
            .diagram_override
            .as_ref()
            .unwrap_or_else(|| self.project(root, tab).unwrap_or(&self.global));
        if !force && *settings == tab.diagram_config {
            return Task::none();
        }
        tab.diagram_config = settings.clone();
        tab.diagrams =
            (tab.diagram_config.mode != Mode::Off).then(|| Session::new(&tab.diagram_config));
        route(tab.id, tab.refresh())
    }
}

impl Workspace {
    pub(super) fn sync_diagrams(&mut self) -> Task<Event> {
        let root = self.project.root.as_deref();
        Task::batch(
            self.tabs
                .iter_mut()
                .map(|tab| self.diagram_preferences.configure(root, tab, false)),
        )
    }

    fn diagram_dialog(&self, scope: Scope) -> Option<Draft> {
        let tab = self.current();
        let prefs = &self.diagram_preferences;
        let root = self.project.root.as_ref();
        let project = prefs.project(self.project.root.as_deref(), tab);
        let (own, inherited) = match scope {
            Scope::Document => (
                tab.diagram_override.as_ref(),
                Some(project.unwrap_or(&prefs.global)),
            ),
            Scope::Project => (prefs.projects.get(root?), Some(&prefs.global)),
            Scope::Global => (Some(&prefs.global), None),
        };
        Some(Draft {
            scope,
            project: root.cloned(),
            inherits_project: scope == Scope::Document && project.is_some(),
            settings: own.or(inherited)?.clone(),
            inherit: own.is_none(),
            inherited: inherited.cloned(),
        })
    }

    pub(super) fn diagram_settings(&mut self, action: Action) -> Task<Event> {
        let i = self.active;
        if self.tabs[i].document.is_none() {
            return Task::none();
        }
        if matches!(action, Action::Open) {
            self.tabs[i].diagram_draft = self.diagram_dialog(Scope::Document);
            return Task::none();
        }
        let Some(draft) = &mut self.tabs[i].diagram_draft else {
            return Task::none();
        };
        match action {
            Action::Open => unreachable!(),
            Action::Target(scope) => {
                if scope != draft.scope
                    && let Some(next) = self.diagram_dialog(scope)
                {
                    self.tabs[i].diagram_draft = Some(next);
                }
            }
            Action::Inherit => {
                if let Some(parent) = &draft.inherited {
                    draft.settings = parent.clone();
                    draft.inherit = true;
                }
            }
            Action::Select(mode) => {
                if draft.inherit || draft.settings.mode != mode {
                    draft.settings.consent = false;
                }
                draft.inherit = false;
                draft.settings.mode = mode;
            }
            Action::Address(address) if !draft.inherit => {
                draft.settings.address = address;
                draft.settings.consent = false;
            }
            Action::Consent(value) if !draft.inherit => draft.settings.consent = value,
            Action::Address(_) | Action::Consent(_) => {}
            Action::Cancel => self.tabs[i].diagram_draft = None,
            Action::Apply => {
                let Ok(settings) = draft.settings.checked() else {
                    return Task::none();
                };
                let draft = self.tabs[i].diagram_draft.take().unwrap();
                if draft.project != self.project.root {
                    return Task::none();
                }
                if draft.scope == Scope::Document {
                    let tab = &mut self.tabs[i];
                    tab.diagram_override = (!draft.inherit).then_some(settings);
                    return self.diagram_preferences.configure(
                        self.project.root.as_deref(),
                        tab,
                        true,
                    );
                }
                if draft.scope == Scope::Global {
                    self.diagram_preferences.global = settings;
                } else if let Some(root) = draft.project {
                    if draft.inherit {
                        self.diagram_preferences.projects.remove(&root);
                    } else {
                        self.diagram_preferences.projects.insert(root, settings);
                    }
                }
                if let Err(e) = self.save_session(self.current().id) {
                    self.tabs[i].file.error = Some(ui_format!(
                        "Не удалось сохранить настройки. {e}",
                        "Could not save settings. {e}"
                    ));
                }
                return self.sync_diagrams();
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Message, files::File, menu};
    use Action::*;
    fn change(w: &mut Workspace, actions: impl IntoIterator<Item = Action>) {
        for action in actions {
            let _ = w.update(Event::Tab(w.current().id, Message::Diagram(action)));
        }
    }

    #[test]
    fn global_changes_cover_existing_and_new_tabs_and_keep_explicit_off() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        let _ = w.update(Event::Menu(menu::Action::Diagrams));
        change(&mut w, [Target(Scope::Project)]);
        assert_eq!(
            w.current().diagram_draft.as_ref().unwrap().scope,
            Scope::Document
        );
        change(&mut w, [Select(Mode::Off), Apply]);
        let _ = w.add(File::default());
        change(
            &mut w,
            [Open, Target(Scope::Global), Select(Mode::Local), Apply],
        );
        let _ = w.add(File::default());
        assert!(w.tabs[0].diagrams.is_none());
        assert!(w.tabs[1..].iter().all(|t| t.diagrams.is_some()));
        let _ = w.update(Event::Select(0));
        change(&mut w, [Open, Inherit, Apply]);
        assert!(w.tabs.iter().all(|t| t.diagrams.is_some()));
        change(
            &mut w,
            [Open, Target(Scope::Global), Select(Mode::Off), Apply],
        );
        assert!(w.tabs.iter().all(|t| t.diagrams.is_none()));
    }

    #[test]
    fn project_and_global_survive_restart_but_tab_grants_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("docs");
        std::fs::create_dir(&root).unwrap();
        let workspace = || {
            let mut w = Workspace::empty(true, false);
            w.state_path = Some(dir.path().join("profile/session.json"));
            w
        };
        let mut w = workspace();
        let _ = w.set_folder(Some(root.clone()));
        for path in [
            root.join("a.adoc"),
            root.join("b.adoc"),
            dir.path().join("outside.adoc"),
        ] {
            std::fs::write(&path, "= Test").unwrap();
            let _ = w.add(File::read(path).unwrap());
        }
        let _ = w.update(Event::Select(0));
        change(&mut w, [Open, Select(Mode::Off), Apply]);
        change(
            &mut w,
            [Open, Target(Scope::Project), Select(Mode::Local), Apply],
        );
        change(
            &mut w,
            [Open, Target(Scope::Global), Select(Mode::Auto), Apply],
        );
        let modes = |w: &Workspace| {
            w.tabs
                .iter()
                .map(|t| t.diagram_config.mode)
                .collect::<Vec<_>>()
        };
        assert_eq!(modes(&w), [Mode::Off, Mode::Local, Mode::Auto]);
        let mut restored = workspace();
        let _ = restored.load_session(true);
        assert_eq!(modes(&restored), [Mode::Local, Mode::Local, Mode::Auto]);
        let _ = restored.set_folder(None);
        assert_eq!(modes(&restored), [Mode::Auto; 3]);
        let _ = restored.set_folder(Some(root));
        assert_eq!(modes(&restored), [Mode::Local, Mode::Local, Mode::Auto]);
        change(
            &mut restored,
            [Open, Target(Scope::Project), Inherit, Apply],
        );
        assert_eq!(modes(&restored), [Mode::Auto; 3]);
    }

    #[test]
    fn consent_is_specific_to_scope_mode_and_address() {
        let mut w = Workspace::empty(true, false);
        let _ = w.add(File::default());
        change(&mut w, [Open, Select(Mode::Online), Apply]);
        assert!(w.current().diagrams.is_none() && w.current().prompting());
        change(
            &mut w,
            [
                Consent(true),
                Address("https://example.org/kroki/".into()),
                Apply,
            ],
        );
        assert!(w.current().diagrams.is_none());
        change(&mut w, [Consent(true), Apply]);
        assert_eq!(
            w.current().diagram_config.address,
            "https://example.org/kroki"
        );
        change(&mut w, [Open, Select(Mode::Auto)]);
        assert!(!w.current().diagram_draft.as_ref().unwrap().settings.consent);
        change(&mut w, [Cancel]);
        assert_eq!(w.current().diagram_config.mode, Mode::Online);
        change(
            &mut w,
            [Open, Target(Scope::Global), Select(Mode::Online), Apply],
        );
        assert!(w.current().prompting());
        change(&mut w, [Cancel, Open, Select(Mode::Off), Apply]);
        assert!(w.current().diagrams.is_none() && !w.current().diagram_config.consent);
    }
}
