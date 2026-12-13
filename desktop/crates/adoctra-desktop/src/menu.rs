//! Window-level commands shared by the desktop and in-window menus.
use crate::document::{Block, Format, Resource, Table};
use crate::{App, Input, Message, files::Command, tabs::Event};
use iced::{
    Element, Length, Task,
    widget::{button, container, row, rule, text},
};
use iced_aw::menu::{Item, Menu, MenuBar};

#[cfg(target_os = "linux")]
pub mod linux;

pub const HEIGHT: f32 = 30.;

#[derive(Clone, Copy, Debug)]
pub enum Action {
    File(Command),
    Quit,
    Export,
    Undo(bool),
    Copy { cut: bool },
    Paste,
    SelectAll,
    Complete,
    Inline(Format),
    ApplyBlock(Block),
    Formula,
    EditTable(Table),
    Pick(Resource),
    Submenu(&'static [Entry]),
    Find,
    Outline,
    Diagrams,
    Preferences,
    OpenFolder,
    CloseFolder,
    Files,
    Problems(crate::problems::Problems),
    Numbers,
    Zoom(i8),
    Cycle(bool),
}

use Action::*;
type Entry = (&'static str, &'static str, Option<Action>);
type Group = (&'static str, &'static [Entry]);
const LINE: Entry = ("", "", None);
const FILE: Group = (
    "Файл",
    &[
        ("Создать", "Ctrl+N", Some(File(Command::New))),
        ("Открыть…", "Ctrl+O", Some(File(Command::Open))),
        ("Открыть папку…", "Ctrl+Shift+O", Some(OpenFolder)),
        ("Закрыть папку", "", Some(CloseFolder)),
        LINE,
        ("Сохранить", "Ctrl+S", Some(File(Command::Save))),
        (
            "Сохранить как…",
            "Ctrl+Shift+S",
            Some(File(Command::SaveAs)),
        ),
        ("Сохранить в UTF-8…", "", Some(File(Command::SaveUtf8))),
        LINE,
        ("Экспорт…", "", Some(Export)),
        LINE,
        ("Закрыть вкладку", "Ctrl+W", Some(File(Command::Close))),
        ("Выход", "Ctrl+Q", Some(Quit)),
    ],
);
const EDIT: Group = (
    "Правка",
    &[
        ("Отменить", "Ctrl+Z", Some(Undo(false))),
        ("Повторить", "Ctrl+Shift+Z", Some(Undo(true))),
        LINE,
        ("Вырезать", "Ctrl+X", Some(Copy { cut: true })),
        ("Копировать", "Ctrl+C", Some(Copy { cut: false })),
        ("Вставить", "Ctrl+V", Some(Paste)),
        ("Выделить всё", "Ctrl+A", Some(SelectAll)),
        LINE,
        ("Автодополнение", "Ctrl+Space", Some(Complete)),
        ("Найти и заменить…", "Ctrl+F", Some(Find)),
    ],
);
const FORMAT: Group = (
    "Формат",
    &[
        ("Полужирный", "Ctrl+B", Some(Inline(Format::Bold))),
        ("Курсив", "Ctrl+I", Some(Inline(Format::Italic))),
        ("Моноширинный", "Ctrl+E", Some(Inline(Format::Code))),
        ("Подчёркнутый", "Ctrl+U", Some(Inline(Format::Underline))),
        ("Зачёркнутый", "Ctrl+Shift+X", Some(Inline(Format::Strike))),
        LINE,
        ("Выделение цветом", "#", Some(Inline(Format::Highlight))),
        ("Верхний индекс", "^", Some(Inline(Format::Superscript))),
        ("Нижний индекс", "~", Some(Inline(Format::Subscript))),
        (
            "Текст без форматирования",
            "+",
            Some(Inline(Format::Passthrough)),
        ),
        ("Вставить ссылку", "Ctrl+K", Some(Inline(Format::Link))),
        LINE,
        (
            "Заголовок",
            "",
            Some(Submenu(&[
                (
                    "Название документа",
                    "=",
                    Some(ApplyBlock(Block::Heading(0))),
                ),
                ("Заголовок 1", "==", Some(ApplyBlock(Block::Heading(1)))),
                ("Заголовок 2", "===", Some(ApplyBlock(Block::Heading(2)))),
                ("Заголовок 3", "====", Some(ApplyBlock(Block::Heading(3)))),
                ("Заголовок 4", "=====", Some(ApplyBlock(Block::Heading(4)))),
                ("Заголовок 5", "======", Some(ApplyBlock(Block::Heading(5)))),
            ])),
        ),
        (
            "Список",
            "",
            Some(Submenu(&[
                ("Маркированный", "*", Some(ApplyBlock(Block::Bullets))),
                ("Нумерованный", ".", Some(ApplyBlock(Block::Ordered))),
                (
                    "Список определений",
                    "::",
                    Some(ApplyBlock(Block::Definition)),
                ),
                ("Список задач", "* [ ]", Some(ApplyBlock(Block::Tasks))),
            ])),
        ),
        (
            "Блок",
            "",
            Some(Submenu(&[
                ("Исходный код", "", Some(ApplyBlock(Block::Source))),
                ("Цитата", "", Some(ApplyBlock(Block::Quote))),
                ("Совет", "TIP", Some(ApplyBlock(Block::Tip))),
                ("Важно", "IMPORTANT", Some(ApplyBlock(Block::Important))),
                ("Осторожно", "CAUTION", Some(ApplyBlock(Block::Caution))),
                ("Примечание", "NOTE", Some(ApplyBlock(Block::Note))),
                (
                    "Предупреждение",
                    "WARNING",
                    Some(ApplyBlock(Block::Warning)),
                ),
            ])),
        ),
        (
            "Другие блоки",
            "",
            Some(Submenu(&[
                ("Листинг", "----", Some(ApplyBlock(Block::Listing))),
                ("Литеральный блок", "....", Some(ApplyBlock(Block::Literal))),
                ("Стихи", "____", Some(ApplyBlock(Block::Verse))),
                ("Пример", "====", Some(ApplyBlock(Block::Example))),
                ("Врезка", "****", Some(ApplyBlock(Block::Sidebar))),
                ("Открытый блок", "--", Some(ApplyBlock(Block::Open))),
                (
                    "Сворачиваемый блок",
                    "▸",
                    Some(ApplyBlock(Block::Collapsible)),
                ),
                ("HTML как есть", "++++", Some(ApplyBlock(Block::Pass))),
            ])),
        ),
    ],
);
const INSERT: Group = (
    "Вставка",
    &[
        ("Изображение…", "", Some(Pick(Resource::Image))),
        ("Включить файл…", "", Some(Pick(Resource::Include))),
        ("Перекрёстная ссылка", "", Some(Inline(Format::Xref))),
        ("Сноска", "", Some(Inline(Format::Footnote))),
        (
            "В строке",
            "",
            Some(Submenu(&[
                (
                    "Изображение в строке",
                    "image:",
                    Some(Inline(Format::Image)),
                ),
                ("Сочетание клавиш", "kbd", Some(Inline(Format::Keyboard))),
                ("Кнопка", "btn", Some(Inline(Format::Button))),
                ("Путь в меню", "menu", Some(Inline(Format::Menu))),
                ("Разрыв строки", "+ ↵", Some(Inline(Format::LineBreak))),
            ])),
        ),
        (
            "Элементы документа",
            "",
            Some(Submenu(&[
                ("Видео", "video::", Some(ApplyBlock(Block::Video))),
                ("Оглавление", "toc::", Some(ApplyBlock(Block::Toc))),
                (
                    "Атрибут документа",
                    ": :",
                    Some(ApplyBlock(Block::AttributeEntry)),
                ),
                ("Комментарий", "//", Some(ApplyBlock(Block::Comment))),
                ("Горизонтальная линия", "'''", Some(ApplyBlock(Block::Rule))),
                ("Разрыв страницы", "<<<", Some(ApplyBlock(Block::PageBreak))),
            ])),
        ),
        ("Ссылка на атрибут", "", Some(Inline(Format::Attribute))),
        LINE,
        ("Формула…", "", Some(Formula)),
        ("Таблица…", "", Some(EditTable(Table::New))),
        LINE,
        ("Добавить строку ниже", "", Some(EditTable(Table::AddRow))),
        (
            "Добавить столбец справа",
            "",
            Some(EditTable(Table::AddColumn)),
        ),
        LINE,
        ("Удалить строку", "", Some(EditTable(Table::RemoveRow))),
        ("Удалить столбец", "", Some(EditTable(Table::RemoveColumn))),
    ],
);

// The slash palette exposes the same labels as the Format and Insert menus.
pub(crate) fn format_commands() -> impl Iterator<Item = (&'static str, Input)> {
    FORMAT
        .1
        .iter()
        .chain(INSERT.1)
        .flat_map(|entry| match entry.2 {
            Some(Submenu(children)) => children,
            _ => std::slice::from_ref(entry),
        })
        .filter_map(|&(label, _, action)| {
            Some((
                label,
                match action? {
                    Pick(kind) => Input::Resource(kind, None),
                    Formula => Input::Formula,
                    EditTable(Table::New) => Input::Table(Table::New),
                    Inline(cmd) => Input::Format(cmd),
                    ApplyBlock(cmd) => Input::Block(cmd),
                    _ => return None,
                },
            ))
        })
}

const PROJECT: Entry = ("Файлы проекта", "Ctrl+Shift+E", Some(Files));
const OUTLINE: Entry = ("Структура документа", "Ctrl+Shift+B", Some(Outline));
const PANEL: Entry = (
    "Проблемы",
    "Ctrl+Shift+M",
    Some(Problems(crate::problems::Problems::Toggle)),
);
const NEXT: Entry = (
    "Следующая проблема",
    "F8",
    Some(Problems(crate::problems::Problems::Next(false))),
);
const PREVIOUS: Entry = (
    "Предыдущая проблема",
    "Shift+F8",
    Some(Problems(crate::problems::Problems::Next(true))),
);
const VIEW: Group = (
    "Вид",
    &[
        PROJECT,
        OUTLINE,
        PANEL,
        NEXT,
        PREVIOUS,
        ("Диаграммы в превью…", "", Some(Diagrams)),
        ("Номера строк", "Ctrl+L", Some(Numbers)),
        LINE,
        ("Увеличить", "Ctrl++", Some(Zoom(1))),
        ("Уменьшить", "Ctrl+-", Some(Zoom(-1))),
        ("Исходный масштаб", "Ctrl+0", Some(Zoom(0))),
        LINE,
        ("Настройки редактора…", "", Some(Preferences)),
    ],
);
const TABS: Group = (
    "Вкладки",
    &[
        ("Следующая вкладка", "Ctrl+Tab", Some(Cycle(false))),
        ("Предыдущая вкладка", "Ctrl+Shift+Tab", Some(Cycle(true))),
    ],
);

fn groups(document: bool) -> &'static [Group] {
    if document {
        &[FILE, EDIT, INSERT, FORMAT, VIEW, TABS]
    } else {
        &[
            FILE,
            ("Вид", &[PROJECT, OUTLINE, PANEL, NEXT, PREVIOUS]),
            TABS,
        ]
    }
}

fn popup(
    app: &App,
    entries: &'static [Entry],
) -> Menu<'static, Event, iced::Theme, iced::Renderer> {
    let items = entries
        .iter()
        .map(|&(label, keys, action)| {
            let Some(action) = action else {
                return Item::new(container(rule::horizontal(1)).padding([4, 8]));
            };
            if let Submenu(children) = action {
                return Item::with_menu(
                    container(row![
                        text(label).size(14).width(Length::Fill),
                        text("›").size(14)
                    ])
                    .padding([6, 12])
                    .width(Length::Fill),
                    popup(app, children),
                );
            }
            let label =
                if matches!(action, Numbers) && app.document.as_ref().is_some_and(|d| d.numbers) {
                    "Скрыть номера строк"
                } else {
                    label
                };
            let keys = if cfg!(target_os = "macos") {
                keys.replace("Ctrl", "⌘")
            } else {
                keys.to_owned()
            };
            Item::new(
                button(
                    row![
                        text(label).size(14).width(Length::Fill),
                        text(keys)
                            .size(13)
                            .color(iced::Color::from_rgb8(78, 90, 110)),
                    ]
                    .align_y(iced::Alignment::Center),
                )
                .padding([6, 12])
                .width(Length::Fill)
                .style(|theme, status| {
                    let mut style = button::text(theme, status);
                    if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                        style.background = Some(iced::Color::from_rgb8(221, 232, 248).into());
                    }
                    style
                })
                .on_press(Event::Menu(action)),
            )
        })
        .collect();
    Menu::new(items).width(302).padding(4)
}

pub fn bar(app: &App) -> Element<'static, Event> {
    let roots = groups(app.document.is_some())
        .iter()
        .map(|&(name, entries)| {
            Item::with_menu(
                container(text(name).size(14))
                    .padding([0, 10])
                    .center_y(HEIGHT),
                popup(app, entries),
            )
        })
        .collect();
    MenuBar::new(roots)
        .width(Length::Fill)
        .height(HEIGHT)
        .close_on_item_click_global(true)
        .close_on_background_click_global(true)
        .draw_path(iced_aw::menu::DrawPath::Backdrop)
        .into()
}

pub fn edit(app: &mut App, action: Action) -> Task<Message> {
    if let Copy { cut } = action
        && let Some(s) = &app.page.selection
    {
        return if cut {
            Task::none()
        } else {
            iced::clipboard::write(s.clone())
        };
    }
    if let Problems(cmd) = action {
        return app.update(Message::Problems(cmd));
    }
    let Some(doc) = &app.document else {
        return Task::none();
    };
    let input = match action {
        Diagrams => return app.diagram_settings(crate::diagrams::Action::Open),
        Undo(redo) => Input::Undo(redo),
        SelectAll => Input::All,
        Complete => Input::Complete,
        Inline(cmd) => Input::Format(cmd),
        ApplyBlock(cmd) => Input::Block(cmd),
        Pick(kind) => {
            let Some(name) = app
                .file
                .pick_resource(kind, app.analysis.images_dir.as_deref())
            else {
                return Task::none();
            };
            Input::Resource(kind, Some(name))
        }
        Formula => Input::Formula,
        EditTable(op) => Input::Table(op),
        Submenu(_) => return Task::none(),
        Action::Find => Input::Find(crate::Find::Open),
        Numbers => Input::Numbers,
        Zoom(delta) => Input::Zoom(delta),
        Copy { cut } => {
            let range = doc.range();
            if range.is_empty() {
                return Task::none();
            }
            let copy = iced::clipboard::write(app.text[range].to_owned());
            return if cut {
                Task::batch([copy, app.update(Message::Document(Input::Cut))])
            } else {
                copy
            };
        }
        Paste => {
            return iced::clipboard::read()
                .and_then(|s| Task::done(Message::Document(Input::Insert(s))));
        }
        File(_) | Quit | Export | Preferences | Cycle(_) | Outline | OpenFolder | CloseFolder
        | Files | Problems(_) => {
            unreachable!("window command")
        }
    };
    app.update(Message::Document(input))
}
