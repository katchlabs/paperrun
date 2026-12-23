//! Shared, side-effect free API for the CLI and worker processes.
use std::{
    io::{Cursor, Write},
    time::Instant,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, vello_cpu::color::palette::css::WHITE,
};
use paperrun_contract::{Manifest, Mapping, PageSize, Preview};
use paperrun_core::{Rendered, Template};
use serde_json::json;
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    author,
    protocol::{Action, DOCX_LIMIT, Failure, Format, Request, Result, digest},
};

#[derive(Default)]
pub struct Engine {
    /// No global cache, user data, generated files or network access.
    cached: Option<(String, Template)>,
}

fn encode(v: &impl serde::Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(|_| Failure::internal())
}
fn rejected(e: paperrun_core::Error) -> Failure {
    Failure::new("document_rejected", e.to_string())
}

impl Engine {
    fn compile(&mut self, raw: &[u8]) -> Result<&Template> {
        if raw.len() > DOCX_LIMIT {
            return Err(Failure::limit());
        }
        let hash = digest(raw);
        if self.cached.as_ref().is_none_or(|(id, _)| id != &hash) {
            let compiled = Template::compile(raw).map_err(rejected)?;
            self.cached = Some((hash, compiled));
        }
        self.cached
            .as_ref()
            .map(|(_, t)| t)
            .ok_or_else(Failure::internal)
    }
    pub fn execute(&mut self, raw: &[u8], request: Request) -> Result<Vec<u8>> {
        let start = Instant::now();
        let template = self.compile(raw)?;
        if matches!(request.action, Action::Inspect) {
            return encode(&json!({
                "sourceSha256": digest(raw),
                "example": template.example(),
                "targets": template.targets(),
                "paragraphs": author::inspect(raw)?,
            }));
        }
        let mapping = request
            .mapping
            .map(serde_json::from_value::<Mapping>)
            .transpose()
            .map_err(|_| {
                Failure::invalid(
                    "Invalid mapping. Inspect the DOCX for the expected offsets and sourceSha256.",
                )
            })?;
        let prepared = mapping
            .as_ref()
            .map(|m| author::prepare(raw, m))
            .transpose()?;
        let source = prepared.as_deref().unwrap_or(raw);
        let template = if prepared.is_some() {
            self.compile(source)?
        } else {
            template
        };
        if matches!(request.action, Action::Prepare) {
            return prepared.ok_or_else(|| Failure::invalid("The mapping part is required."));
        }
        let result = template.render(&request.data).map_err(rejected)?;
        let render_ms = start.elapsed().as_secs_f64() * 1000.0;
        let preview = if let Action::Preview { page } = request.action {
            Some(page)
        } else {
            None
        };
        let (pages, bitmap) = audit(&result, preview)?;
        let Rendered {
            docx,
            pdf,
            fields,
            warnings,
        } = result;
        let manifest = Manifest {
            schema_version: 1,
            engine: concat!(env!("CARGO_PKG_NAME"), "/", env!("CARGO_PKG_VERSION")).into(),
            template_sha256: digest(source),
            input_sha256: digest(&encode(&request.data)?),
            pdf_sha256: digest(&pdf),
            docx_sha256: digest(&docx),
            fields,
            warnings,
            pages,
        };
        match request.action {
            Action::Render(Format::Pdf) => Ok(pdf),
            Action::Render(Format::Docx) => Ok(docx),
            Action::Render(Format::Manifest) => encode(&manifest),
            Action::Render(Format::Bundle) => bundle(&docx, &pdf, &encode(&manifest)?),
            Action::Preview { page } => {
                let png = bitmap.ok_or_else(Failure::internal)?;
                let map = if mapping.is_some() || template.example() == json!({}) {
                    crate::trace::geometry(raw, &docx, page, mapping.as_ref(), &request.data)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                encode(&Preview {
                    manifest,
                    page,
                    image: STANDARD.encode(png),
                    render_ms,
                    regions: map,
                })
            }
            _ => Err(Failure::internal()),
        }
    }
}

fn bundle(docx: &[u8], pdf: &[u8], manifest: &[u8]) -> Result<Vec<u8>> {
    let mut output = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("document.docx", docx),
        ("document.pdf", pdf),
        ("manifest.json", manifest),
    ] {
        output
            .start_file(
                name,
                SimpleFileOptions::default()
                    .last_modified_time(zip::DateTime::default())
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(|_| Failure::internal())?;
        output.write_all(bytes).map_err(|_| Failure::internal())?;
    }
    Ok(output
        .finish()
        .map_err(|_| Failure::internal())?
        .into_inner())
}

/// Independently decode actual PDF bytes. Reject rather than silently clipping
/// a target or signing over text. Work one page at a time, including on CLI.
fn audit(doc: &Rendered, preview: Option<usize>) -> Result<(Vec<PageSize>, Option<Vec<u8>>)> {
    let pdf = Pdf::new(doc.pdf.clone()).map_err(|_| Failure::internal())?;
    let count = pdf.pages().len();
    if count == 0 || count > 100 {
        return Err(Failure::limit());
    }
    if preview.is_some_and(|n| n == 0 || n > count) {
        return Err(Failure::invalid("Page number is outside the document."));
    }
    if doc.fields.iter().any(|f| f.page == 0 || f.page > count) {
        return Err(Failure::invalid("Signing page is missing."));
    }
    let mut dimensions = Vec::new();
    let mut bitmap = None;
    let cache = RenderCache::new();
    let settings = InterpreterSettings::default();
    for (index, page) in pdf.pages().iter().enumerate() {
        let (w, h) = page.render_dimensions();
        if !(144.0..=1501.0).contains(&w) || !(144.0..=1501.0).contains(&h) {
            return Err(Failure::limit());
        }
        dimensions.push(PageSize {
            width: w.into(),
            height: h.into(),
        });
        let requested = preview == Some(index + 1);
        let targets: Vec<_> = doc.fields.iter().filter(|f| f.page == index + 1).collect();
        if !requested && targets.is_empty() {
            continue;
        }
        let pixmap = hayro::render(
            page,
            &cache,
            &settings,
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: 1.5,
                y_scale: 1.5,
                bg_color: WHITE,
            },
        );
        let width = usize::from(pixmap.width());
        let height = usize::from(pixmap.height());
        for field in targets {
            let x = |n: f64| ((n * width as f64 / 100.0).round() as usize).min(width);
            let y = |n: f64| ((n * height as f64 / 100.0).round() as usize).min(height);
            let left = x(field.x);
            let right = x(field.x + field.width);
            let top = y(field.y);
            let bottom = y(field.y + field.height);
            if right <= left + 2 || bottom <= top + 2 {
                return Err(Failure::invalid("Empty signing target."));
            }
            let ink = (top + 1..bottom - 1).any(|row| {
                let pixels = pixmap.data_as_u8_slice();
                pixels[4 * (row * width + left + 1)..4 * (row * width + right - 1)]
                    .chunks_exact(4)
                    .any(|p| p[..3].iter().any(|v| *v < 247))
            });
            if ink {
                return Err(Failure::new(
                    "target_obstructed",
                    format!(
                        "Reserve white space for the {} on page {}.",
                        field.kind, field.page
                    ),
                ));
            }
        }
        if requested {
            bitmap = Some(pixmap.into_png().map_err(|_| Failure::internal())?);
        }
    }
    Ok((dimensions, bitmap))
}
