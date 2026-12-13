//! Insert explicit STEM markup independently of the document's :stem: default.
use super::{Action, Analysis, Document, Input, Motion, blocks::padding, format::protected};
use crate::Message;
use crate::i18n::{Label, tr};
use adoctra_core::StemStyle::{self, AsciiMath, LatexMath};
use iced::{
    Element,
    widget::{button, column, image, row, text},
};
use std::ops::Range;

const EXAMPLES: &[(Label, &str, &str)] = &[
    (Label("Выражение", "Expression"), "E=mc^2", "E=mc^2"),
    (Label("Дробь", "Fraction"), r"\frac{a}{b}", "a/b"),
    (Label("Корень", "Root"), r"\sqrt{x}", "sqrt(x)"),
    (
        Label("Интеграл", "Integral"),
        r"\int_0^1 x^2\,dx",
        "int_0^1 x^2 dx",
    ),
    (
        Label("Сумма", "Sum"),
        r"\sum_{i=1}^{n} i^2",
        "sum_(i=1)^n i^2",
    ),
    (
        Label("Матрица", "Matrix"),
        r"\begin{matrix}a&b\\c&d\end{matrix}",
        "((a,b),(c,d))",
    ),
];

#[derive(Debug, Clone, Copy)]
pub enum OptionChange {
    Syntax(StemStyle),
    Display(bool),
    Example(usize),
}

pub(super) struct Picker {
    target: Range<usize>,
    style: StemStyle,
    display: bool,
    selection: Option<String>,
    example: usize,
    in_table: bool,
    sample: Option<image::Handle>,
}

impl Picker {
    fn source(&self) -> &str {
        if let Some(value) = &self.selection {
            return value;
        }
        let (_, latex, ascii) = EXAMPLES[self.example];
        match self.style {
            LatexMath => latex,
            AsciiMath => ascii,
        }
    }

    fn refresh(&mut self) {
        self.sample = adoctra_math::png(self.style, self.source(), self.display)
            .map(image::Handle::from_bytes);
    }

    fn multiline(&self) -> bool {
        self.source().contains('\n')
    }
}

impl Document {
    pub(super) fn open_formula(
        &mut self,
        text: &str,
        analysis: &Analysis,
        slash: bool,
    ) -> Option<String> {
        let target = if slash {
            self.block_target(text, true)
        } else {
            self.range()
        };
        let first = self.starts.partition_point(|&s| s <= target.start) - 1;
        let last = self.starts.partition_point(|&s| s <= target.end) - 1;
        if (first..=last).any(protected(text, &self.starts, analysis, self.current)) {
            return None;
        }
        let in_table = self.table_bounds(text, analysis).is_some();
        let selection = (!slash && !target.is_empty()).then(|| text[target.clone()].to_owned());
        let multiline = selection.as_ref().is_some_and(|s| s.contains('\n'));
        if in_table && multiline {
            return None;
        }
        let style = if slash
            && text[target.clone()]
                .trim()
                .eq_ignore_ascii_case("/asciimath")
        {
            AsciiMath
        } else {
            LatexMath
        };
        let mut picker = Picker {
            target,
            style,
            display: multiline || (slash && !in_table),
            selection,
            example: 0,
            in_table,
            sample: None,
        };
        picker.refresh();
        self.formula = Some(picker);
        None
    }

    pub(super) fn formula_input(
        &mut self,
        text: &str,
        mut p: Picker,
        input: Input,
    ) -> Option<String> {
        use OptionChange::*;
        let current = (p.style, p.example, p.display);
        match input {
            Input::Action(Action::Escape) => return None,
            Input::FormulaOption(Syntax(style)) => p.style = style,
            Input::FormulaOption(Display(display)) if !p.in_table && !p.multiline() => {
                p.display = display
            }
            Input::FormulaOption(Example(i)) if i < EXAMPLES.len() => p.example = i,
            Input::Move(Motion::Left | Motion::Right, _) => {
                p.style = if p.style == LatexMath {
                    AsciiMath
                } else {
                    LatexMath
                }
            }
            Input::Tab { .. } if !p.in_table && !p.multiline() => p.display = !p.display,
            Input::Move(m @ (Motion::Up | Motion::Down), _) if p.selection.is_none() => {
                let n = EXAMPLES.len();
                p.example = (p.example + if m == Motion::Down { 1 } else { n - 1 }) % n;
            }
            Input::Enter => {
                let syntax = p.style.as_str();
                let (prefix, body, suffix) = if p.display {
                    let (lead, tail) = padding(text, &p.target);
                    let tail = if !text[p.target.end..].is_empty()
                        && !text[p.target.end..].starts_with('\n')
                    {
                        "\n\n"
                    } else {
                        tail
                    };
                    (
                        format!("{lead}[{syntax}]\n++++\n"),
                        p.source().to_owned(),
                        format!("\n++++{tail}"),
                    )
                } else {
                    (
                        format!("{syntax}:["),
                        p.source().replace(']', r"\]"),
                        "]".to_owned(),
                    )
                };
                let at = p.target.start + prefix.len();
                let result = self.change(text, p.target, format!("{prefix}{body}{suffix}"))?;
                self.select_bytes(at, at + body.len());
                self.reveal = true;
                return Some(result);
            }
            _ => {}
        }
        if current != (p.style, p.example, p.display) {
            p.refresh();
        }
        self.formula = Some(p);
        None
    }

    pub(super) fn formula_panel(&self) -> Option<Element<'static, Message>> {
        use OptionChange::*;
        let p = self.formula.as_ref()?;
        let choice = |label: &'static str, active: bool, change: OptionChange| {
            button(text(label).size(14))
                .style(if active {
                    button::primary
                } else {
                    button::secondary
                })
                .on_press(Message::Document(Input::FormulaOption(change)))
        };
        let mut panel = column![
            text(tr("Вставить формулу", "Insert formula")).size(18),
            row![
                choice("LaTeX", p.style == LatexMath, Syntax(LatexMath)),
                choice("AsciiMath", p.style == AsciiMath, Syntax(AsciiMath))
            ]
            .spacing(6),
        ]
        .spacing(10);
        if p.in_table || p.multiline() {
            panel = panel.push(
                text(if p.in_table {
                    tr("В ячейке таблицы — в строке", "Inline in a table cell")
                } else {
                    tr(
                        "Несколько строк — отдельным блоком",
                        "Separate block for multiple lines",
                    )
                })
                .size(14),
            );
        } else {
            panel = panel.push(
                row![
                    choice(tr("В строке", "Inline"), !p.display, Display(false)),
                    choice(
                        tr("Отдельным блоком", "Separate block"),
                        p.display,
                        Display(true)
                    )
                ]
                .spacing(6),
            );
        }
        if p.selection.is_none() {
            for start in [0, 3] {
                panel =
                    panel.push(
                        iced::widget::Row::with_children((start..start + 3).map(|i| {
                            choice(EXAMPLES[i].0.get(), p.example == i, Example(i)).into()
                        }))
                        .spacing(6),
                    );
            }
        }
        if let Some(handle) = &p.sample {
            panel = panel.push(
                iced::widget::center(
                    image(handle.clone()).content_fit(iced::ContentFit::ScaleDown),
                )
                .height(76)
                .style(|_| iced::widget::container::background(iced::Color::WHITE)),
            );
        } else {
            panel = panel.push(
                text(tr(
                    "Не удалось отобразить формулу",
                    "Could not render the formula",
                ))
                .size(14),
            );
        }
        let mut sample = p
            .source()
            .chars()
            .take(48)
            .collect::<String>()
            .replace('\n', " ");
        if sample.len() < p.source().len() {
            sample.push('…');
        }
        panel = panel
            .push(text(sample).font(iced::Font::MONOSPACE).size(14))
            .push(
                row![
                    button(tr("Отмена", "Cancel"))
                        .style(button::secondary)
                        .on_press(Message::Document(Input::Action(Action::Escape))),
                    button(tr("Вставить", "Insert")).on_press(Message::Document(Input::Enter))
                ]
                .spacing(10),
            );
        Some(Self::insert_panel(panel.into(), 360))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::analyze;

    #[test]
    fn every_template_renders_in_both_syntaxes_and_modes() {
        let a = analyze("");
        for style in [LatexMath, AsciiMath] {
            for display in [false, true] {
                for i in 0..EXAMPLES.len() {
                    let mut doc = Document::new("");
                    for input in [
                        Input::Formula,
                        Input::FormulaOption(OptionChange::Syntax(style)),
                        Input::FormulaOption(OptionChange::Display(display)),
                        Input::FormulaOption(OptionChange::Example(i)),
                    ] {
                        assert!(doc.update(input, "", &a).is_none());
                    }
                    let src = doc.update(Input::Enter, "", &a).unwrap();
                    let preview = analyze(&src);
                    assert!(
                        preview.body.contains("data:image/png;base64,") && preview.marks.is_empty(),
                        "{src} {:?} {}",
                        preview.marks,
                        &preview.body[..preview.body.len().min(160)]
                    );
                    assert_eq!(doc.update(Input::Undo(false), &src, &a).unwrap(), "");
                }
            }
        }
    }

    #[test]
    fn slash_keyboard_selection_and_cancel() {
        for query in ["/latex", "/math", "/формула", "/asciimath"] {
            let mut d = Document::new("");
            let a = analyze("");
            let mut s = String::new();
            for c in query.chars() {
                s = d.update(Input::Type(c.to_string()), &s, &a).unwrap();
            }
            assert!(d.update(Input::Enter, &s, &a).is_none());
            assert!(d.formula.is_some(), "{s}");
            d.update(Input::Move(Motion::Down, false), &s, &a);
            let result = d.update(Input::Enter, &s, &a).unwrap();
            if query == "/asciimath" {
                assert_eq!(result, "[asciimath]\n++++\na/b\n++++");
            } else {
                assert_eq!(result, "[latexmath]\n++++\n\\frac{a}{b}\n++++");
            }
            assert_eq!(d.update(Input::Undo(false), &result, &a).unwrap(), query);
        }
        let src = "До x^2 после";
        let mut d = Document::new(src);
        let a = analyze(src);
        d.select_bytes("До ".len(), "До x^2".len());
        d.update(Input::Formula, src, &a);
        d.update(Input::Action(Action::Escape), src, &a);
        assert!(d.formula.is_none());
        d.update(Input::Formula, src, &a);
        let s = d.update(Input::Enter, src, &a).unwrap();
        assert_eq!(s, "До latexmath:[x^2] после");
        assert_eq!(&s[d.range()], "x^2");
    }
}
