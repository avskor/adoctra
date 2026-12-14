//! Export a DBusMenu to X11 desktops with an AppMenu registrar.
//! Keep the local bar until registration succeeds and restore it on owner loss.
use super::{Action, Label, groups};
use crate::recent::History;
use crate::tabs::Event;
use iced::{
    Task,
    futures::{SinkExt, StreamExt, channel::mpsc::Sender},
    window,
};
use raw_window_handle::RawWindowHandle;
use std::collections::HashMap;
use zbus::{
    Connection, Proxy,
    zvariant::{ObjectPath, Value},
};

const REGISTRAR: &str = "com.canonical.AppMenu.Registrar";
const PATH: &str = "/org/adoctra/Menu";

pub fn connect(document: bool) -> Task<Event> {
    window::latest()
        .and_then(|id| {
            window::run(id, |w| match w.window_handle().ok()?.as_raw() {
                RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok(),
                RawWindowHandle::Xcb(h) => Some(h.window.get()),
                _ => None,
            })
        })
        .and_then(move |xid| {
            Task::stream(iced::stream::channel(16, async move |mut tx| {
                let _ = register(xid, document, tx.clone()).await;
                let _ = tx.send(Event::GlobalMenu(None)).await;
            }))
        })
}

async fn register(xid: u32, document: bool, mut tx: Sender<Event>) -> zbus::Result<()> {
    let bus = Connection::session().await?;
    let registrar = Proxy::new(
        &bus,
        REGISTRAR,
        "/com/canonical/AppMenu/Registrar",
        REGISTRAR,
    )
    .await?;
    let mut owners = registrar.receive_owner_changed().await?;
    let dbus = zbus::fdo::DBusProxy::new(&bus).await?;
    let mut running = dbus.name_has_owner(REGISTRAR.try_into()?).await?;
    bus.object_server()
        .at(
            PATH,
            DesktopMenu {
                revision: 1,
                nodes: nodes(document, &History::default()),
                tx: tx.clone(),
            },
        )
        .await?;
    loop {
        let active = running
            && registrar
                .call::<_, _, ()>("RegisterWindow", &(xid, ObjectPath::try_from(PATH)?))
                .await
                .is_ok();
        if tx
            .send(Event::GlobalMenu(active.then(|| bus.clone())))
            .await
            .is_err()
        {
            break;
        }
        let Some(owner) = owners.next().await else {
            break;
        };
        running = owner.is_some();
    }
    Ok(())
}

static REVISION: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

pub fn update(bus: Connection, document: bool, history: History) -> Task<Event> {
    let revision = REVISION
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .wrapping_add(1);
    Task::future(async move {
        let Ok(interface) = bus.object_server().interface::<_, DesktopMenu>(PATH).await else {
            return;
        };
        {
            let mut menu = interface.get_mut().await;
            if menu.revision >= revision {
                return;
            }
            menu.revision = revision;
            menu.nodes = nodes(document, &history);
        }
        let _ = bus
            .emit_signal(
                None::<&str>,
                PATH,
                "com.canonical.dbusmenu",
                "LayoutUpdated",
                &(revision, 0i32),
            )
            .await;
    })
    .discard()
}

type Props = HashMap<&'static str, Value<'static>>;
type Layout = (i32, Props, Vec<Value<'static>>);
type Request = (i32, String, zbus::zvariant::OwnedValue, u32);

#[derive(Default)]
struct Node {
    label: Label,
    children: Vec<i32>,
    action: Option<Action>,
    recent: Option<Box<(String, Option<Event>)>>,
}

fn nodes(document: bool, history: &History) -> Vec<Node> {
    fn append(nodes: &mut Vec<Node>, parent: usize, label: Label, action: Option<Action>) {
        let id = nodes.len();
        nodes[parent].children.push(id as i32);
        nodes.push(Node {
            label,
            ..Node::default()
        });
        if let Some(Action::Submenu(entries)) = action {
            for &(name, _, child) in entries {
                append(nodes, id, name, child);
            }
        } else {
            nodes[id].action = action;
        }
    }
    let mut nodes = vec![Node::default()];
    for &(label, items) in groups(document) {
        append(&mut nodes, 0, label, Some(Action::Submenu(items)));
    }
    // Append dynamic items after the fixed tree so that command IDs stay stable.
    for parent in 0..nodes.len() {
        if let Some(Action::Recent(kind)) = nodes[parent].action {
            for item in history.items(kind) {
                let id = nodes.len() as i32;
                nodes[parent].children.push(id);
                nodes.push(Node {
                    recent: Some(Box::new(item)),
                    ..Node::default()
                });
            }
        }
    }
    nodes
}

struct DesktopMenu {
    revision: u32,
    nodes: Vec<Node>,
    tx: Sender<Event>,
}

impl DesktopMenu {
    fn layout(&self, id: i32, depth: i32, names: &[String]) -> zbus::fdo::Result<Layout> {
        let n = self
            .nodes
            .get(id as usize)
            .ok_or_else(|| zbus::fdo::Error::InvalidArgs(id.to_string()))?;
        let mut props = Props::new();
        if let Some((label, event)) = n.recent.as_deref() {
            props.insert("label", label.replace('_', "__").into());
            if event.is_none() {
                props.insert("enabled", false.into());
            }
        } else if !n.label.get().is_empty() {
            props.insert("label", n.label.get().into());
        }
        let mut children = Vec::new();
        if !n.children.is_empty() {
            props.insert("children-display", "submenu".into());
            if depth != 0 {
                for &child in &n.children {
                    children.push(Value::new(self.layout(
                        child,
                        depth.saturating_sub(1),
                        names,
                    )?));
                }
            }
        } else if n.action.is_none() && n.recent.is_none() {
            props.insert("type", "separator".into());
        }
        props.retain(|key, _| names.is_empty() || names.iter().any(|name| name == key));
        Ok((id, props, children))
    }

    async fn dispatch(&self, id: i32, name: &str) -> bool {
        let Some(node) = self.nodes.get(id as usize) else {
            return false;
        };
        if name == "clicked" {
            let event = match node.recent.as_deref() {
                Some((_, event)) => event.clone(),
                None => node
                    .action
                    .filter(|a| !matches!(a, Action::Recent(_)))
                    .map(Event::Menu),
            };
            if let Some(event) = event {
                return self.tx.clone().send(event).await.is_ok();
            }
        }
        true
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DesktopMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        4
    }
    #[zbus(property)]
    fn text_direction(&self) -> &str {
        "ltr"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "normal"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        vec![]
    }

    fn get_layout(
        &self,
        id: i32,
        depth: i32,
        names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, Layout)> {
        Ok((self.revision, self.layout(id, depth, &names)?))
    }
    fn get_group_properties(&self, mut ids: Vec<i32>, names: Vec<String>) -> Vec<(i32, Props)> {
        if ids.is_empty() {
            ids.extend(0..self.nodes.len() as i32);
        }
        ids.into_iter()
            .filter_map(|id| {
                self.layout(id, 0, &names)
                    .ok()
                    .map(|(_, props, _)| (id, props))
            })
            .collect()
    }
    fn get_property(&self, id: i32, name: String) -> zbus::fdo::Result<Value<'static>> {
        self.layout(id, 0, &[])?
            .1
            .remove(name.as_str())
            .ok_or(zbus::fdo::Error::UnknownProperty(name))
    }
    async fn event(&self, id: i32, name: String, _data: Value<'_>, _timestamp: u32) {
        self.dispatch(id, &name).await;
    }
    async fn event_group(&self, events: Vec<Request>) -> Vec<i32> {
        let mut errors = Vec::new();
        for (id, name, _, _) in events {
            if !self.dispatch(id, &name).await {
                errors.push(id)
            }
        }
        errors
    }
    fn about_to_show(&self, _id: i32) -> bool {
        false
    }
    fn about_to_show_group(&self, ids: Vec<i32>) -> (Vec<i32>, Vec<i32>) {
        (
            vec![],
            ids.into_iter()
                .filter(|&id| id as usize >= self.nodes.len())
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::{channel::mpsc, executor::block_on};
    #[test]
    fn recent_menu_dispatches_the_original_path() {
        use crate::recent::Kind;
        let (tx, mut rx) = mpsc::channel(4);
        let path = std::path::Path::new("/tmp/a_b.adoc");
        let mut history = History::default();
        history.record(Kind::Document, path);
        let menu = DesktopMenu {
            revision: 2,
            nodes: nodes(true, &history),
            tx,
        };
        let parent = menu
            .nodes
            .iter()
            .find(|n| matches!(n.action, Some(Action::Recent(Kind::Document))))
            .unwrap();
        let id = parent.children[0];
        assert_eq!(
            menu.get_property(id, "label".into()).unwrap(),
            Value::from("a__b.adoc  —  /tmp")
        );
        assert!(block_on(menu.dispatch(id, "clicked")));
        assert!(matches!(rx.try_recv(), Ok(Event::Reopen(Kind::Document, p)) if p == path));
        assert!(block_on(menu.dispatch(parent.children[1], "clicked")));
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Menu(Action::ClearRecent(Kind::Document)))
        ));
    }

    #[test]
    fn layout_depth_filters_and_clicks_follow_the_same_ids() {
        let (tx, mut rx) = mpsc::channel(4);
        let menu = DesktopMenu {
            revision: 1,
            nodes: nodes(true, &History::default()),
            tx,
        };
        let (_, _, groups) = menu.get_layout(0, -1, vec![]).unwrap().1;
        assert_eq!(groups.len(), super::groups(true).len());
        let find = |id: usize, label: &str| {
            menu.nodes[id]
                .children
                .iter()
                .copied()
                .find(|&child| menu.nodes[child as usize].label.get() == label)
                .unwrap() as usize
        };
        let compare = find(find(0, "Git"), "Сравнить с индексом");
        assert!(matches!(
            menu.nodes[compare].action,
            Some(Action::Git(crate::tabs::git::Command::Compare(
                adoctra_git::Base::Index
            )))
        ));
        let format = find(0, "Формат");
        let lists = find(format, "Список");
        let tasks = find(lists, "Список задач");
        assert!(matches!(
            menu.nodes[tasks].action,
            Some(Action::ApplyBlock(crate::document::Block::Tasks))
        ));
        let file = menu.nodes[0].children[0];
        let (_, props, children) = menu.layout(file, 0, &["label".into()]).unwrap();
        assert_eq!(props.len(), 1);
        assert_eq!(props["label"], Value::from("Файл"));
        assert!(children.is_empty());
        crate::i18n::Language::English.apply();
        assert_eq!(
            menu.get_property(file, "label".into()).unwrap(),
            Value::from("File")
        );
        assert_eq!(find(find(0, "Git"), "Compare with index"), compare);
        assert_eq!(find(find(find(0, "Format"), "List"), "Task list"), tasks);
        assert!(menu.layout(-1, -1, &[]).is_err());
        let new = menu.nodes[file as usize].children[0];
        block_on(async {
            assert!(menu.dispatch(compare as i32, "clicked").await);
            assert!(matches!(
                rx.try_recv(),
                Ok(Event::Menu(Action::Git(
                    crate::tabs::git::Command::Compare(adoctra_git::Base::Index)
                )))
            ));
            assert!(menu.dispatch(new, "hovered").await);
            assert!(rx.try_recv().is_err());
            assert!(menu.dispatch(new, "clicked").await);
            assert!(matches!(
                rx.try_recv(),
                Ok(Event::Menu(Action::File(crate::files::Command::New)))
            ));
        });
    }
}
