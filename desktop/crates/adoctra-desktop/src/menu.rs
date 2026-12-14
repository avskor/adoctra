//! Window-level commands shared by the desktop and in-window menus.
use crate::appearance;
use crate::document::{Block, Format, Resource, Table};
use crate::i18n::{Label, tr};
use crate::recent::{History, Kind};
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
    Git(crate::tabs::git::Command),
    Quit,
    Export,
    Undo(bool),
    Copy { cut: bool },
    Paste,
    PasteImage,
    SelectAll,
    Complete,
    Inline(Format),
    Reformat { selection: bool },
    ApplyBlock(Block),
    Formula,
    EditTable(Table),
    Pick(Resource),
    Submenu(&'static [Entry]),
    Find,
    FindReplace,
    ReopenTab,
    CloseOthers,
    CloseRight,
    Travel(bool),
    Definition,
    References,
    RenameAnchor,
    ProjectSearch,
    ProjectReplace,
    Quick(&'static str),
    Outline,
    BookOutline,
    Preview(crate::tabs::windows::Mode),
    Diagrams,
    Style(bool),
    Preferences,
    Recent(Kind),
    ClearRecent(Kind),
    OpenFolder,
    ProjectSettings,
    ProjectReport,
    CreateProjectFile,
    CloseFolder,
    Files,
    Problems(crate::problems::Problems),
    Numbers,
    Whitespace,
    Lines(crate::document::Lines),
    Bookmark(crate::document::Bookmark),
    Zoom(i8),
    Cycle(bool),
}

use Action::*;
type Entry = (Label, &'static str, Option<Action>);
type Group = (Label, &'static [Entry]);
const LINE: Entry = (Label("", ""), "", None);
const FILE: Group = (
    Label("Файл", "File"),
    &[
        (Label("Создать", "New"), "Ctrl+N", Some(File(Command::New))),
        (
            Label("Открыть…", "Open…"),
            "Ctrl+O",
            Some(File(Command::Open)),
        ),
        (
            Label("Открыть папку…", "Open folder…"),
            "Ctrl+Shift+O",
            Some(OpenFolder),
        ),
        (
            Label("Недавние документы", "Recent documents"),
            "",
            Some(Recent(Kind::Document)),
        ),
        (
            Label("Недавние проекты", "Recent projects"),
            "",
            Some(Recent(Kind::Project)),
        ),
        (
            Label("Создать файл проекта…", "Create project file…"),
            "",
            Some(CreateProjectFile),
        ),
        (
            Label("Настройки проекта…", "Project settings…"),
            "",
            Some(ProjectSettings),
        ),
        (
            Label("Анализ проекта…", "Project analysis…"),
            "",
            Some(ProjectReport),
        ),
        (
            Label("Закрыть папку", "Close folder"),
            "",
            Some(CloseFolder),
        ),
        LINE,
        (
            Label("Сохранить", "Save"),
            "Ctrl+S",
            Some(File(Command::Save)),
        ),
        (
            Label("Сохранить как…", "Save as…"),
            "Ctrl+Shift+S",
            Some(File(Command::SaveAs)),
        ),
        (
            Label("Сохранить в UTF-8…", "Save as UTF-8…"),
            "",
            Some(File(Command::SaveUtf8)),
        ),
        LINE,
        (Label("Экспорт…", "Export…"), "", Some(Export)),
        LINE,
        (
            Label("Закрыть вкладку", "Close tab"),
            "Ctrl+W",
            Some(File(Command::Close)),
        ),
        (Label("Выход", "Quit"), "Ctrl+Q", Some(Quit)),
    ],
);
const EDIT: Group = (
    Label("Правка", "Edit"),
    &[
        (Label("Отменить", "Undo"), "Ctrl+Z", Some(Undo(false))),
        (Label("Повторить", "Redo"), "Ctrl+Shift+Z", Some(Undo(true))),
        LINE,
        (
            Label("Переместить строки вверх", "Move lines up"),
            "Ctrl+Shift+↑",
            Some(Lines(crate::document::Lines::Up)),
        ),
        (
            Label("Переместить строки вниз", "Move lines down"),
            "Ctrl+Shift+↓",
            Some(Lines(crate::document::Lines::Down)),
        ),
        (
            Label("Дублировать строки", "Duplicate lines"),
            "Ctrl+D",
            Some(Lines(crate::document::Lines::Duplicate)),
        ),
        (
            Label("Переключить комментарий", "Toggle line comment"),
            "Ctrl+/",
            Some(Lines(crate::document::Lines::Comment)),
        ),
        LINE,
        (
            Label("Поставить или снять закладку", "Toggle bookmark"),
            "Ctrl+F6",
            Some(Bookmark(crate::document::Bookmark::Toggle)),
        ),
        (
            Label("Следующая закладка", "Next bookmark"),
            "F6",
            Some(Bookmark(crate::document::Bookmark::Next)),
        ),
        (
            Label("Предыдущая закладка", "Previous bookmark"),
            "Shift+F6",
            Some(Bookmark(crate::document::Bookmark::Previous)),
        ),
        (
            Label("Снять все закладки", "Clear bookmarks"),
            "",
            Some(Bookmark(crate::document::Bookmark::Clear)),
        ),
        LINE,
        (Label("Вырезать", "Cut"), "Ctrl+X", Some(Copy { cut: true })),
        (
            Label("Копировать", "Copy"),
            "Ctrl+C",
            Some(Copy { cut: false }),
        ),
        (Label("Вставить", "Paste"), "Ctrl+V", Some(Paste)),
        (
            Label(
                "Вставить изображение из буфера",
                "Paste image from clipboard",
            ),
            "",
            Some(PasteImage),
        ),
        (
            Label("Выделить всё", "Select all"),
            "Ctrl+A",
            Some(SelectAll),
        ),
        LINE,
        (
            Label("Автодополнение", "Autocomplete"),
            "Ctrl+Space",
            Some(Complete),
        ),
        (
            Label("Быстрый переход…", "Quick open…"),
            "Ctrl+P",
            Some(Quick("")),
        ),
        (
            Label("К строке…", "Go to line…"),
            "Ctrl+G",
            Some(Quick(":")),
        ),
        (
            Label("К заголовку…", "Go to heading…"),
            "",
            Some(Quick("@")),
        ),
        (
            Label("К определению якоря", "Go to anchor definition"),
            "F12",
            Some(Definition),
        ),
        (
            Label("Найти ссылки на якорь", "Find anchor references"),
            "Shift+F12",
            Some(References),
        ),
        (
            Label("Переименовать якорь…", "Rename anchor…"),
            "F2",
            Some(RenameAnchor),
        ),
        (Label("Найти…", "Find…"), "Ctrl+F", Some(Find)),
        (
            Label("Найти в проекте…", "Find in project…"),
            "Ctrl+Shift+F",
            Some(ProjectSearch),
        ),
        (
            Label("Заменить в проекте…", "Replace in project…"),
            "Ctrl+Shift+H",
            Some(ProjectReplace),
        ),
        (
            Label("Найти и заменить…", "Find and replace…"),
            "Ctrl+H",
            Some(FindReplace),
        ),
    ],
);
const FORMAT: Group = (
    Label("Формат", "Format"),
    &[
        (
            Label("Выровнять таблицу", "Align table"),
            "",
            Some(EditTable(Table::Align)),
        ),
        (
            Label("Операции с таблицей", "Table operations"),
            "",
            Some(Submenu(&[
                (
                    Label("Сортировать по возрастанию", "Sort ascending"),
                    "",
                    Some(EditTable(Table::SortAscending)),
                ),
                (
                    Label("Сортировать по убыванию", "Sort descending"),
                    "",
                    Some(EditTable(Table::SortDescending)),
                ),
                LINE,
                (
                    Label("Переместить строку вверх", "Move row up"),
                    "",
                    Some(EditTable(Table::RowUp)),
                ),
                (
                    Label("Переместить строку вниз", "Move row down"),
                    "",
                    Some(EditTable(Table::RowDown)),
                ),
                (
                    Label("Переместить столбец влево", "Move column left"),
                    "",
                    Some(EditTable(Table::ColumnLeft)),
                ),
                (
                    Label("Переместить столбец вправо", "Move column right"),
                    "",
                    Some(EditTable(Table::ColumnRight)),
                ),
                LINE,
                (
                    Label("Копировать для Excel", "Copy for Excel"),
                    "",
                    Some(EditTable(Table::CopyTsv)),
                ),
                (
                    Label("Экспорт таблицы в CSV…", "Export table to CSV…"),
                    "",
                    Some(EditTable(Table::ExportCsv)),
                ),
            ])),
        ),
        (
            Label("Форматировать документ", "Format document"),
            "Ctrl+Shift+I",
            Some(Reformat { selection: false }),
        ),
        (
            Label("Форматировать выделение", "Format selection"),
            "Ctrl+Shift+K",
            Some(Reformat { selection: true }),
        ),
        (
            Label("Полужирный", "Bold"),
            "Ctrl+B",
            Some(Inline(Format::Bold)),
        ),
        (
            Label("Курсив", "Italic"),
            "Ctrl+I",
            Some(Inline(Format::Italic)),
        ),
        (
            Label("Моноширинный", "Monospace"),
            "Ctrl+E",
            Some(Inline(Format::Code)),
        ),
        (
            Label("Подчёркнутый", "Underline"),
            "Ctrl+U",
            Some(Inline(Format::Underline)),
        ),
        (
            Label("Зачёркнутый", "Strikethrough"),
            "Ctrl+Shift+X",
            Some(Inline(Format::Strike)),
        ),
        LINE,
        (
            Label("Выделение цветом", "Highlight"),
            "#",
            Some(Inline(Format::Highlight)),
        ),
        (
            Label("Верхний индекс", "Superscript"),
            "^",
            Some(Inline(Format::Superscript)),
        ),
        (
            Label("Нижний индекс", "Subscript"),
            "~",
            Some(Inline(Format::Subscript)),
        ),
        (
            Label("Текст без форматирования", "Unformatted text"),
            "+",
            Some(Inline(Format::Passthrough)),
        ),
        (
            Label("Вставить ссылку", "Insert link"),
            "Ctrl+K",
            Some(Inline(Format::Link)),
        ),
        LINE,
        (
            Label("Заголовок", "Heading"),
            "",
            Some(Submenu(&[
                (
                    Label("Название документа", "Document title"),
                    "=",
                    Some(ApplyBlock(Block::Heading(0))),
                ),
                (
                    Label("Заголовок 1", "Heading 1"),
                    "==",
                    Some(ApplyBlock(Block::Heading(1))),
                ),
                (
                    Label("Заголовок 2", "Heading 2"),
                    "===",
                    Some(ApplyBlock(Block::Heading(2))),
                ),
                (
                    Label("Заголовок 3", "Heading 3"),
                    "====",
                    Some(ApplyBlock(Block::Heading(3))),
                ),
                (
                    Label("Заголовок 4", "Heading 4"),
                    "=====",
                    Some(ApplyBlock(Block::Heading(4))),
                ),
                (
                    Label("Заголовок 5", "Heading 5"),
                    "======",
                    Some(ApplyBlock(Block::Heading(5))),
                ),
            ])),
        ),
        (
            Label("Список", "List"),
            "",
            Some(Submenu(&[
                (
                    Label("Маркированный", "Bulleted list"),
                    "*",
                    Some(ApplyBlock(Block::Bullets)),
                ),
                (
                    Label("Нумерованный", "Numbered list"),
                    ".",
                    Some(ApplyBlock(Block::Ordered)),
                ),
                (
                    Label("Список определений", "Description list"),
                    "::",
                    Some(ApplyBlock(Block::Definition)),
                ),
                (
                    Label("Список задач", "Task list"),
                    "* [ ]",
                    Some(ApplyBlock(Block::Tasks)),
                ),
            ])),
        ),
        (
            Label("Блок", "Block"),
            "",
            Some(Submenu(&[
                (
                    Label("Исходный код", "Source code"),
                    "",
                    Some(ApplyBlock(Block::Source)),
                ),
                (Label("Цитата", "Quote"), "", Some(ApplyBlock(Block::Quote))),
                (Label("Совет", "Tip"), "TIP", Some(ApplyBlock(Block::Tip))),
                (
                    Label("Важно", "Important"),
                    "IMPORTANT",
                    Some(ApplyBlock(Block::Important)),
                ),
                (
                    Label("Осторожно", "Caution"),
                    "CAUTION",
                    Some(ApplyBlock(Block::Caution)),
                ),
                (
                    Label("Примечание", "Note"),
                    "NOTE",
                    Some(ApplyBlock(Block::Note)),
                ),
                (
                    Label("Предупреждение", "Warning"),
                    "WARNING",
                    Some(ApplyBlock(Block::Warning)),
                ),
            ])),
        ),
        (
            Label("Другие блоки", "More blocks"),
            "",
            Some(Submenu(&[
                (
                    Label("Листинг", "Listing"),
                    "----",
                    Some(ApplyBlock(Block::Listing)),
                ),
                (
                    Label("Литеральный блок", "Literal block"),
                    "....",
                    Some(ApplyBlock(Block::Literal)),
                ),
                (
                    Label("Стихи", "Verse"),
                    "____",
                    Some(ApplyBlock(Block::Verse)),
                ),
                (
                    Label("Пример", "Example"),
                    "====",
                    Some(ApplyBlock(Block::Example)),
                ),
                (
                    Label("Врезка", "Sidebar"),
                    "****",
                    Some(ApplyBlock(Block::Sidebar)),
                ),
                (
                    Label("Открытый блок", "Open block"),
                    "--",
                    Some(ApplyBlock(Block::Open)),
                ),
                (
                    Label("Сворачиваемый блок", "Collapsible block"),
                    "▸",
                    Some(ApplyBlock(Block::Collapsible)),
                ),
                (
                    Label("HTML как есть", "Raw HTML"),
                    "++++",
                    Some(ApplyBlock(Block::Pass)),
                ),
            ])),
        ),
    ],
);
const INSERT: Group = (
    Label("Вставка", "Insert"),
    &[
        (
            Label("Изображение…", "Image…"),
            "",
            Some(Pick(Resource::Image)),
        ),
        (
            Label("Включить файл…", "Include file…"),
            "",
            Some(Pick(Resource::Include)),
        ),
        (
            Label("Перекрёстная ссылка", "Cross-reference"),
            "",
            Some(Inline(Format::Xref)),
        ),
        (
            Label("Сноска", "Footnote"),
            "",
            Some(Inline(Format::Footnote)),
        ),
        (
            Label("В строке", "Inline"),
            "",
            Some(Submenu(&[
                (
                    Label("Изображение в строке", "Inline image"),
                    "image:",
                    Some(Inline(Format::Image)),
                ),
                (
                    Label("Сочетание клавиш", "Keyboard shortcut"),
                    "kbd",
                    Some(Inline(Format::Keyboard)),
                ),
                (
                    Label("Кнопка", "Button"),
                    "btn",
                    Some(Inline(Format::Button)),
                ),
                (
                    Label("Путь в меню", "Menu path"),
                    "menu",
                    Some(Inline(Format::Menu)),
                ),
                (
                    Label("Разрыв строки", "Line break"),
                    "+ ↵",
                    Some(Inline(Format::LineBreak)),
                ),
            ])),
        ),
        (
            Label("Элементы документа", "Document elements"),
            "",
            Some(Submenu(&[
                (
                    Label("Видео", "Video"),
                    "video::",
                    Some(ApplyBlock(Block::Video)),
                ),
                (
                    Label("Оглавление", "Table of contents"),
                    "toc::",
                    Some(ApplyBlock(Block::Toc)),
                ),
                (
                    Label("Атрибут документа", "Document attribute"),
                    ": :",
                    Some(ApplyBlock(Block::AttributeEntry)),
                ),
                (
                    Label("Комментарий", "Comment"),
                    "//",
                    Some(ApplyBlock(Block::Comment)),
                ),
                (
                    Label("Горизонтальная линия", "Horizontal rule"),
                    "'''",
                    Some(ApplyBlock(Block::Rule)),
                ),
                (
                    Label("Разрыв страницы", "Page break"),
                    "<<<",
                    Some(ApplyBlock(Block::PageBreak)),
                ),
            ])),
        ),
        (
            Label("Ссылка на атрибут", "Attribute reference"),
            "",
            Some(Inline(Format::Attribute)),
        ),
        LINE,
        (Label("Формула…", "Formula…"), "", Some(Formula)),
        (Label("Таблица…", "Table…"), "", Some(EditTable(Table::New))),
        (
            Label(
                "Вставить как таблицу (Excel, CSV)",
                "Paste as table (Excel, CSV)",
            ),
            "",
            Some(EditTable(Table::Paste)),
        ),
        LINE,
        (
            Label("Добавить строку ниже", "Add row below"),
            "Ctrl+Enter",
            Some(EditTable(Table::AddRow)),
        ),
        (
            Label("Добавить столбец справа", "Add column to the right"),
            "",
            Some(EditTable(Table::AddColumn)),
        ),
        LINE,
        (
            Label("Удалить строку", "Delete row"),
            "",
            Some(EditTable(Table::RemoveRow)),
        ),
        (
            Label("Удалить столбец", "Delete column"),
            "",
            Some(EditTable(Table::RemoveColumn)),
        ),
    ],
);

// The slash palette exposes the same labels as the Format and Insert menus.
pub(crate) fn format_commands() -> impl Iterator<Item = (Label, Input)> {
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

const PROJECT: Entry = (
    Label("Файлы проекта", "Project files"),
    "Ctrl+Shift+E",
    Some(Files),
);
const OUTLINE: Entry = (
    Label("Структура документа", "Document outline"),
    "Ctrl+Shift+B",
    Some(Outline),
);
const BOOK_OUTLINE: Entry = (
    Label("Оглавление книги", "Book outline"),
    "",
    Some(BookOutline),
);
const PANEL: Entry = (
    Label("Проблемы", "Problems"),
    "Ctrl+Shift+M",
    Some(Problems(crate::problems::Problems::Toggle)),
);
const NEXT: Entry = (
    Label("Следующая проблема", "Next problem"),
    "F8",
    Some(Problems(crate::problems::Problems::Next(false))),
);
const PREVIOUS: Entry = (
    Label("Предыдущая проблема", "Previous problem"),
    "Shift+F8",
    Some(Problems(crate::problems::Problems::Next(true))),
);
const VIEW: Group = (
    Label("Вид", "View"),
    &[
        (
            Label("Только редактор", "Editor only"),
            "Ctrl+1",
            Some(Preview(crate::tabs::windows::Mode::Editor)),
        ),
        (
            Label("Редактор и превью", "Side by side"),
            "Ctrl+2",
            Some(Preview(crate::tabs::windows::Mode::Split)),
        ),
        (
            Label("Превью в отдельном окне", "Separate preview window"),
            "Ctrl+3",
            Some(Preview(crate::tabs::windows::Mode::Separate)),
        ),
        LINE,
        PROJECT,
        OUTLINE,
        BOOK_OUTLINE,
        PANEL,
        (
            Label("Следующая опечатка", "Next spelling issue"),
            "F7",
            Some(Problems(crate::problems::Problems::Typo(false))),
        ),
        (
            Label("Предыдущая опечатка", "Previous spelling issue"),
            "Shift+F7",
            Some(Problems(crate::problems::Problems::Typo(true))),
        ),
        NEXT,
        PREVIOUS,
        (
            Label("Диаграммы в превью…", "Diagrams in preview…"),
            "",
            Some(Diagrams),
        ),
        (
            Label("Выбрать CSS для превью…", "Choose preview CSS…"),
            "",
            Some(Style(true)),
        ),
        (
            Label("Сбросить выбранный CSS", "Clear preview CSS"),
            "",
            Some(Style(false)),
        ),
        (
            Label("Номера строк", "Line numbers"),
            "Ctrl+L",
            Some(Numbers),
        ),
        (
            Label("Непечатаемые символы", "Toggle whitespace"),
            "Ctrl+Shift+L",
            Some(Whitespace),
        ),
        LINE,
        (Label("Увеличить", "Zoom in"), "Ctrl++", Some(Zoom(1))),
        (Label("Уменьшить", "Zoom out"), "Ctrl+-", Some(Zoom(-1))),
        (
            Label("Исходный масштаб", "Reset zoom"),
            "Ctrl+0",
            Some(Zoom(0)),
        ),
        LINE,
        (
            Label("Настройки редактора…", "Editor settings…"),
            "",
            Some(Preferences),
        ),
    ],
);
const TABS: Group = (
    Label("Вкладки", "Tabs"),
    &[
        (Label("Назад", "Back"), "Alt+←", Some(Travel(true))),
        (Label("Вперёд", "Forward"), "Alt+→", Some(Travel(false))),
        LINE,
        (
            Label("Следующая вкладка", "Next tab"),
            "Ctrl+Tab",
            Some(Cycle(false)),
        ),
        (
            Label("Предыдущая вкладка", "Previous tab"),
            "Ctrl+Shift+Tab",
            Some(Cycle(true)),
        ),
        LINE,
        (
            Label("Восстановить вкладку", "Reopen closed tab"),
            "Ctrl+Shift+T",
            Some(ReopenTab),
        ),
        (
            Label("Закрыть остальные", "Close other tabs"),
            "",
            Some(CloseOthers),
        ),
        (
            Label("Закрыть справа", "Close tabs to the right"),
            "",
            Some(CloseRight),
        ),
    ],
);

use crate::tabs::git::Command as G;
const GIT: Group = (
    Label("Git", "Git"),
    &[
        (Label("Изменения", "Changes"), "", Some(Git(G::Files))),
        (
            Label("История файла", "File history"),
            "",
            Some(Git(G::History)),
        ),
        LINE,
        (
            Label("Сравнить с HEAD", "Compare with HEAD"),
            "",
            Some(Git(G::Compare(adoctra_git::Base::Head))),
        ),
        (
            Label("Сравнить с индексом", "Compare with index"),
            "",
            Some(Git(G::Compare(adoctra_git::Base::Index))),
        ),
        (
            Label("Сравнить с диском", "Compare with disk"),
            "",
            Some(File(Command::Compare)),
        ),
        LINE,
        (
            Label("Следующее изменение", "Next change"),
            "Alt+↓",
            Some(Git(G::Next(false))),
        ),
        (
            Label("Предыдущее изменение", "Previous change"),
            "Alt+↑",
            Some(Git(G::Next(true))),
        ),
        (
            Label("Обновить статусы", "Refresh status"),
            "",
            Some(Git(G::Refresh)),
        ),
    ],
);
fn groups(document: bool) -> &'static [Group] {
    if document {
        &[FILE, EDIT, INSERT, FORMAT, VIEW, TABS, GIT]
    } else {
        &[
            FILE,
            (
                Label("Вид", "View"),
                &[PROJECT, OUTLINE, BOOK_OUTLINE, PANEL, NEXT, PREVIOUS],
            ),
            TABS,
        ]
    }
}

pub(crate) fn item_style(theme: &iced::Theme, status: button::Status) -> button::Style {
    let mut style = button::text(theme, status);
    if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        style.background = Some(
            appearance::choose(iced::Color::from_rgb8(221, 232, 248), appearance::HOVER).into(),
        );
    }
    style
}

fn recent_menu(history: &History, kind: Kind) -> Menu<'static, Event, iced::Theme, iced::Renderer> {
    let mut items = Vec::new();
    for (label, event) in history.items(kind) {
        if matches!(event, Some(Event::Menu(ClearRecent(_)))) {
            items.push(Item::new(container(rule::horizontal(1)).padding([4, 8])));
        }
        let label = if label.chars().count() > 49 {
            let tail: String = label.chars().rev().take(23).collect();
            format!(
                "{}…{}",
                label.chars().take(25).collect::<String>(),
                tail.chars().rev().collect::<String>()
            )
        } else {
            label
        };
        items.push(Item::new(
            button(text(label).size(14))
                .padding([6, 12])
                .width(Length::Fill)
                .style(item_style)
                .on_press_maybe(event),
        ));
    }
    Menu::new(items).width(416).padding(4)
}

fn popup(
    app: &App,
    history: &History,
    entries: &'static [Entry],
) -> Menu<'static, Event, iced::Theme, iced::Renderer> {
    let items = entries
        .iter()
        .map(|&(label, keys, action)| {
            let Some(action) = action else {
                return Item::new(container(rule::horizontal(1)).padding([4, 8]));
            };
            let submenu = match action {
                Submenu(children) => Some(popup(app, history, children)),
                Recent(kind) => Some(recent_menu(history, kind)),
                _ => None,
            };
            if let Some(submenu) = submenu {
                return Item::with_menu(
                    container(row![
                        text(label.get()).size(14).width(Length::Fill),
                        text("›").size(14)
                    ])
                    .padding([6, 12])
                    .width(Length::Fill),
                    submenu,
                );
            }
            let label =
                if matches!(action, Numbers) && app.document.as_ref().is_some_and(|d| d.numbers) {
                    tr("Скрыть номера строк", "Hide line numbers")
                } else {
                    label.get()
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
                        text(keys).size(13).color(appearance::choose(
                            iced::Color::from_rgb8(78, 90, 110),
                            appearance::MUTED
                        )),
                    ]
                    .align_y(iced::Alignment::Center),
                )
                .padding([6, 12])
                .width(Length::Fill)
                .style(item_style)
                .on_press(Event::Menu(action)),
            )
        })
        .collect();
    Menu::new(items).width(302).padding(4)
}

pub fn bar(app: &App, history: &History) -> Element<'static, Event> {
    let roots = groups(app.document.is_some())
        .iter()
        .map(|&(name, entries)| {
            Item::with_menu(
                container(text(name.get()).size(14))
                    .padding([0, 10])
                    .center_y(HEIGHT),
                popup(app, history, entries),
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
        Style(pick) => {
            app.preview_css = if pick {
                let mut picker = rfd::FileDialog::new().add_filter("CSS", &["css"]);
                if let Some(parent) = app.file.path.as_deref().and_then(std::path::Path::parent) {
                    picker = picker.set_directory(parent);
                }
                let Some(path) = picker.pick_file() else {
                    return Task::none();
                };
                Some(path)
            } else {
                None
            };
            return app.refresh_preview(true);
        }
        Diagrams => return app.diagram_settings(crate::diagrams::Action::Open),
        Undo(redo) => Input::Undo(redo),
        SelectAll => Input::All,
        Complete => Input::Complete,
        Reformat { selection } => Input::Reformat { selection },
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
        EditTable(Table::Paste) => {
            return iced::clipboard::read()
                .map(|s| Message::Document(Input::TablePaste(s.unwrap_or_default(), true)));
        }
        EditTable(op) => Input::Table(op),
        ReopenTab | CloseOthers | CloseRight | Travel(_) => return Task::none(),
        Submenu(_) | Recent(_) | ClearRecent(_) | Quick(_) | ProjectSearch | ProjectReplace
        | Definition | References | RenameAnchor => {
            return Task::none();
        }
        Action::Find => Input::Find(crate::Find::Open),
        FindReplace => Input::Find(crate::Find::OpenReplacement),
        Numbers => Input::Numbers,
        Whitespace => Input::Whitespace,
        Bookmark(op) => Input::Bookmark(op),
        Lines(op) => Input::Lines(op),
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
        Paste => return iced::clipboard::read().map(|s| Message::Document(Input::paste(s))),
        PasteImage => Input::PasteImage,
        Preview(_) | Git(_) | File(_) | Quit | Export | Preferences | Cycle(_) | Outline
        | BookOutline | OpenFolder | ProjectReport | ProjectSettings | CreateProjectFile
        | CloseFolder | Files | Problems(_) => {
            unreachable!("window command")
        }
    };
    app.update(Message::Document(input))
}
