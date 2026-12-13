//! Adapt the generated HTML to Blitz without changing the exported page.
use blitz_dom::{BaseDocument, BoundingRect, LocalName, NodeId, QualName, ns};

pub fn prepare(doc: &mut BaseDocument, html: &str) {
    // Blitz skips captions inside tables. Keep each caption immediately
    // before its table, preserving inline markup and the table's source link.
    if html.contains("<caption") {
        for caption in doc
            .query_selector_all("table.tableblock > caption")
            .unwrap_or_default()
        {
            if let Some(table) = doc
                .get_node(caption)
                .and_then(|n| n.parent_node())
                .map(|n| n.id)
            {
                doc.mutate().insert_nodes_before(table, &[caption]);
            }
        }
    }
    if html.contains("<dl") {
        group_terms(doc);
        if html.contains("--adoctra-hdlist-") {
            size_columns(doc);
        }
    }
}

fn group_terms(doc: &mut BaseDocument) {
    // Browsers group adjacent block-level terms in an anonymous table
    // cell. Blitz needs an explicit cell or it drops those terms.
    for row in doc
        .query_selector_all("dl.hdlist > div")
        .unwrap_or_default()
    {
        let terms: Vec<_> = doc
            .get_node(row)
            .unwrap()
            .children
            .iter()
            .copied()
            .filter(|&id| {
                doc.get_node(id)
                    .and_then(|n| n.element_data())
                    .is_some_and(|el| &*el.name.local == "dt")
            })
            .collect();
        if terms.len() > 1 {
            let mut dom = doc.mutate();
            let cell = dom.create_element(
                QualName::new(None, ns!(html), LocalName::from("div")),
                vec![],
            );
            dom.insert_nodes_before(terms[0], &[cell]);
            dom.append_children(cell, &terms);
        }
    }
}

fn column_fraction(style: &str, name: &str) -> Option<f64> {
    style.split(';').find_map(|s| {
        let (property, value) = s.split_once(':')?;
        if property.trim() != name {
            return None;
        }
        let n = value.trim().strip_suffix('%')?.parse::<f64>().ok()?;
        (n > 0. && n < 100.).then_some(n / 100.)
    })
}

fn size_columns(doc: &mut BaseDocument) {
    // Percentage tracks need both columns' natural widths to determine
    // the shrink-to-fit width. Measure only lists with explicit proportions.
    let lists: Vec<_> = doc
        .query_selector_all("dl.hdlist[style]")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            let style = doc.get_node(id)?.attr(LocalName::from("style"))?;
            let label = column_fraction(style, "--adoctra-hdlist-labelwidth")
                .or_else(|| column_fraction(style, "--adoctra-hdlist-itemwidth").map(|v| 1. - v))?;
            let first = doc
                .get_node(id)?
                .first_element_child()?
                .first_element_child()?
                .id;
            Some((id, first, label))
        })
        .collect();
    if lists.is_empty() {
        return;
    }
    for &(id, _, _) in &lists {
        let mut dom = doc.mutate();
        dom.set_style_property(id, "grid-template-columns", "max-content max-content");
        dom.set_style_property(id, "width", "max-content");
    }
    doc.resolve(0.);
    for (id, first, label) in lists {
        let width = doc
            .get_client_bounding_rect(id)
            .map(|r| r.width)
            .unwrap_or_default();
        let term = doc
            .get_client_bounding_rect(first)
            .map(|r| r.width)
            .unwrap_or_default();
        // Round outward so a fractional track does not wrap its last word.
        let ideal = (term / label).max((width - term) / (1. - label)).ceil();
        let mut dom = doc.mutate();
        dom.set_style_property(
            id,
            "grid-template-columns",
            &format!("{}% 1fr", 100. * label),
        );
        dom.set_style_property(id, "width", "100%");
        if ideal > 0. {
            dom.set_style_property(id, "max-width", &format!("{ideal}px"));
        }
    }
}

/// A browser includes the caption in the table's bounding rectangle.
pub fn block_rect(doc: &BaseDocument, id: NodeId) -> Option<BoundingRect> {
    let mut rect = doc.get_client_bounding_rect(id)?;
    let node = doc.get_node(id)?;
    if &*node.element_data()?.name.local == "table"
        && let Some(prev) = node.backward(1)
        && prev
            .element_data()
            .is_some_and(|el| &*el.name.local == "caption")
        && let Some(title) = doc.get_client_bounding_rect(prev.id)
    {
        rect.height += rect.y - title.y;
        rect.y = title.y;
    }
    Some(rect)
}
