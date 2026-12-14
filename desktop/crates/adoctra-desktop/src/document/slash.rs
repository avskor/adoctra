//! Filter Format commands on a line containing only /query and whitespace.
use super::{Action, Analysis, Block, Document, Edit, Format, Input, Motion, format::protected};
use crate::appearance;
use crate::{Message, menu};
use iced::{
    Color, Element, Length,
    widget::{button, column, container, mouse_area, pin, row, text},
};

struct Suggestion {
    label: String,
    hint: &'static str,
    input: Input,
}

pub(super) struct Palette {
    context: Context,
    entries: Vec<Suggestion>,
    selected: usize,
}

fn keywords(input: &Input) -> (&'static str, &'static str) {
    match input {
        Input::Resource(super::Resource::Image, _) => {
            ("image::", "image picture img рисунок картинка фото")
        }
        Input::Resource(super::Resource::Include, _) => {
            ("include::", "include file подключить файл включение")
        }
        Input::Formula => (
            "∑",
            "формула latex math asciimath latexmath stem математика",
        ),
        Input::Table(_) => ("|===", "table grid таблица таблицу"),
        Input::Format(cmd) => match cmd {
            Format::Highlight => ("#", "mark подсветка маркер"),
            Format::Superscript => ("^", "sup степень"),
            Format::Subscript => ("~", "sub"),
            Format::Passthrough => ("+", "escape passthrough"),
            Format::Image => ("image:", "inline-image значок"),
            Format::Keyboard => ("kbd", "kbd клавиши"),
            Format::Button => ("btn", "btn"),
            Format::Menu => ("menu", "menu"),
            Format::LineBreak => ("+ ↵", "br перенос"),

            Format::Bold => ("*", "bold strong жирный"),
            Format::Italic => ("_", "italic emphasis"),
            Format::Code => ("`", "monospace inline"),
            Format::Underline => ("U", "underline"),
            Format::Strike => ("S", "strike strikethrough"),
            Format::Xref => ("<< >>", "xref cross reference якорь перекрестная"),
            Format::Footnote => ("footnote", "footnote сноска"),
            Format::Attribute => ("{ }", "attribute attr атрибут"),
            Format::Link => ("https", "link url ссылка"),
        },
        Input::Block(cmd) => match cmd {
            Block::Definition => ("::", "dlist dl definition term термин определение"),
            Block::Tip => ("TIP", "admonition"),
            Block::Important => ("IMPORTANT", "admonition"),
            Block::Caution => ("CAUTION", "admonition"),
            Block::Listing => ("----", "verbatim"),
            Block::Literal => ("....", "literal дословный"),
            Block::Verse => ("____", "poem стихотворение"),
            Block::Example => ("====", "example"),
            Block::Sidebar => ("****", "aside боковая"),
            Block::Open => ("--", "container контейнер"),
            Block::Collapsible => ("▸", "details summary spoiler спойлер скрытый свернуть"),
            Block::Pass => ("++++", "pass html"),
            Block::Video => ("video::", "youtube vimeo"),
            Block::Toc => ("toc::", "toc содержание"),
            Block::AttributeEntry => (": :", "attr-entry переменная"),
            Block::Comment => ("//", "comment"),
            Block::Rule => ("'''", "hr разделитель"),
            Block::PageBreak => ("<<<", "pagebreak страница"),

            Block::Source => ("----", "code source код программа"),
            Block::Quote => ("____", "quote blockquote"),
            Block::Note => ("NOTE", "note заметка admonition"),
            Block::Warning => ("WARNING", "warning внимание admonition"),
            Block::Bullets => ("*", "list bullets unordered ulist список"),
            Block::Ordered => (".", "list ordered numbered olist список"),
            Block::Tasks => ("* [ ]", "checklist tasks todo чеклист"),
            Block::Heading(0) => ("=", "title название"),
            Block::Heading(1) => ("==", "heading section h1 з1"),
            Block::Heading(2) => ("===", "heading section h2 з2"),
            Block::Heading(3) => ("====", "heading section h3 з3"),
            Block::Heading(4) => ("=====", "heading section h4 з4"),
            Block::Heading(_) => ("======", "heading section h5 з5"),
        },
        _ => unreachable!("format command"),
    }
}

// Keep one snapshot per invocation. A parse finishing while the user
// filters or navigates must not move the selected command.
struct Context {
    preferred: Vec<Block>,
    table: bool,
}

impl Context {
    fn at(doc: &Document, text: &str, analysis: &Analysis) -> Self {
        use Block::*;
        let line = doc.line();
        let start = doc.starts[line];
        let before = &text[..start];
        let Some(previous) = before.lines().rev().find(|s| !s.trim().is_empty()) else {
            return Self {
                preferred: vec![Heading(0), Heading(1)],
                table: false,
            };
        };
        let (section, table) = if doc.current {
            let at = analysis.outline.partition_point(|h| h.line < line);
            let section = analysis.outline[..at].last().map_or(0, |h| h.level);
            (section, analysis.tables.iter().any(|r| r.contains(&start)))
        } else {
            // Enter followed immediately by / usually precedes the next parse.
            // Consult only the edited prefix, skipping verbatim examples.
            let mut protected = protected(text, &doc.starts, analysis, false);
            let mut section = 0;
            let mut table = false;
            for (i, s) in before.lines().enumerate() {
                if s.starts_with(['|', '!', ',', ':'])
                    && s.len() >= 4
                    && s[1..].bytes().all(|b| b == b'=')
                    && !protected(i)
                {
                    table = !table;
                } else if !table
                    && let Some(level) = heading(s)
                    && !protected(i)
                {
                    section = level;
                }
            }
            (section, table)
        };
        let mut preferred = Vec::new();
        if previous.len() >= 4 && previous.bytes().all(|c| c == b'-') {
            preferred.extend([Source, Note, Warning]);
        } else if let Some(item) = super::lists::Item::parse(previous) {
            preferred.push(if item.checkbox {
                Tasks
            } else if item.marker.starts_with('.') {
                Ordered
            } else {
                Bullets
            });
            preferred.extend([Bullets, Ordered, Tasks]);
        }
        let current = section.clamp(1, 5);
        let child = section.min(4) + 1;
        if heading(previous).is_some() {
            preferred.extend([
                Heading(child),
                Heading(current),
                Bullets,
                Ordered,
                Source,
                Note,
            ]);
        } else {
            preferred.extend([
                Heading(current),
                Heading(child),
                Bullets,
                Note,
                Ordered,
                Source,
            ]);
        }
        Self { preferred, table }
    }

    fn rank(&self, input: &Input) -> usize {
        if self.table {
            return usize::from(!matches!(input, Input::Format(_)));
        }
        if let Input::Block(cmd) = input {
            return self
                .preferred
                .iter()
                .position(|c| c == cmd)
                .unwrap_or(self.preferred.len());
        }
        self.preferred.len() + 1
    }
}

fn heading(line: &str) -> Option<u8> {
    let n = line.bytes().take_while(|&b| b == b'=').count();
    ((1..=6).contains(&n) && line[n..].starts_with([' ', '\t'])).then(|| (n - 1) as u8)
}

impl Palette {
    fn new(query: &str, context: Context, english: bool, snippets: &[(String, String)]) -> Self {
        let q = query.to_lowercase().replace('ё', "е");
        let mut matches = Vec::new();
        for (index, (name, _)) in snippets.iter().enumerate() {
            let key = name.to_lowercase().replace('ё', "е");
            if key.starts_with(&q) {
                let score = if q.is_empty() {
                    (0, usize::MAX)
                } else if key == q {
                    (0, 0)
                } else {
                    (1, 0)
                };
                matches.push((
                    score,
                    Suggestion {
                        label: name.clone(),
                        hint: if english { "Snippet" } else { "Сниппет" },
                        input: Input::Snippet(index),
                    },
                ));
            }
        }
        for (crate::i18n::Label(label, en), input) in menu::format_commands() {
            let (hint, aliases) = keywords(&input);
            let name = label.to_lowercase().replace('ё', "е");
            let english_name = en.to_lowercase();
            let score = if q.is_empty()
                || name == q
                || english_name == q
                || aliases.split_whitespace().any(|word| word == q)
            {
                0
            } else if name.starts_with(&q) || english_name.starts_with(&q) {
                1
            } else if name
                .split_whitespace()
                .chain(english_name.split_whitespace())
                .chain(aliases.split_whitespace())
                .any(|s| s.starts_with(&q))
            {
                2
            } else if name.contains(&q) || english_name.contains(&q) || aliases.contains(&q) {
                3
            } else {
                continue;
            };
            matches.push((
                (score, context.rank(&input)),
                Suggestion {
                    label: if english { en } else { label }.to_owned(),
                    hint,
                    input,
                },
            ));
        }
        matches.sort_by_key(|(score, _)| *score);
        Self {
            context,
            entries: matches.into_iter().map(|(_, entry)| entry).collect(),
            selected: 0,
        }
    }
}

impl Document {
    pub fn set_template_language(&mut self, english: bool) {
        if self.english_templates != english {
            self.english_templates = english;
            self.slash = None;
            self.completion = None;
        }
    }

    fn query<'a>(&self, text: &'a str) -> Option<&'a str> {
        let line = self.line();
        let pos = self.range();
        let end = self.starts.get(line + 1).map_or(text.len(), |i| i - 1);
        if !pos.is_empty() || !text[pos.end..end].trim().is_empty() {
            return None;
        }
        let query = text[self.starts[line]..pos.end]
            .trim_start_matches([' ', '\t'])
            .strip_prefix('/')?;
        (!query.contains('/') && !query.contains(char::is_whitespace)).then_some(query)
    }

    pub fn update(&mut self, input: Input, text: &str, analysis: &Analysis) -> Option<String> {
        let rescan = self.search.open && !matches!(input, Input::Find(_));
        let result = self.apply_input(input, text, analysis);
        if rescan && let Some(next) = &result {
            self.search.scan(next);
        }
        result
    }

    fn apply_input(&mut self, input: Input, text: &str, analysis: &Analysis) -> Option<String> {
        if self.correction.is_some() {
            match input {
                Input::Action(Action::Escape) => {
                    self.close_correction();
                    return None;
                }
                Input::Move(m @ (Motion::Up | Motion::Down), false) => {
                    self.step_correction(m == Motion::Up);
                    return None;
                }
                Input::CorrectAll(request, all) => {
                    if let Some(menu) = &mut self.correction
                        && std::sync::Arc::ptr_eq(&request, &menu.request)
                    {
                        menu.all = all;
                    }
                    return None;
                }
                Input::Enter => return self.apply_correction(text, analysis, None),
                Input::Choose(i) => return self.apply_correction(text, analysis, Some(i)),
                _ => self.close_correction(),
            }
        }
        self.table_notice = None;
        if let Some(selected) = self.cell_menu.take() {
            let count = super::table::ACTIONS.len();
            match input {
                Input::Move(m @ (Motion::Up | Motion::Down), false) => {
                    self.cell_menu =
                        Some((selected + if m == Motion::Up { count - 1 } else { 1 }) % count);
                    return None;
                }
                Input::Action(Action::Escape) => return None,
                Input::Enter | Input::Choose(_) => {
                    let i = if let Input::Choose(i) = input {
                        i
                    } else {
                        selected
                    };
                    return self.table(text, analysis, super::table::ACTIONS.get(i)?.0, false);
                }
                _ => {}
            }
        }
        if matches!(input, Input::ProjectReplace(_) | Input::Section { .. }) {
            self.formula = None;
            self.picker = None;
            self.completion = None;
            self.slash = None;
            return self.edit(input, text, analysis);
        }
        if let Some(picker) = self.formula.take() {
            return self.formula_input(text, picker, input);
        }
        if let Some(picker) = self.picker.take() {
            return self.picker_input(text, picker, input);
        }
        if self.field_input(&input) {
            return None;
        }
        if self.completion_handles(&input) {
            return self.choose_completion(input, text, analysis);
        }
        let palette = self.slash.take();
        if let Some(mut menu) = palette {
            let count = menu.entries.len();
            match input {
                Input::Move(m @ (Motion::Up | Motion::Down), false) if count > 0 => {
                    menu.selected = (menu.selected
                        + if matches!(m, Motion::Up) {
                            count - 1
                        } else {
                            1
                        })
                        % count;
                    self.slash = Some(menu);
                    return None;
                }
                Input::Action(Action::Escape) => return None,
                Input::Enter | Input::Choose(_) if count > 0 => {
                    let index = if let Input::Choose(i) = input {
                        i
                    } else {
                        menu.selected
                    };
                    self.query(text)?;
                    self.typed = None;
                    let line = self.line();
                    if protected(text, &self.starts, analysis, self.current)(line) {
                        return None;
                    }
                    return match menu.entries.get(index)?.input {
                        Input::Snippet(index) => self.insert_snippet(text, index),
                        Input::Resource(kind, _) => self.resource(text, analysis, kind, None),
                        Input::Formula => self.open_formula(text, analysis, true),
                        Input::Table(op) => self.table(text, analysis, op, true),
                        Input::Block(cmd) => self.block(text, analysis, cmd, true),
                        Input::Format(Format::LineBreak) => {
                            let range = self.block_target(text, true);
                            if line > 0
                                && !text[self.starts[line - 1]..range.start].trim().is_empty()
                                && !protected(text, &self.starts, analysis, self.current)(line - 1)
                            {
                                self.change(text, range.start - 1..range.end, " +\n".into())
                            } else {
                                let first = if self.english_templates {
                                    "First line"
                                } else {
                                    "Первая строка"
                                };
                                let start = range.start;
                                let result = self.change(text, range, format!("{first} +\n"))?;
                                self.select_bytes(start, start + first.len());
                                Some(result)
                            }
                        }
                        Input::Format(cmd) => {
                            let (value, selection) = cmd.template(self.english_templates);
                            let start = self.starts[line];
                            let end = self.starts.get(line + 1).map_or(text.len(), |i| i - 1);
                            let result = self.change(text, start..end, value)?;
                            self.select_bytes(start + selection.start, start + selection.end);
                            Some(result)
                        }
                        _ => unreachable!("format command"),
                    };
                }
                Input::Type(_) | Input::Delete(true) | Input::Insert(_) => {
                    let result = self.edit(input, text, analysis)?;
                    self.slash = self.query(&result).map(|q| {
                        Palette::new(q, menu.context, self.english_templates, &self.snippets)
                    });
                    return Some(result);
                }
                _ => {}
            }
        }
        if matches!(input, Input::Complete) {
            self.complete(text, analysis, true);
            return None;
        }
        let suggest = matches!(input, Input::Type(_))
            || (self.completion.is_some() && matches!(input, Input::Delete(true)));
        if !suggest {
            self.completion = None;
        }
        let trigger = self.fields.is_none()
            && matches!(&input, Input::Type(s) if s == "/")
            && self.range().is_empty()
            && text[self.starts[self.line()]..self.range().start]
                .trim()
                .is_empty()
            && !protected(text, &self.starts, analysis, self.current)(self.line());
        let context = trigger.then(|| Context::at(self, text, analysis));
        let result = self.edit(input, text, analysis)?;
        if let Some(context) = context {
            self.completion = None;
            self.slash = self
                .query(&result)
                .map(|q| Palette::new(q, context, self.english_templates, &self.snippets));
        } else if suggest {
            self.complete(&result, analysis, false);
        }
        Some(result)
    }

    pub(super) fn palette_view(&self) -> Option<Element<'static, Message>> {
        if let Some(selected) = self.cell_menu {
            let actions = super::table::ACTIONS;
            return self.popup(actions.len(), selected, |i| {
                (actions[i].1.get(), actions[i].2)
            });
        }
        if let Some(menu) = &self.correction {
            let words = menu.words.as_deref().unwrap_or_default();
            if words.is_empty() {
                let status = if menu.words.is_none() {
                    crate::i18n::tr("Поиск исправлений…", "Looking for suggestions…")
                } else {
                    crate::i18n::tr("Нет вариантов", "No suggestions")
                };
                return self.popup(1, 0, |_| (status, ""));
            }
            self.popup(words.len(), menu.selected, |i| (&words[i], ""))
        } else if let Some(menu) = &self.slash {
            self.popup(menu.entries.len(), menu.selected, |i| {
                (&menu.entries[i].label, menu.entries[i].hint)
            })
        } else {
            let menu = self.completion.as_ref()?;
            self.popup(menu.entries.len(), menu.selected, |i| {
                (&menu.entries[i].0, &menu.entries[i].1)
            })
        }
    }

    fn popup<'a>(
        &self,
        count: usize,
        selected: usize,
        entry: impl Fn(usize) -> (&'a str, &'a str),
    ) -> Option<Element<'static, Message>> {
        if count == 0 {
            return None;
        }
        let (left, y, line_height) = if let Some(menu) = &self.correction {
            (menu.area.x, menu.area.y, menu.area.height)
        } else {
            let (x, y) = self.editor.cursor_position()?;
            (10. + x as f32, y as f32, self.metrics().line_height)
        };
        let (w, h) = self.editor.with_buffer(|b| b.size());
        let (w, h) = (w?, h?);
        let below = y + line_height + 4.;
        let space = (h - below).max(y - 4.);
        let selectable = self
            .correction
            .as_ref()
            .is_none_or(|m| m.words.as_ref().is_some_and(|v| !v.is_empty()));
        let extras = self.correction.as_ref().map_or(0., |m| {
            (if m.project { 90. } else { 60. })
                + if selectable && m.occurrences > 1 {
                    30.
                } else {
                    0.
                }
        });
        let footer = if selectable && space - extras >= 100. && w >= 255. {
            28.
        } else {
            0.
        };
        let rows = count
            .min(if self.cell_menu.is_some() { count } else { 7 })
            .min(((space - extras - 10. - footer) / 30.) as usize);
        if rows == 0 {
            return None;
        }
        let height = rows as f32 * 30. + 10. + footer + extras;
        let top = if below + height <= h {
            below
        } else {
            y - height - 4.
        };
        let width = w.min(if self.completion.is_some() || self.cell_menu.is_some() {
            340.
        } else {
            282.
        });
        let left = left.min(w - width).max(0.);
        let first = selected.saturating_sub(rows / 2).min(count - rows);
        let mut list = column![];
        for i in first..first + rows {
            let (label, hint) = entry(i);
            let active = selectable && i == selected;
            list = list.push(
                button(
                    row![
                        text(label.to_owned())
                            .wrapping(iced::widget::text::Wrapping::None)
                            .size(14)
                            .width(Length::Fill),
                        text(hint.to_owned()).size(12).color(appearance::choose(
                            Color::from_rgb8(80, 98, 125),
                            appearance::MUTED
                        ))
                    ]
                    .align_y(iced::Alignment::Center),
                )
                .height(30)
                .width(Length::Fill)
                .padding([5, 10])
                .style(move |theme, status| {
                    let mut style = button::text(theme, status);
                    style.text_color =
                        appearance::choose(Color::from_rgb8(30, 46, 68), appearance::TEXT);
                    if active || matches!(status, button::Status::Hovered | button::Status::Pressed)
                    {
                        style.background = Some(
                            appearance::choose(Color::from_rgb8(220, 233, 251), appearance::HOVER)
                                .into(),
                        );
                    }
                    style
                })
                .on_press_maybe(selectable.then_some(Message::Document(Input::Choose(i)))),
            );
        }
        if let Some(menu) = &self.correction {
            use crate::{i18n::tr, spelling::Scope};
            if selectable && menu.occurrences > 1 {
                let request = menu.request.clone();
                let n = menu.occurrences;
                list = list.push(
                    iced::widget::container(
                        iced::widget::checkbox(menu.all)
                            .label(ui_format!(
                                "Исправить все вхождения ({n})",
                                "Correct all occurrences ({n})"
                            ))
                            .text_size(14)
                            .on_toggle(move |all| {
                                Message::Document(Input::CorrectAll(request.clone(), all))
                            }),
                    )
                    .padding([4, 10])
                    .height(30),
                );
            }
            let action = |label: &'static str, scope| {
                button(text(label).size(14))
                    .height(30)
                    .width(Length::Fill)
                    .padding([5, 10])
                    .style(button::text)
                    .on_press(Message::Term(menu.request.clone(), scope))
            };
            list = list
                .push(action(
                    tr("Игнорировать во вкладке", "Ignore in tab"),
                    Scope::Ignore,
                ))
                .push(action(
                    tr("В личный словарь", "Add to personal dictionary"),
                    Scope::Personal,
                ));
            if menu.project {
                list = list.push(action(
                    tr("В словарь проекта", "Add to project dictionary"),
                    Scope::Project,
                ));
            }
        }
        if footer > 0. {
            let muted = appearance::choose(Color::from_rgb8(85, 101, 124), appearance::MUTED);
            list = list.push(
                container(row![
                    text(if self.correction.is_some() {
                        crate::i18n::tr(
                            "↑ ↓  Выбор    Enter  Заменить    Esc",
                            "↑ ↓  Select    Enter  Replace    Esc",
                        )
                    } else if self.cell_menu.is_some() {
                        crate::i18n::tr(
                            "↑ ↓  Выбор    Enter  Выполнить    Esc",
                            "↑ ↓  Select    Enter  Apply    Esc",
                        )
                    } else if self.english_templates && self.completion.is_some() {
                        "↑ ↓  Select    Tab / Enter  Insert    Esc"
                    } else if self.english_templates {
                        "↑ ↓  Select    Enter  Insert    Esc"
                    } else if self.completion.is_some() {
                        "↑ ↓  Выбор    Tab / Enter  Вставить    Esc"
                    } else {
                        "↑ ↓  Выбор    Enter  Вставить    Esc"
                    })
                    .size(12)
                    .color(muted)
                    .width(Length::Fill),
                    text(format!("{} / {}", selected + 1, count))
                        .size(12)
                        .color(muted)
                ])
                .padding([6, 10])
                .height(footer),
            );
        }
        let panel = container(list)
            .width(width)
            .padding(5)
            .style(|_| container::Style {
                background: Some(appearance::choose(Color::WHITE, appearance::BASE).into()),
                border: iced::Border {
                    width: 1.,
                    radius: 6.into(),
                    color: appearance::choose(Color::from_rgb8(198, 210, 226), appearance::BORDER),
                },
                shadow: iced::Shadow {
                    color: Color::BLACK.scale_alpha(0.18),
                    offset: iced::Vector::new(0., 3.),
                    blur_radius: 12.,
                },
                ..Default::default()
            });
        let panel = mouse_area(panel).on_scroll(|delta| {
            let y = match delta {
                iced::mouse::ScrollDelta::Lines { y, .. }
                | iced::mouse::ScrollDelta::Pixels { y, .. } => y,
            };
            Message::Document(Input::Move(
                if y > 0. { Motion::Up } else { Motion::Down },
                false,
            ))
        });
        Some(pin(panel).x(left).y(top).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    fn type_query(d: &mut Document, src: &str, query: &str) -> String {
        let a = analyze(src);
        d.parsed();
        let mut s = src.to_owned();
        for ch in query.chars() {
            s = d.update(Input::Type(ch.to_string()), &s, &a).unwrap();
        }
        s
    }

    #[test]
    fn context_reorders_the_same_commands_with_or_without_a_fresh_parse() {
        for (src, top) in [
            ("", "Название документа"),
            ("= Документ\n\n", "Заголовок 1"),
            ("== Установка\n\n", "Заголовок 2"),
            ("== Установка\n\n=== Linux\n\n", "Заголовок 3"),
            ("== Установка\n\n=== Linux\n\nТекст\n\n", "Заголовок 2"),
            ("Текст\n\n", "Заголовок 1"),
            ("* пункт\n\n", "Маркированный"),
            (". пункт\n\n", "Нумерованный"),
            ("* [x] готово\n\n", "Список задач"),
            ("[source,rust]\n----\n== пример\n----\n\n", "Исходный код"),
            (
                "== Глава\n\n----\n==== пример\n----\n\nТекст\n\n",
                "Заголовок 1",
            ),
        ] {
            let a = analyze(src);
            for current in [true, false] {
                let mut d = Document::new(src);
                d.set_position(src.len());
                d.current = current;
                d.update(Input::Type("/".into()), src, &a);
                let items = &d.slash.as_ref().unwrap().entries;
                assert_eq!(items.len(), menu::format_commands().count());
                assert_eq!(items[0].label, top, "{src:?} current={current}");
            }
        }
    }

    #[test]
    fn table_prioritizes_inline_commands() {
        let src = "|===\n|a |b\n\n|c |d\n|===";
        let a = analyze(src);
        for current in [true, false] {
            let mut d = Document::new(src);
            d.set_position(src.find("\n\n").unwrap() + 1);
            d.current = current;
            d.update(Input::Type("/".into()), src, &a);
            assert!(matches!(
                d.slash.as_ref().unwrap().entries[0].input,
                Input::Format(_)
            ));
        }
    }

    #[test]
    fn search_precedes_context_and_preserves_it_across_reparses() {
        let src = "== Установка\n\n";
        let mut d = Document::new(src);
        d.set_position(src.len());
        let s = type_query(&mut d, src, "/");
        let a = analyze(&s);
        d.parsed();
        let s = d.update(Input::Type("h".into()), &s, &a).unwrap();
        assert_eq!(d.slash.as_ref().unwrap().entries[0].label, "Заголовок 2");
        let s = d.update(Input::Type("1".into()), &s, &a).unwrap();
        assert_eq!(d.update(Input::Enter, &s, &a).unwrap(), format!("{src}== "));
    }

    #[test]
    fn russian_and_english_commands_replace_the_query_in_one_edit() {
        let a = analyze("");
        for (query, expected) in [
            ("/Код", "[source]\n----\n\n----"),
            ("/code", "[source]\n----\n\n----"),
            ("/h2", "=== "),
            ("/задач", "* [ ] "),
            ("/bold", "**"),
            ("/ссылка", "https://example.com[текст ссылки]"),
        ] {
            let mut d = Document::new("");
            let s = type_query(&mut d, "", query);
            let result = d.update(Input::Enter, &s, &a).unwrap();
            assert_eq!(result, expected, "{query}");
            if query == "/bold" {
                assert_eq!(d.range(), 1..1);
            }
            if query == "/ссылка" {
                assert_eq!(&result[d.range()], "https://example.com");
            }
            if query == "/code" {
                assert_eq!(d.position().0, 3);
            }
            assert_eq!(d.update(Input::Undo(false), &result, &a).unwrap(), query);
            assert_eq!(d.update(Input::Undo(true), query, &a).unwrap(), expected);
        }
    }

    #[test]
    fn new_templates_select_fields_and_undo_the_entire_edit() {
        let a = analyze("");
        for (query, expected, field) in [
            ("/совет", "[TIP]\n====\n\n====", ""),
            ("/listing", "----\n\n----", ""),
            ("/спойлер", ".Подробности\n[%collapsible]\n====\n\n====", ""),
            ("/термин", "Термин:: Определение", "Термин"),
            ("/attr-entry", ":name: значение", "name"),
            ("/видео", "video::file.mp4[]", "file.mp4"),
            ("/оглавление", "toc::[]", ""),
            ("/pagebreak", "<<<", ""),
            ("/kbd", "kbd:[Ctrl+C]", "Ctrl+C"),
            ("/menu", "menu:Файл[Сохранить]", "Файл"),
            ("/inline-image", "image:image.png[описание]", "image.png"),
            ("/sub", "~~", ""),
        ] {
            let mut d = Document::new("");
            let s = type_query(&mut d, "", query);
            let result = d.update(Input::Enter, &s, &a).unwrap();
            assert_eq!(result, expected, "{query}");
            assert_eq!(&result[d.range()], field);
            assert_eq!(d.update(Input::Undo(false), &result, &a).unwrap(), query);
        }
    }

    #[test]
    fn english_labels_keep_bilingual_search_and_localize_placeholders() {
        let mut d = Document::new("");
        d.english_templates = true;
        let s = type_query(&mut d, "", "/термин");
        assert_eq!(
            d.slash.as_ref().unwrap().entries[0].label,
            "Description list"
        );
        let value = d.update(Input::Enter, &s, &analyze("")).unwrap();
        assert_eq!(value, "Term:: Description");
        assert_eq!(&value[d.range()], "Term");
    }

    #[test]
    fn hard_break_joins_the_previous_line() {
        let src = "Начало\n";
        let a = analyze(src);
        let mut d = Document::new(src);
        d.set_position(src.len());
        let s = type_query(&mut d, src, "/br");
        let result = d.update(Input::Enter, &s, &a).unwrap();
        assert_eq!(result, "Начало +\n");
        assert_eq!(d.update(Input::Undo(false), &result, &a).unwrap(), s);
    }

    #[test]
    fn navigation_filter_and_dismissal_do_not_change_source() {
        let mut d = Document::new("");
        let a = analyze("");
        let s = type_query(&mut d, "", "/");
        let count = d.slash.as_ref().unwrap().entries.len();
        for (motion, index) in [
            (Motion::Up, count - 1),
            (Motion::Down, 0),
            (Motion::Down, 1),
        ] {
            assert!(d.update(Input::Move(motion, false), &s, &a).is_none());
            assert_eq!(d.slash.as_ref().unwrap().selected, index);
        }
        let unmatched = d.update(Input::Type("zzzz".into()), &s, &a).unwrap();
        assert!(d.slash.as_ref().unwrap().entries.is_empty());
        assert_eq!(d.update(Input::Enter, &unmatched, &a).unwrap(), "/zzzz\n");
        let s = type_query(&mut d, "/zzzz\n", "/ко");
        assert!(d.update(Input::Action(Action::Escape), &s, &a).is_none());
        assert_eq!(d.update(Input::Enter, &s, &a).unwrap(), "/zzzz\n/ко\n");
    }

    #[test]
    fn slashes_in_code_comments_and_paths_are_literal() {
        for (src, pos, query) in [
            ("----\n\n----", 5, "/code"),
            ("abc", 3, "/h1"),
            ("", 0, "//"),
            ("", 0, "/tmp/file"),
            ("abc", 0, "/"),
        ] {
            let mut d = Document::new(src);
            d.set_position(pos);
            type_query(&mut d, src, query);
            assert!(d.slash.is_none(), "{src} {query}");
        }
    }

    #[test]
    fn click_uses_filtered_index_and_backspace_restores_options() {
        let mut d = Document::new("  ");
        d.set_position(2);
        let s = type_query(&mut d, "  ", "/h2");
        let a = analyze(&s);
        let next = d.update(Input::Delete(true), &s, &a).unwrap();
        let index = d
            .slash
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .position(|v| v.label == "Заголовок 3")
            .unwrap();
        assert_eq!(d.update(Input::Choose(index), &next, &a).unwrap(), "==== ");
    }
}
