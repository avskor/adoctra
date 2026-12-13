//! Export a static DBusMenu to X11 desktops with an AppMenu registrar.
//! Keep the local bar until registration succeeds and restore it on owner loss.
use super::{Action, Label, groups};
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
                nodes: nodes(document),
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

pub fn language_changed(bus: Connection) -> Task<Event> {
    let revision = REVISION
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .wrapping_add(1);
    Task::future(async move {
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
}

fn nodes(document: bool) -> Vec<Node> {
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
    nodes
}

struct DesktopMenu {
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
        if !n.label.get().is_empty() {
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
        } else if n.action.is_none() {
            props.insert("type", "separator".into());
        }
        props.retain(|key, _| names.is_empty() || names.iter().any(|name| name == key));
        Ok((id, props, children))
    }

    async fn dispatch(&self, id: i32, name: &str) -> bool {
        let Some(node) = self.nodes.get(id as usize) else {
            return false;
        };
        if name == "clicked"
            && let Some(action) = node.action
        {
            return self.tx.clone().send(Event::Menu(action)).await.is_ok();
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
        Ok((
            REVISION.load(std::sync::atomic::Ordering::Relaxed),
            self.layout(id, depth, &names)?,
        ))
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
    fn layout_depth_filters_and_clicks_follow_the_same_ids() {
        let (tx, mut rx) = mpsc::channel(4);
        let menu = DesktopMenu {
            nodes: nodes(true),
            tx,
        };
        let (_, _, groups) = menu.get_layout(0, -1, vec![]).unwrap().1;
        assert_eq!(groups.len(), 6);
        let find = |id: usize, label: &str| {
            menu.nodes[id]
                .children
                .iter()
                .copied()
                .find(|&child| menu.nodes[child as usize].label.get() == label)
                .unwrap() as usize
        };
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
        assert_eq!(find(find(find(0, "Format"), "List"), "Task list"), tasks);
        assert!(menu.layout(-1, -1, &[]).is_err());
        let new = menu.nodes[file as usize].children[0];
        block_on(async {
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
