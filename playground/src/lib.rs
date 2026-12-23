//! Browser-only demo. Application behavior is Rust; wasm-bindgen supplies the DOM bridge.
#![cfg(target_arch = "wasm32")]
mod api;
mod model;
mod ui;

use model::{Document, Preview, Tool};
use serde_json::{Value, json};
use std::cell::RefCell;
use wasm_bindgen::{JsCast, prelude::*};
use wasm_bindgen_futures::spawn_local;
use web_sys::{
    Element, Event, HtmlDialogElement, HtmlElement, HtmlInputElement, HtmlSelectElement,
    HtmlTextAreaElement,
};

#[derive(Default)]
struct State {
    doc: Document,
    page: Option<Preview>,
    back: Vec<Document>,
    forward: Vec<Document>,
    selected: Option<usize>,
    tool: Option<Tool>,
    drag: Option<Tool>,
    plain: bool,
    busy: bool,
}
thread_local! {
    static APP: RefCell<State> = RefCell::new(State::default());
}

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    APP.with_borrow_mut(f)
}
fn window() -> web_sys::Window {
    web_sys::window().expect("a browser window")
}
fn dom() -> web_sys::Document {
    window().document().expect("a document")
}
fn id(key: &str) -> HtmlElement {
    dom()
        .get_element_by_id(key)
        .expect("static application element")
        .unchecked_into()
}
fn element(tag: &str, class: &str) -> HtmlElement {
    let n = dom().create_element(tag).expect("known element");
    n.set_class_name(class);
    n.unchecked_into()
}
fn append(parent: &HtmlElement, child: &HtmlElement) {
    let _ = parent.append_child(child);
}
fn attr(node: &HtmlElement, k: &str, v: &str) {
    let _ = node.set_attribute(k, v);
}
fn text(node: &HtmlElement, s: &str) {
    node.set_text_content(Some(s));
}
fn status(s: &str) {
    text(&id("state"), s);
}
fn alert(s: &str) {
    text(&id("error"), s);
    id("error").set_hidden(s.is_empty());
}
fn select(k: &str) -> HtmlSelectElement {
    id(k).unchecked_into()
}
fn dialog() -> HtmlDialogElement {
    id("dialog").unchecked_into()
}
fn editor() -> HtmlTextAreaElement {
    id("json").unchecked_into()
}
fn target(event: &Event, selector: &str) -> Option<HtmlElement> {
    event
        .target()?
        .dyn_into::<Element>()
        .ok()?
        .closest(selector)
        .ok()??
        .dyn_into()
        .ok()
}
fn listen(name: &str, f: impl FnMut(Event) + 'static) {
    // One delegated listener per event kind for the lifetime of this application.
    let closure = Closure::wrap(Box::new(f) as Box<dyn FnMut(Event)>);
    dom()
        .add_event_listener_with_callback(name, closure.as_ref().unchecked_ref())
        .expect("add DOM listener");
    closure.forget();
}

enum Change {
    Open(String, Option<(String, web_sys::Blob)>),
    Apply(Document),
    Page(usize),
    Undo,
    Redo,
}
fn change(change: Change) {
    if state(|s| s.busy) {
        return;
    }
    state(|s| {
        s.busy = true;
        s.tool = None;
        s.drag = None;
    });
    id("hint").set_hidden(true);
    ui::controls();
    alert("");
    status("Rendering…");
    spawn_local(async move {
        let result = async {
            let current = state(|s| s.doc.clone());
            let (next, n) = match &change {
                Change::Open(mode, file) => (api::open(mode.clone(), file.clone()).await?, 1),
                Change::Page(n) => (current.clone(), *n),
                Change::Apply(doc) => (doc.clone(), 1),
                Change::Undo => (
                    state(|s| s.back.last().cloned()).ok_or("Nothing to undo.")?,
                    1,
                ),
                Change::Redo => (
                    state(|s| s.forward.last().cloned()).ok_or("Nothing to redo.")?,
                    1,
                ),
            };
            let rendered = api::preview(&next, n).await?;
            state(|s| {
                match change {
                    Change::Open(..) => {
                        s.back.clear();
                        s.forward.clear();
                        s.plain = false
                    }
                    Change::Apply(_) => {
                        if s.back.len() >= 50 {
                            s.back.remove(0);
                        }
                        s.back.push(current);
                        s.forward.clear()
                    }
                    Change::Page(_) => {}
                    Change::Undo => {
                        s.back.pop();
                        s.forward.push(current);
                    }
                    Change::Redo => {
                        s.forward.pop();
                        s.back.push(current);
                    }
                }
                s.doc = next;
                s.page = Some(rendered);
                s.selected = None;
            });
            Ok::<(), String>(())
        }
        .await;
        state(|s| s.busy = false);
        match result {
            Ok(()) => {
                ui::paint();
                if dialog().open() {
                    dialog().close();
                }
                id("canvas").set_scroll_top(0);
            }
            Err(error) => {
                select("example").set_value(&state(|s| s.doc.mode.clone()));
                if dialog().open() {
                    text(&id("issue"), &error)
                } else {
                    alert(&error)
                }
                if state(|s| s.page.is_none()) {
                    text(&id("loading"), "Open another DOCX or reset the example.")
                }
                status("No changes applied.");
            }
        }
        ui::controls();
    });
}

fn load(mode: &str) {
    change(Change::Open(mode.into(), None));
}

fn apply_data(data: Value) {
    let mut doc = state(|s| s.doc.clone());
    doc.data = data;
    change(Change::Apply(doc));
}

fn save(kind: String) {
    let doc = state(|s| {
        s.busy = true;
        s.doc.clone()
    });
    ui::controls();
    alert("");
    status("Preparing download…");
    spawn_local(async move {
        match api::save(&doc, &kind).await {
            Err(msg) => {
                alert(&msg);
                status("Could not prepare download.")
            }
            Ok(()) => status("Proof ready."),
        }
        state(|s| s.busy = false);
        ui::controls();
    });
}

fn show_dialog(mode: &str) {
    let writing = mode == "edit";
    let (title, reason, body) = match mode {
        "request" => (
            "Render over HTTP",
            "The same local API powers this page. Use a prepared Word template and its JSON input.",
            include_str!("../api.txt").replace(
                "{origin}",
                &window().location().origin().unwrap_or_default(),
            ),
        ),
        "help" => (
            "Author a Word template",
            "Use ordinary Word text. Put control tags in separate paragraphs or dedicated table rows.",
            include_str!("../guide.txt").to_owned(),
        ),
        _ => (
            "Merge data",
            "Change sample values or add named text fields to the palette. Nested objects use dotted names.",
            String::new(),
        ),
    };
    text(&id("dialog-title"), title);
    text(&id("reason"), reason);
    text(&id("issue"), "");
    id("apply").set_hidden(!writing);
    id("json").set_hidden(!writing);
    id("snippet").set_hidden(writing);
    if writing {
        editor().set_value(&state(|s| {
            serde_json::to_string_pretty(&s.doc.data).unwrap_or_default()
        }));
    } else {
        text(&id("snippet"), &body);
    }
    let _ = dialog().show_modal();
}

fn click(e: Event) {
    let toggle = target(&e, "#downloads").is_some();
    id("menu").set_hidden(!toggle || !id("menu").hidden());
    attr(
        &id("downloads"),
        "aria-expanded",
        if id("menu").hidden() { "false" } else { "true" },
    );
    if state(|s| s.busy) {
        return;
    }
    if let Some(btn) = target(&e, "[data-save]") {
        if let Some(kind) = btn.get_attribute("data-save") {
            save(kind)
        }
        return;
    }
    if let Some(btn) = target(&e, "[data-tool]") {
        if let Some(tool) = ui::tool(&btn) {
            state(|s| {
                s.tool = Some(tool);
                s.selected = None;
                s.plain = false
            });
            ui::paint();
            let via_keyboard = e
                .dyn_ref::<web_sys::MouseEvent>()
                .is_some_and(|m| m.detail() == 0);
            if via_keyboard
                && let Some(first) = id("overlay")
                    .query_selector("button[data-blank]")
                    .ok()
                    .flatten()
            {
                let _ = first.unchecked_into::<HtmlElement>().focus();
                status("Tab between blanks. Enter places the field. Escape cancels.");
            } else {
                status("Click where this field belongs. Escape cancels.");
            }
        }
        return;
    }
    if let Some(blank) = target(&e, "[data-blank]") {
        if let Some(index) = blank
            .get_attribute("data-blank")
            .and_then(|n| n.parse().ok())
        {
            ui::choose_blank(index);
        }
        return;
    }
    if let Some(btn) = target(&e, "[data-placed]") {
        let from = ui::tool(&btn).and_then(|t| t.from);
        state(|s| s.selected = from);
        ui::paint();
        status("Drag this field to move it, or remove it.");
        return;
    }
    if target(&e, "#paper").is_some() {
        if let Some(tool) = state(|s| s.tool.clone()) {
            ui::drop_at(e.unchecked_ref(), tool);
        }
        return;
    }
    let Some(btn) = target(&e, "button") else {
        return;
    };
    match btn.id().as_str() {
        "upload" => id("file").click(),
        "close" => dialog().close(),
        "edit" | "request" | "help" => show_dialog(&btn.id()),
        "apply" => match paperrun_contract::parse_object(editor().value().as_bytes()) {
            Ok(v) => apply_data(v),
            Err(message) => text(&id("issue"), message),
        },
        "undo" => change(Change::Undo),
        "redo" => change(Change::Redo),
        "remove" => ui::remove(),
        "reset" => load("design"),
        "guides" | "plain" => {
            state(|s| {
                s.plain = btn.id() == "plain";
                s.tool = None;
                s.selected = None;
            });
            ui::paint();
        }
        "zoom" => {
            let fit = id("paper").class_list().toggle("fit").unwrap_or(false);
            text(&btn, if fit { "Fit width" } else { "Fit page" });
        }
        "prev" | "next" => {
            let page = state(|s| s.page.as_ref().map_or(1, |p| p.page));
            change(Change::Page(if btn.id() == "prev" {
                page.saturating_sub(1)
            } else {
                page + 1
            }));
        }
        "rows" => {
            let mut data = state(|s| s.doc.data.clone());
            if data["exhibits"].as_array().is_some_and(|v| v.len() == 40) {
                data["exhibits"] =
                    serde_json::from_str::<Value>(include_str!("../../examples/data.json"))
                        .expect("sample data")["exhibits"]
                        .take();
            } else {
                data["exhibits"] = Value::Array(
                    (1..=40)
                        .map(|i| {
                            json!({
                                "ref": format!("EX-{i:02}"),
                                "title": format!("Illustrative record {i:02}")
                            })
                        })
                        .collect(),
                );
            }
            apply_data(data);
        }
        _ => {}
    }
}
fn input(e: Event) {
    if state(|s| s.busy) {
        return;
    }
    let Some(node) = target(&e, "select,input") else {
        return;
    };
    match node.id().as_str() {
        "example" => load(&select("example").value()),
        "file" => {
            let input = node.unchecked_into::<HtmlInputElement>();
            if let Some(f) = input.files().and_then(|files| files.item(0)) {
                input.set_value("");
                if f.size() > 8_388_608.0 {
                    alert("Choose a Word file under 8 MiB.");
                    return;
                }
                change(Change::Open("custom".into(), Some((f.name(), f.into()))));
            }
        }
        "entity" => {
            let mut data = state(|s| s.doc.data.clone());
            data["investor"]["entity"] = json!(node.unchecked_into::<HtmlInputElement>().checked());
            apply_data(data);
        }
        "role" => {
            state(|s| s.tool = None);
            ui::paint();
        }
        _ => {}
    }
}

#[wasm_bindgen(start)]
pub fn start() {
    listen("click", click);
    listen("change", input);
    ui::drag_handlers();
    listen("keydown", |e| {
        if dialog().open() || state(|s| s.busy) {
            return;
        }
        let k = e.unchecked_into::<web_sys::KeyboardEvent>();
        match k.key().as_str() {
            "Escape" => {
                state(|s| {
                    s.tool = None;
                    s.selected = None;
                });
                id("menu").set_hidden(true);
                attr(&id("downloads"), "aria-expanded", "false");
                ui::paint();
            }
            "Delete" | "Backspace" => ui::remove(),
            "z" if k.ctrl_key() || k.meta_key() => {
                k.prevent_default();
                if k.shift_key() {
                    change(Change::Redo)
                } else {
                    change(Change::Undo)
                }
            }
            _ => {}
        }
    });
    load("design");
}
