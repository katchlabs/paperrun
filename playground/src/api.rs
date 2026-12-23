use crate::{
    element,
    model::{Document, Preview},
    window,
};
use js_sys::Array;
use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, FormData, HtmlAnchorElement, RequestInit, Response, Url};

pub type Result<T> = std::result::Result<T, String>;

fn failure(_: JsValue) -> String {
    "Local server unavailable. Check the terminal and try again.".into()
}

async fn request(url: &str, form: Option<FormData>) -> Result<Response> {
    let init = RequestInit::new();
    if let Some(body) = form {
        init.set_method("POST");
        init.set_body(&body);
    }
    let response = JsFuture::from(window().fetch_with_str_and_init(url, &init))
        .await
        .map_err(failure)?
        .dyn_into::<Response>()
        .map_err(failure)?;
    if response.ok() {
        return Ok(response);
    }
    let message = read_text(response).await?;
    if let Ok(value) = serde_json::from_str::<Value>(&message)
        && let Some(msg) = value["message"].as_str()
    {
        return Err(msg.to_owned());
    }
    Err("Request failed. Check the document and input limits.".into())
}

async fn read_text(r: Response) -> Result<String> {
    JsFuture::from(r.text().map_err(failure)?)
        .await
        .map_err(failure)?
        .as_string()
        .ok_or_else(|| "Invalid text response.".into())
}
async fn read_bytes(r: Response) -> Result<Blob> {
    JsFuture::from(r.blob().map_err(failure)?)
        .await
        .map_err(failure)?
        .dyn_into()
        .map_err(failure)
}
fn upload(file: &Blob) -> Result<FormData> {
    let form = FormData::new().map_err(failure)?;
    form.append_with_blob_and_filename("template", file, "input.docx")
        .map_err(failure)?;
    Ok(form)
}
fn parts(doc: &Document, data: bool) -> Result<FormData> {
    let form = upload(doc.file.as_ref().ok_or("Open a document first.")?)?;
    if data {
        form.append_with_str("data", &doc.data.to_string())
            .map_err(failure)?;
    }
    if let Some(plan) = doc.mapping() {
        form.append_with_str("mapping", &plan).map_err(failure)?;
    }
    Ok(form)
}

pub async fn open(mode: String, file: Option<(String, Blob)>) -> Result<Document> {
    let (name, bytes) = match file {
        Some(pair) => pair,
        None => {
            let kind = if mode == "design" {
                "untagged"
            } else {
                "template"
            };
            let name = format!("{kind}.docx");
            let bytes = read_bytes(request(&format!("/examples/{name}"), None).await?).await?;
            (name, bytes)
        }
    };
    let info = request("/v1/inspect", Some(upload(&bytes)?)).await?;
    let info: Value = serde_json::from_str(&read_text(info).await?)
        .map_err(|_| "Could not inspect the template.")?;
    let tagged = info["example"] != serde_json::json!({})
        || info["targets"].as_array().is_some_and(|t| !t.is_empty());
    let data = if tagged && mode == "custom" {
        info["example"].clone()
    } else {
        let uri = if mode == "merge" {
            "/examples/data.json"
        } else {
            "/examples/terms.json"
        };
        serde_json::from_str(&read_text(request(uri, None).await?).await?)
            .map_err(|_| "Sample data is unavailable.")?
    };
    Ok(Document {
        file: Some(bytes),
        name,
        mode,
        tagged,
        data,
        digest: info["sourceSha256"]
            .as_str()
            .ok_or("Missing source digest")?
            .into(),
        edits: vec![],
    })
}

pub async fn preview(doc: &Document, page: usize) -> Result<Preview> {
    let r = request(&format!("/v1/preview?page={page}"), Some(parts(doc, true)?)).await?;
    serde_json::from_str(&read_text(r).await?)
        .map_err(|_| "The preview response was invalid.".into())
}

fn blob(text: &str) -> Result<Blob> {
    let strings = Array::new();
    strings.push(&JsValue::from_str(text));
    Blob::new_with_str_sequence(&strings).map_err(failure)
}

pub async fn save(doc: &Document, kind: &str) -> Result<()> {
    let (filename, file) = match kind {
        "template" => {
            let template = if doc.edits.is_empty() {
                doc.file.clone().ok_or("Missing source")?
            } else {
                read_bytes(request("/v1/prepare", Some(parts(doc, false)?)).await?).await?
            };
            ("template.docx", template)
        }
        "mapping" => (
            "placements.json",
            blob(&doc.mapping().ok_or("Place a field first.")?)?,
        ),
        "inputs" => (
            "data.json",
            blob(&serde_json::to_string_pretty(&doc.data).map_err(|_| "Invalid data")?)?,
        ),
        _ => {
            let name = match kind {
                "docx" => "document.docx",
                "pdf" => "document.pdf",
                "manifest" => "manifest.json",
                "bundle" => "result.zip",
                _ => return Err("Unknown output.".into()),
            };
            (
                name,
                read_bytes(
                    request(
                        &format!("/v1/render?format={kind}"),
                        Some(parts(doc, true)?),
                    )
                    .await?,
                )
                .await?,
            )
        }
    };
    let link = element("a", "").unchecked_into::<HtmlAnchorElement>();
    let url = Url::create_object_url_with_blob(&file).map_err(failure)?;
    link.set_href(&url);
    link.set_download(filename);
    link.click();
    Url::revoke_object_url(&url).map_err(failure)?;
    Ok(())
}
