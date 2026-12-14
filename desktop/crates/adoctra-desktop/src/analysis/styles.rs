//! Preview-only CSS. Markup cannot grant access beyond the document root.
use super::{Analysis, Mark, Severity};
use crate::{
    files::Stamp,
    resources::{Input, read_asset},
};
use std::path::Path;

fn append(body: &mut String, marks: &mut Vec<Mark>, name: &str, css: Option<String>) {
    if let Some(css) = css {
        // HTML raw text ends on a case-insensitive closing style tag.
        body.push_str("<style>");
        body.push_str(&css.replace("</", "<\\/"));
        body.push_str("</style>");
    } else {
        marks.insert(
            0,
            Mark {
                spelling: false,
                bytes: 0..0,
                display_col: 0,
                start: (0, 0),
                end: (0, 0),
                severity: Severity::Warning,
                message: ui_format!(
                    "Не удалось прочитать CSS — {name}. Нужен локальный файл UTF-8 до 1 МиБ.",
                    "Cannot read CSS — {name}. Expected a local UTF-8 file up to 1 MiB."
                ),
            },
        );
    }
}
pub(super) fn document(
    input: &Input,
    doc: &adoctra_core::Document,
    body: &mut String,
    marks: &mut Vec<Mark>,
) {
    let Some(name) = doc
        .attributes
        .get("stylesheet")
        .filter(|s| !matches!(*s, "" | "DEFAULT"))
    else {
        return;
    };
    let path = match doc.attributes.get("stylesdir") {
        None | Some("" | ".") => name.to_owned(),
        Some(dir) => format!("{dir}/{name}"),
    };
    let css = input
        .local
        .as_ref()
        .and_then(|(_, local)| local.asset(&path, &["css"]));
    append(body, marks, &path, css);
}

pub fn selected(a: &mut Analysis, path: &Path) {
    if let Some(dir) = path.parent() {
        a.resource_dirs.insert(dir.to_owned());
    }
    a.dependencies.insert(path.into(), Stamp::read(path));
    append(
        &mut a.body,
        &mut a.marks,
        &path.to_string_lossy(),
        read_asset(path),
    );
}
