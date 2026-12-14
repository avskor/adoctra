use super::{
    Event, Workspace,
    diagnostics::index::book::report::{Report, scan},
    manage,
    project_search::document,
    route, tr,
};
use iced::{
    Element, Length, Task,
    widget::{button, column, row, scrollable, text},
};
use std::{
    net::{IpAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Section {
    Outside,
    Unused,
    Graph,
    Links,
}
#[derive(Debug, Clone)]
pub enum Action {
    Ready(Weak<()>, Arc<Report>),
    Reload,
    Open(PathBuf, usize),
    Show(Section, usize),
    Check,
    Checked(Weak<()>, String),
}
pub(super) struct Dialog {
    root: PathBuf,
    main: Option<PathBuf>,
    owner: Arc<()>,
    data: Option<Arc<Report>>,
    section: Section,
    offset: usize,
    checking: bool,
    results: Vec<String>,
}

fn external(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && !matches!(
                    v.octets(),
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, ..]
                        | [198, 18 | 19, ..]
                )
        }
        IpAddr::V6(v) => {
            matches!(v.segments(), [0x2000..=0x3fff, ..])
                && !matches!(v.segments(), [0x2001, 0 | 0xdb8, ..] | [0x2002, ..])
        }
    }
}

fn check_link(agent: &ureq::Agent, url: &str) -> String {
    match agent.head(url).call() {
        Ok(r) => format!("HTTP {}", r.status()),
        Err(ureq::Error::Status(code, _)) => format!("HTTP {code}"),
        Err(ureq::Error::Transport(_)) => tr("Нет ответа", "No response").into(),
    }
}

fn check_links(data: Arc<Report>, token: Weak<()>) -> Task<Event> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .try_proxy_from_env(false)
        .timeout(Duration::from_secs(8))
        .resolver(|host: &str| {
            Ok(host
                .to_socket_addrs()?
                .filter(|addr| external(addr.ip()))
                .collect())
        })
        .build();
    Task::stream(iced::futures::stream::unfold(0, move |i| {
        let agent = agent.clone();
        let data = data.clone();
        let token = token.clone();
        async move {
            if token.strong_count() == 0 {
                return None;
            }
            let url = data.urls.get(i)?.0.clone();
            let status = blocking::unblock(move || check_link(&agent, &url)).await;
            Some((Event::Report(Action::Checked(token, status)), i + 1))
        }
    }))
}

impl Workspace {
    pub(super) fn show_report(&mut self) -> Task<Event> {
        let Some(root) = self.project.root.clone() else {
            return Task::none();
        };
        let main = self.project.main.clone();
        let drafts = self
            .tabs
            .iter()
            .filter_map(|tab| {
                let p = tab.file.path.as_ref()?;
                (p.starts_with(&root) && document(p)).then(|| (p.clone(), tab.text.clone()))
            })
            .collect();
        let owner = Arc::new(());
        let token = Arc::downgrade(&owner);
        self.report = Some(Dialog {
            root: root.clone(),
            main: main.clone(),
            owner,
            data: None,
            section: if main.is_some() {
                Section::Outside
            } else {
                Section::Unused
            },
            offset: 0,
            checking: false,
            results: Vec::new(),
        });
        Task::perform(
            blocking::unblock(move || {
                let data = scan(&root, main.as_deref(), drafts, &token).unwrap_or_else(|| Report {
                    partial: true,
                    ..Default::default()
                });
                Action::Ready(token, Arc::new(data))
            }),
            Event::Report,
        )
    }
    pub(super) fn report_action(&mut self, action: Action) -> Task<Event> {
        let Some(dialog) = self.report.as_mut() else {
            return Task::none();
        };
        let token = Arc::downgrade(&dialog.owner);
        match action {
            Action::Ready(t, data) if token.ptr_eq(&t) => {
                if data.outside.is_none() {
                    dialog.section = Section::Unused;
                }
                dialog.data = Some(data);
            }
            Action::Reload => return self.show_report(),
            Action::Show(section, offset) => {
                dialog.section = section;
                dialog.offset = offset;
            }
            Action::Check
                if !dialog.checking
                    && let Some(data) = dialog.data.clone() =>
            {
                dialog.checking = true;
                dialog.results.clear();
                return check_links(data, token);
            }
            Action::Checked(t, status) if token.ptr_eq(&t) && dialog.checking => {
                dialog.results.push(status);
                dialog.checking = dialog
                    .data
                    .as_ref()
                    .is_some_and(|r| dialog.results.len() < r.urls.len());
            }
            Action::Open(path, line) => {
                if manage::check_entry(&dialog.root, &path, false).is_err() {
                    return self.show_report();
                }
                self.report = None;
                if crate::files::is_image(&path) {
                    self.picture = Some(path);
                } else if document(&path) {
                    let open = self.open(path.clone());
                    if self.index_of_path(&path) == Some(self.active) {
                        let tab = &mut self.tabs[self.active];
                        return Task::batch([open, route(tab.id, tab.go_to((line, 0)))]);
                    }
                    return open;
                }
            }
            _ => {}
        }
        Task::none()
    }
}

impl Dialog {
    pub(super) fn view(&self) -> Element<'_, Event> {
        const PAGE: usize = 100;
        let relative = |p: &Path| {
            p.strip_prefix(&self.root)
                .unwrap_or(p)
                .display()
                .to_string()
        };
        let mut panel = column![
            row![
                text(tr("Анализ проекта", "Project analysis"))
                    .size(22)
                    .width(Length::Fill),
                button(tr("Обновить", "Refresh")).on_press(Event::Report(Action::Reload)),
                button(tr("Закрыть", "Close")).on_press(Event::DismissDialog)
            ]
            .spacing(10)
        ]
        .spacing(12)
        .padding(18);
        let Some(r) = &self.data else {
            return panel
                .push(text(tr("Анализ файлов…", "Analyzing files…")))
                .into();
        };
        panel = panel.push(text(ui_format!(
            "Документов {} · изображений {} · слов {} · знаков {} · ≈ {} мин",
            "{} documents · {} images · {} words · {} characters · ≈ {} min",
            r.documents,
            r.images,
            r.words,
            r.characters,
            r.words.div_ceil(200)
        )));
        if r.partial {
            panel = panel.push(text(tr(
                "Проверены не все файлы. Список может быть неполным.",
                "Partial scan. Some files could not be checked.",
            )));
        }
        panel = panel.push(
            text(match &self.main {
                Some(p) => ui_format!("Главный документ — {}", "Main document — {}", relative(p)),
                None => tr(
                    "Чтобы найти главы вне книги, выберите главный документ в настройках проекта.",
                    "Choose a main document in project settings to find chapters outside the book.",
                )
                .into(),
            })
            .size(14),
        );
        let mut tabs = row![].spacing(6);
        let mut count = 0;
        for (section, title, n) in [
            (
                Section::Outside,
                tr("Вне книги", "Outside book"),
                r.outside.as_ref().map(Vec::len),
            ),
            (
                Section::Unused,
                tr("Изображения без ссылок", "Unused images"),
                Some(r.unused.len()),
            ),
            (
                Section::Graph,
                tr("Зависимости", "Dependencies"),
                Some(r.edges.len()),
            ),
            (
                Section::Links,
                tr("Внешние ссылки", "External links"),
                Some(r.urls.len()),
            ),
        ] {
            let Some(n) = n else { continue };
            let active = self.section == section;
            if active {
                count = n;
            }
            tabs = tabs.push(
                button(text(format!("{title} · {n}")).size(14))
                    .style(if active {
                        button::primary
                    } else {
                        button::secondary
                    })
                    .on_press(Event::Report(Action::Show(section, 0))),
            );
        }
        panel = panel.push(tabs);
        if self.section == Section::Links && count > 0 {
            let warning = tr(
                "Проверка отправит HEAD по указанным URL, включая параметры. Перенаправления не выполняются.",
                "Checking sends HEAD requests to these URLs including query parameters. Redirects are not followed.",
            );
            let label = if self.checking {
                let n = self.results.len();
                ui_format!("Проверено {n} из {count}", "Checked {n} of {count}")
            } else {
                tr("Проверить ссылки", "Check links").to_owned()
            };
            panel = panel.push(text(warning).size(14)).push(
                button(text(label))
                    .on_press_maybe((!self.checking).then_some(Event::Report(Action::Check))),
            );
        }
        let mut list = column![].spacing(3);
        let item = |p: &Path, line: usize, label: String| {
            button(text(label).size(15))
                .style(button::text)
                .on_press_maybe(
                    (document(p) || crate::files::is_image(p))
                        .then(|| Event::Report(Action::Open(p.into(), line))),
                )
        };
        if count == 0 {
            list = list.push(text(tr("Список пуст", "No entries")));
        }
        for i in self.offset..count.min(self.offset + PAGE) {
            match self.section {
                Section::Outside | Section::Unused => {
                    let p = if self.section == Section::Outside {
                        &r.outside.as_ref().unwrap()[i]
                    } else {
                        &r.unused[i]
                    };
                    list = list.push(item(p, 0, relative(p)));
                }
                Section::Graph => {
                    let (from, kind, to) = &r.edges[i];
                    list = list.push(
                        row![
                            item(from, 0, relative(from)),
                            text(format!(" — {kind} → ")).size(14),
                            item(to, 0, relative(to))
                        ]
                        .align_y(iced::Alignment::Center),
                    );
                }
                Section::Links => {
                    let (url, path, line) = &r.urls[i];
                    let status = self.results.get(i).map_or("", String::as_str);
                    list = list.push(item(
                        path,
                        *line,
                        format!("{status}   {}:{}   {url}", relative(path), line + 1),
                    ));
                }
            }
        }
        if count > PAGE {
            panel = panel.push(
                row![
                    button("←").on_press_maybe((self.offset > 0).then(|| Event::Report(
                        Action::Show(self.section, self.offset.saturating_sub(PAGE))
                    ))),
                    text(format!(
                        "{}–{} / {count}",
                        self.offset + 1,
                        count.min(self.offset + PAGE)
                    )),
                    button("→").on_press_maybe((self.offset + PAGE < count).then_some(
                        Event::Report(Action::Show(self.section, self.offset + PAGE))
                    ))
                ]
                .spacing(12),
            );
        }
        panel.push(scrollable(list).height(Length::Fill)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn head_returns_redirect_status_without_following_it() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (mut client, _) = server.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut input = BufReader::new(&client).lines();
            assert_eq!(input.next().unwrap().unwrap(), "HEAD /abc?q=1 HTTP/1.1");
            for line in input {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            client
                .write_all(b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        let agent = ureq::AgentBuilder::new()
            .try_proxy_from_env(false)
            .redirects(0)
            .timeout(Duration::from_secs(3))
            .build();
        assert_eq!(
            check_link(&agent, &format!("http://{address}/abc?q=1")),
            "HTTP 302"
        );
        worker.join().unwrap();
    }
    #[test]
    fn exclude_local_targets_even_when_mapped() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "192.168.0.2",
            "::1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "169.254.169.254",
        ] {
            assert!(!external(ip.parse().unwrap()));
        }
        assert!(external("1.1.1.1".parse().unwrap()));
    }
}
