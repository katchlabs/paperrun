use crate::{
    Change, alert, append, attr, change, element, id, listen,
    model::{self, Document, Preview, Rect, Tool},
    select, state, status, target, text,
};
use paperrun_contract::Kind;
use wasm_bindgen::JsCast;
use web_sys::{
    DragEvent, HtmlButtonElement, HtmlElement, HtmlImageElement, HtmlInputElement, MouseEvent,
};

fn disable(key: &str, disabled: bool) {
    id(key)
        .unchecked_into::<HtmlButtonElement>()
        .set_disabled(disabled)
}

pub fn controls() {
    state(|s| {
        let busy = s.busy;
        let locked = s.page.is_none() || busy;
        disable("downloads", locked);
        disable("edit", locked);
        disable("upload", busy);
        disable("apply", busy);
        disable("rows", busy);
        disable("undo", busy || s.back.is_empty());
        disable("redo", busy || s.forward.is_empty());
        disable("prev", busy || s.page.as_ref().is_none_or(|p| p.page <= 1));
        disable(
            "next",
            busy || s
                .page
                .as_ref()
                .is_none_or(|p| p.page == p.manifest.pages.len()),
        );
        select("example").set_disabled(busy);
        id("entity")
            .unchecked_into::<HtmlInputElement>()
            .set_disabled(busy);
        id("remove").set_hidden(s.selected.is_none() || s.plain || busy);
        id("mapping").set_hidden(s.doc.edits.is_empty());
        attr(
            &id("guides"),
            "aria-pressed",
            if s.plain { "false" } else { "true" },
        );
        attr(
            &id("plain"),
            "aria-pressed",
            if s.plain { "true" } else { "false" },
        );
    });
}

fn tile(
    label: &str,
    value: &str,
    key: &str,
    kind: &str,
    count: usize,
    editable: bool,
    selected: bool,
) -> HtmlElement {
    let tile = element(if editable { "button" } else { "div" }, "tile");
    let host = element("span", "");
    let title = element("b", "");
    text(&title, label);
    append(&host, &title);
    if !value.is_empty() {
        let sub = element("small", "");
        text(&sub, value);
        append(&host, &sub);
    }
    if editable {
        tile.set_draggable(true);
        attr(&tile, "data-tool", key);
        attr(&tile, "data-kind", kind);
        attr(
            &tile,
            "aria-pressed",
            if selected { "true" } else { "false" },
        );
        append(&tile, &element("span", "grip"));
    } else {
        let _ = tile.style().set_property("cursor", "default");
    }
    attr(&tile, "data-testid", &format!("term-{key}-{kind}"));
    tile.set_title(&format!("{key} {value}"));
    append(&tile, &host);
    if count > 0 {
        let badge = element("span", "badge");
        text(&badge, &count.to_string());
        append(&tile, &badge);
    }
    tile
}

fn palette(doc: &Document, selection: Option<&Tool>) {
    select("example").set_value(&doc.mode);
    let is_custom = doc.mode == "custom";
    id("custom").set_hidden(!is_custom);
    if is_custom {
        text(&id("custom"), &doc.name);
    }
    text(
        &id("title"),
        if doc.tagged {
            "Template data"
        } else {
            "Merge fields"
        },
    );
    text(
        &id("instructions"),
        if doc.tagged {
            "Edit the JSON to populate this tagged Word file. Inspect the rendered values and signing targets."
        } else {
            "Drag a field to the page, or click a field and then a location."
        },
    );
    text(&id("terms"), "");
    text(&id("roles"), "");
    for (key, value) in model::terms(&doc.data) {
        let count = doc.edits.iter().filter(|e| e.key == key).count();
        append(
            &id("terms"),
            &tile(
                &model::title(&key),
                &value,
                &key,
                "value",
                count,
                !doc.tagged,
                selection.is_some_and(|s| s.key == key && s.kind == Kind::Value),
            ),
        );
    }
    id("repeat").set_hidden(doc.mode != "merge");
    if doc.mode == "merge" {
        id("entity")
            .unchecked_into::<HtmlInputElement>()
            .set_checked(doc.data["investor"]["entity"] == true);
        let expanded = doc.data["exhibits"]
            .as_array()
            .is_some_and(|a| a.len() == 40);
        text(
            &id("rows"),
            if expanded {
                "Restore three exhibits"
            } else {
                "Use 40 exhibits"
            },
        );
    }
    id("signing").set_hidden(doc.tagged);
    let role = select("role").value();
    for kind in ["signature", "date", "name", "initials"] {
        append(
            &id("roles"),
            &tile(
                &model::title(kind),
                "",
                &role,
                kind,
                0,
                true,
                selection.is_some_and(|s| s.key == role && s.kind.as_str() == kind),
            ),
        );
    }
}

fn position(n: &HtmlElement, r: Rect, p: &Preview) {
    let size = &p.manifest.pages[p.page - 1];
    for (key, v) in [
        ("left", r.x / size.width),
        ("top", r.y / size.height),
        ("width", r.w / size.width),
        ("height", r.h / size.height),
    ] {
        let _ = n.style().set_property(key, &format!("{}%", v * 100.));
    }
}
fn marker(doc: &Document, index: usize, n: &HtmlElement, selected: Option<usize>) {
    if let Some(e) = doc.edits.get(index) {
        n.set_draggable(true);
        attr(n, "data-placed", &index.to_string());
        attr(n, "data-testid", &format!("placed-{index}"));
        attr(n, "data-key", &e.key);
        attr(
            n,
            "data-kind",
            if e.kind == Kind::Box {
                "value"
            } else {
                e.kind.as_str()
            },
        );
        attr(n, "aria-label", &format!("Move or remove {}", e.key));
        n.set_title(&format!("{} · drag to move or click to remove", e.key));
        if selected == Some(index) {
            let _ = n.class_list().add_1("active");
        }
    }
}
fn overlay(doc: &Document, page: &Preview, selected: Option<usize>, tool: Option<&Tool>) {
    let layer = id("overlay");
    for (i, s) in model::slots(page).into_iter().enumerate() {
        let enabled = tool.is_some_and(|t| !t.kind.signing() || s.whole);
        let spot = element(if enabled { "button" } else { "span" }, "slot");
        if enabled {
            attr(&spot, "data-blank", &i.to_string());
            attr(
                &spot,
                "aria-label",
                &format!("Place in blank {}, {}", i + 1, s.label),
            );
        }
        attr(
            &spot,
            "data-testid",
            &format!("slot-{}-{}", s.paragraph, s.start),
        );
        position(&spot, s.rect, page);
        append(&layer, &spot);
    }
    for (i, rect) in model::placed(page) {
        let field = element("button", "field");
        position(&field, rect, page);
        marker(doc, i, &field, selected);
        append(&layer, &field);
    }
    let mut signers: Vec<_> = doc
        .edits
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind.signing())
        .collect();
    signers.sort_by_key(|(_, e)| e.paragraph);
    for f in &page.manifest.fields {
        let mapped = signers
            .iter()
            .position(|(_, e)| e.key == f.role && e.kind.as_str().eq_ignore_ascii_case(&f.kind))
            .map(|i| signers.remove(i).0);
        if f.page != page.page {
            continue;
        }
        let n = element(
            if mapped.is_some() { "button" } else { "span" },
            "field sign",
        );
        let size = &page.manifest.pages[page.page - 1];
        position(
            &n,
            Rect {
                x: f.x * size.width / 100.,
                y: f.y * size.height / 100.,
                w: f.width * size.width / 100.,
                h: f.height * size.height / 100.,
            },
            page,
        );
        text(
            &n,
            &format!("{} · {}", model::title(&f.role), f.kind.to_lowercase()),
        );
        if let Some(i) = mapped {
            marker(doc, i, &n, selected);
        } else {
            let _ = n.style().set_property("cursor", "default");
        }
        append(&layer, &n);
    }
    for (i, e) in doc
        .edits
        .iter()
        .enumerate()
        .filter(|(_, e)| e.kind == Kind::Box)
    {
        if !page.regions.iter().any(|r| r.index == e.paragraph) {
            continue;
        }
        let n = element("button", "field");
        position(
            &n,
            Rect {
                x: e.left.unwrap_or_default(),
                y: e.top.unwrap_or_default(),
                w: e.width.unwrap_or_default(),
                h: 16.,
            },
            page,
        );
        marker(doc, i, &n, selected);
        append(&layer, &n);
    }
}

pub fn paint() {
    state(|s| {
        let Some(p) = &s.page else { return };
        let size = &p.manifest.pages[p.page - 1];
        text(&id("overlay"), "");
        id("loading").set_hidden(true);
        id("paper").set_hidden(false);
        let style = id("paper").style();
        let _ = style.set_property("--ratio", &(size.width / size.height).to_string());
        let _ = style.set_property("aspect-ratio", &format!("{} / {}", size.width, size.height));
        id("page")
            .unchecked_into::<HtmlImageElement>()
            .set_src(&format!("data:image/png;base64,{}", p.image));
        palette(&s.doc, s.tool.as_ref());
        if !s.plain {
            overlay(&s.doc, p, s.selected, s.tool.as_ref());
        }
        text(
            &id("counter"),
            &format!("Page {} of {}", p.page, p.manifest.pages.len()),
        );
        text(&id("time"), &format!("{:.1} ms render", p.render_ms));
        id("warning").set_hidden(p.manifest.warnings.is_empty());
        text(&id("warning"), &p.manifest.warnings.join(" "));
        if s.doc.tagged {
            status(&format!(
                "{} signing fields · {}",
                p.manifest.fields.len(),
                s.doc.name
            ));
        } else {
            status(&format!("{} placed · {}", s.doc.edits.len(), s.doc.name));
        }
    });
    controls();
}

pub fn tool(n: &HtmlElement) -> Option<Tool> {
    Some(Tool {
        key: n
            .get_attribute("data-tool")
            .or_else(|| n.get_attribute("data-key"))?,
        kind: serde_json::from_value(n.get_attribute("data-kind")?.into()).ok()?,
        from: n.get_attribute("data-placed").and_then(|s| s.parse().ok()),
    })
}

fn find(event: &MouseEvent, tool: &Tool, show: bool) -> Option<model::DropPoint> {
    let bounds = id("paper").get_bounding_client_rect();
    state(|s| {
        let page = s.page.as_ref()?;
        let size = &page.manifest.pages[page.page - 1];
        let x = (f64::from(event.client_x()) - bounds.left()) / bounds.width() * size.width;
        let y = (f64::from(event.client_y()) - bounds.top()) / bounds.height() * size.height;
        let dest = model::destination(&s.doc, page, tool, x, y);
        if show {
            let hint = id("hint");
            hint.set_hidden(dest.is_none());
            if let Some(d) = &dest {
                attr(&hint, "data-action", d.label);
                position(&hint, d.rect, page);
            }
        }
        dest
    })
}
pub fn drop_at(event: &MouseEvent, tool: Tool) {
    id("hint").set_hidden(true);
    let Some(dest) = find(event, &tool, false) else {
        alert("Choose an editable line. Signing fields need a whole blank line.");
        return;
    };
    commit_drop(tool, dest.edit);
}

pub fn choose_blank(index: usize) {
    let Some((tool, blank)) = state(|s| {
        let slot = model::slots(s.page.as_ref()?).into_iter().nth(index)?;
        Some((s.tool.clone()?, slot))
    }) else {
        return;
    };
    if tool.kind.signing() && !blank.whole {
        return;
    }
    let edit = blank.edit(&tool);
    commit_drop(tool, edit);
}

fn commit_drop(tool: Tool, edit: paperrun_contract::Edit) {
    let mut doc = state(|s| {
        s.plain = false;
        s.doc.clone()
    });
    if let Some(i) = tool.from {
        doc.edits.remove(i);
    }
    doc.edits.push(edit);
    change(Change::Apply(doc));
}
pub fn remove() {
    if let Some(mut doc) = state(|s| s.selected.map(|_| s.doc.clone())) {
        let i = state(|s| s.selected.take()).expect("selected field");
        doc.edits.remove(i);
        change(Change::Apply(doc));
    }
}

pub fn drag_handlers() {
    listen("dragstart", |event| {
        let Some(field) = target(&event, "[data-tool],[data-placed]").and_then(|n| tool(&n)) else {
            return;
        };
        if state(|s| s.busy) {
            event.prevent_default();
            return;
        }
        if let Some(data) = event.unchecked_ref::<DragEvent>().data_transfer() {
            let _ = data.set_data("text/plain", &field.key);
            data.set_effect_allowed(if field.from.is_some() { "move" } else { "copy" });
        }
        state(|s| {
            s.drag = Some(field);
            s.tool = None;
        });
    });
    listen("dragover", |event| {
        if target(&event, "#paper").is_none() {
            return;
        }
        let Some(drag) = state(|s| s.drag.clone()) else {
            return;
        };
        event.prevent_default();
        let e = event.unchecked_ref::<DragEvent>();
        if let Some(dt) = e.data_transfer() {
            dt.set_drop_effect(if drag.from.is_some() { "move" } else { "copy" });
        }
        find(e.unchecked_ref(), &drag, true);
    });
    listen("drop", |event| {
        if target(&event, "#paper").is_none() {
            return;
        }
        event.prevent_default();
        if let Some(drag) = state(|s| s.drag.take()) {
            drop_at(event.unchecked_ref(), drag);
        }
    });
    listen("dragend", |_| {
        state(|s| s.drag = None);
        id("hint").set_hidden(true);
    });
    listen("mousemove", |event| {
        if target(&event, "#paper").is_none() {
            id("hint").set_hidden(true);
            return;
        }
        if let Some(tool) = state(|s| s.tool.clone()) {
            find(event.unchecked_ref(), &tool, true);
        }
    });
}
