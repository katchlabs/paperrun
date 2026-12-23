//! PDF conversion and post-layout verification using `docxide-pdf`'s display list.
//!
//! Failure scenarios guarded here:
//! - Excessive rendered DOCX or PDF output size (> 32 MiB)
//! - Page count outside 1..=100 or page dimensions outside 144..=1500 pt
//! - Missing signing target (active target absent from post-layout display list)
//! - Duplicate signing target or inactive/unexpected target appearing in layout
//! - Out-of-page signing target (extending past any page edge)
//! - Resized, clipped, or rotated/sheared signing target
//! - Overlapping signing targets on the same page
//! - Unresolved template delimiters (`{{` or `{%`) remaining in merged DOCX or laid-out PDF text
//! - Missing fonts and off-page text surfaced cleanly in `Rendered::warnings`

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{Cursor, Read};
use std::sync::OnceLock;

use docxide_pdf::display::{Image, ImageColorSpace, ImageFilter, Item, Matrix};
use docxide_pdf::{ConvertOptions, convert};
use flate2::read::ZlibDecoder;
use zip::ZipArchive;

use crate::Field;
use crate::error::Error;
use crate::limits::{
    MAX_OUTPUT_BYTES, MAX_PAGE_PT, MAX_PAGES, MIN_PAGE_PT, MIN_PAGES, PAGE_EDGE_TOLERANCE_PT,
    TARGET_ROTATION_TOLERANCE, TARGET_SIZE_TOLERANCE_PT,
};
use crate::package::{
    WML_NS, decode_utf8_xml, direct_paragraph_text, is_templated_word_part, parse_xml_strict,
};
use crate::syntax::{CompiledPlan, TargetSpec};

pub(crate) struct VerifiedLayout {
    pub pdf: Vec<u8>,
    pub fields: Vec<Field>,
    pub warnings: Vec<String>,
}

struct PlacedRect {
    left: f64,
    bottom: f64,
    right: f64,
    top: f64,
}

struct PageWalkContext<'a> {
    page_num: usize,
    page_w: f64,
    page_h: f64,
    marker_keys: &'a [Option<[u8; 12]>],
    plan: &'a CompiledPlan,
    active_targets: &'a HashMap<[u8; 12], usize>,
    seen_keys: &'a mut HashSet<[u8; 12]>,
    placed_on_page: Vec<PlacedRect>,
    fields: &'a mut Vec<Field>,
    page_text_compact: String,
    text_overflowed: bool,
}

const BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/LiberationSerif-Regular.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSerif-Bold.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSerif-Italic.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSerif-BoldItalic.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSans-Regular.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSans-Bold.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSans-Italic.ttf"),
    include_bytes!("../../../assets/fonts/LiberationSans-BoldItalic.ttf"),
];

/// Returns cached `docxide-pdf` conversion options with the bundled Liberation
/// Serif and Liberation Sans font faces preloaded, `display_list(true)` enabled,
/// desktop system fonts enabled for non-bundled families, and the on-disk font
/// cache disabled.
#[must_use]
pub fn convert_options() -> &'static ConvertOptions {
    static OPTIONS: OnceLock<ConvertOptions> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut opts = ConvertOptions::new()
            .display_list(true)
            .font_cache(false)
            .system_fonts(!cfg!(all(target_arch = "wasm32", target_os = "unknown")));
        for font_bytes in BUNDLED_FONTS {
            opts = opts.font(font_bytes.to_vec());
        }
        opts
    })
}

pub(crate) fn convert_and_verify(
    docx_bytes: &[u8],
    plan: &CompiledPlan,
    active_targets: &HashMap<[u8; 12], usize>,
) -> Result<VerifiedLayout, Error> {
    if docx_bytes.len() > MAX_OUTPUT_BYTES {
        return Err(Error::render(
            "Merged DOCX exceeds the 32 MiB output limit.",
        ));
    }

    verify_docx_has_no_unresolved_tags(docx_bytes)?;

    let conversion = convert(docx_bytes, convert_options())
        .map_err(|err| Error::layout(format!("PDF layout failed: {err}")))?;

    if conversion.pdf.len() > MAX_OUTPUT_BYTES {
        return Err(Error::layout(
            "Rendered PDF exceeds the 32 MiB output limit.",
        ));
    }

    let display = conversion
        .display
        .ok_or_else(|| Error::layout("PDF engine did not return a layout display list."))?;

    let (fields, mut warnings) = verify_display_list(&display, plan, active_targets)?;

    let missing_fonts: BTreeSet<&str> = conversion
        .missing_fonts
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    if !missing_fonts.is_empty() {
        let list: Vec<&str> = missing_fonts.into_iter().collect();
        warnings.push(format!("Missing fonts: {}", list.join(", ")));
    }

    Ok(VerifiedLayout {
        pdf: conversion.pdf,
        fields,
        warnings,
    })
}

fn verify_display_list(
    display: &docxide_pdf::display::Document,
    plan: &CompiledPlan,
    active_targets: &HashMap<[u8; 12], usize>,
) -> Result<(Vec<Field>, Vec<String>), Error> {
    if !(MIN_PAGES..=MAX_PAGES).contains(&display.pages.len()) {
        return Err(Error::layout(format!(
            "Rendered document has {} pages; allowed range is {MIN_PAGES}-{MAX_PAGES}.",
            display.pages.len()
        )));
    }

    let marker_keys: Vec<Option<[u8; 12]>> = display
        .images
        .iter()
        .map(|img| extract_marker_key(img, plan))
        .collect();

    let mut seen_keys = HashSet::with_capacity(active_targets.len());
    let mut fields = Vec::with_capacity(active_targets.len());
    let mut warnings = Vec::new();

    for (page_idx, page) in display.pages.iter().enumerate() {
        let page_num = page_idx + 1;
        let page_w = f64::from(page.width);
        let page_h = f64::from(page.height);
        if !page_w.is_finite()
            || !page_h.is_finite()
            || !(MIN_PAGE_PT..=MAX_PAGE_PT).contains(&page_w)
            || !(MIN_PAGE_PT..=MAX_PAGE_PT).contains(&page_h)
        {
            return Err(Error::layout(format!(
                "Unsupported page geometry on page {page_num}."
            )));
        }

        let mut ctx = PageWalkContext {
            page_num,
            page_w,
            page_h,
            marker_keys: &marker_keys,
            plan,
            active_targets,
            seen_keys: &mut seen_keys,
            placed_on_page: Vec::new(),
            fields: &mut fields,
            page_text_compact: String::new(),
            text_overflowed: false,
        };

        walk_items(&page.items, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], &mut ctx)?;

        if ctx.page_text_compact.contains("{{") || ctx.page_text_compact.contains("{%") {
            return Err(Error::layout(format!(
                "Unresolved template expression appeared on page {page_num}."
            )));
        }

        if ctx.text_overflowed {
            warnings.push(format!("Text extends past the edge of page {page_num}."));
        }
    }

    if seen_keys.len() != active_targets.len() {
        return Err(Error::layout(
            "Layout did not preserve every signing target.",
        ));
    }

    Ok((fields, warnings))
}

fn extract_marker_key(image: &Image, plan: &CompiledPlan) -> Option<[u8; 12]> {
    if (image.width, image.height) != (16, 8)
        || image.soft_mask.is_none()
        || image.color_space != ImageColorSpace::Rgb
        || image.bits_per_component != 8
    {
        return None;
    }

    let mut samples = [0u8; 16 * 8 * 3];
    match image.filter {
        ImageFilter::Flate => {
            let mut decoder = ZlibDecoder::new(image.data.as_slice());
            decoder.read_exact(&mut samples).ok()?;
        }
        ImageFilter::None => {
            let sample_len = samples.len();
            if image.data.len() < sample_len {
                return None;
            }
            samples.copy_from_slice(&image.data[..sample_len]);
        }
        _ => return None,
    }

    let mut key = [0u8; 12];
    key.copy_from_slice(&samples[..12]);

    // Verify all 32 repetitions match so a real 16x8 transparent user image cannot collide.
    if !samples.chunks_exact(12).all(|chunk| chunk == key) {
        return None;
    }

    if !plan.target_by_key.contains_key(&key) {
        return None;
    }

    Some(key)
}

fn compose([a, b, c, d, e, f]: Matrix, [u, v, w, x, y, z]: Matrix) -> Matrix {
    [
        a * u + c * v,
        b * u + d * v,
        a * w + c * x,
        b * w + d * x,
        a * y + c * z + e,
        b * y + d * z + f,
    ]
}

fn walk_items(
    items: &[Item],
    mut matrix: Matrix,
    ctx: &mut PageWalkContext<'_>,
) -> Result<(), Error> {
    for item in items {
        match item {
            Item::Group(group) => walk_items(group, matrix, ctx)?,
            Item::Transform(m) => matrix = compose(matrix, *m),
            Item::Image(idx) => {
                if let Some(Some(key)) = ctx.marker_keys.get(*idx) {
                    record_target(*key, matrix, ctx)?;
                }
            }
            Item::Text(run) => {
                let run_m = compose(matrix, run.matrix);
                let mut max_x_text = 0.0_f64;
                for glyph in &run.glyphs {
                    for ch in glyph.text.chars() {
                        if !ch.is_whitespace() {
                            ctx.page_text_compact.push(ch);
                        }
                    }
                    let adv = f64::from(glyph.advance) * f64::from(run.size) / 1000.0
                        * f64::from(run.horizontal_scaling);
                    let gx_end = f64::from(glyph.x) + adv;
                    if gx_end > max_x_text {
                        max_x_text = gx_end;
                    }
                }
                if !run.glyphs.is_empty() && !ctx.text_overflowed {
                    let x0 = f64::from(run_m[4]);
                    let y0 = f64::from(run_m[5]);
                    let x1 = f64::from(run_m[0]) * max_x_text + f64::from(run_m[4]);
                    let y1 = f64::from(run_m[1]) * max_x_text + f64::from(run_m[5]);
                    let min_x = x0.min(x1);
                    let max_x = x0.max(x1);
                    let min_y = y0.min(y1);
                    let max_y = y0.max(y1);
                    let margin = 2.0;
                    if min_x < -margin
                        || max_x > ctx.page_w + margin
                        || min_y < -margin
                        || max_y > ctx.page_h + margin
                    {
                        ctx.text_overflowed = true;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn record_target(
    key: [u8; 12],
    matrix: Matrix,
    ctx: &mut PageWalkContext<'_>,
) -> Result<(), Error> {
    let Some(&target_idx) = ctx.active_targets.get(&key) else {
        return Err(Error::layout(
            "An inactive or unexpected signing target appeared in the layout.",
        ));
    };

    if !ctx.seen_keys.insert(key) {
        return Err(Error::layout(
            "A signing target appeared more than once in the layout.",
        ));
    }

    let spec: &TargetSpec = &ctx.plan.targets[target_idx];
    let [a, b, c, d, e, f] = matrix;
    if !matrix.iter().all(|v| v.is_finite()) {
        return Err(Error::layout(
            "A signing target has non-finite layout coordinates.",
        ));
    }

    if f64::from(b).abs() > TARGET_ROTATION_TOLERANCE
        || f64::from(c).abs() > TARGET_ROTATION_TOLERANCE
        || a <= 0.0
        || d <= 0.0
    {
        return Err(Error::layout(format!(
            "The {} {} target on page {} was rotated or inverted during layout.",
            spec.role,
            spec.kind.as_upper().to_ascii_lowercase(),
            ctx.page_num
        )));
    }

    let left = f64::from(e);
    let bottom = f64::from(f);
    let width_pt = f64::from(a);
    let height_pt = f64::from(d);
    let right = left + width_pt;
    let top = bottom + height_pt;

    if (width_pt - f64::from(spec.width_pt)).abs() > TARGET_SIZE_TOLERANCE_PT
        || (height_pt - f64::from(spec.height_pt)).abs() > TARGET_SIZE_TOLERANCE_PT
    {
        return Err(Error::layout(format!(
            "The {} {} target on page {} was resized or clipped during layout.",
            spec.role,
            spec.kind.as_upper().to_ascii_lowercase(),
            ctx.page_num
        )));
    }

    if left < -PAGE_EDGE_TOLERANCE_PT
        || bottom < -PAGE_EDGE_TOLERANCE_PT
        || right > ctx.page_w + PAGE_EDGE_TOLERANCE_PT
        || top > ctx.page_h + PAGE_EDGE_TOLERANCE_PT
    {
        return Err(Error::layout(format!(
            "The {} {} target extends outside page {}.",
            spec.role,
            spec.kind.as_upper().to_ascii_lowercase(),
            ctx.page_num
        )));
    }

    for existing in &ctx.placed_on_page {
        if right > existing.left
            && left < existing.right
            && top > existing.bottom
            && bottom < existing.top
        {
            return Err(Error::layout(format!(
                "Overlapping signing targets detected on page {}.",
                ctx.page_num
            )));
        }
    }

    ctx.placed_on_page.push(PlacedRect {
        left,
        bottom,
        right,
        top,
    });

    let x = (100.0 * left / ctx.page_w).clamp(0.0, 100.0);
    let y = (100.0 * (ctx.page_h - top) / ctx.page_h).clamp(0.0, 100.0);
    let width = (100.0 * width_pt / ctx.page_w).clamp(0.0, 100.0);
    let height = (100.0 * height_pt / ctx.page_h).clamp(0.0, 100.0);

    ctx.fields.push(Field {
        role: spec.role.clone(),
        kind: spec.kind.as_upper().to_owned(),
        page: ctx.page_num,
        x,
        y,
        width,
        height,
    });

    Ok(())
}

fn verify_docx_has_no_unresolved_tags(docx_bytes: &[u8]) -> Result<(), Error> {
    let mut archive = ZipArchive::new(Cursor::new(docx_bytes))
        .map_err(|_| Error::render("Merged output is not a valid DOCX archive."))?;

    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|_| Error::render("Failed to inspect merged DOCX output."))?;
        let name = file
            .name()
            .map_err(|_| Error::render("Failed to inspect merged DOCX output."))?
            .into_owned();
        if !is_templated_word_part(&name) {
            continue;
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|_| Error::render("Failed to read merged DOCX XML part."))?;
        let xml = decode_utf8_xml(&bytes)?;
        let doc = parse_xml_strict(xml)?;
        for node in doc.descendants() {
            if !node.has_tag_name((WML_NS, "p")) {
                continue;
            }
            let text = direct_paragraph_text(node);
            if text.contains("{{") || text.contains("{%") {
                return Err(Error::render(format!(
                    "An unresolved template expression remained in {name}."
                )));
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::{TargetKind, TargetSpec};

    #[test]
    fn verify_display_list_rejects_missing_active_target() {
        let key = [0xAB; 12];
        let mut target_by_key = HashMap::new();
        target_by_key.insert(key, 0);
        let plan = CompiledPlan {
            part_nodes: Vec::new(),
            example: serde_json::json!({}),
            targets: vec![TargetSpec {
                key,
                role: "investor".to_owned(),
                kind: TargetKind::Signature,
                width_pt: 200,
                height_pt: 40,
                para_range: 0..0,
                ppr_range: None,
                spacing_range: None,
                w_prefix: "w".to_owned(),
            }],
            target_by_key: target_by_key.clone(),
            has_textbox_tags: false,
        };

        let mut display = docxide_pdf::display::Document::default();
        let mut page = docxide_pdf::display::Page::default();
        page.width = 612.0;
        page.height = 792.0;
        display.pages.push(page);

        let err = verify_display_list(&display, &plan, &target_by_key)
            .expect_err("missing active target must fail");
        assert_eq!(err.category(), "layout");
        assert!(err.to_string().contains("signing target"));
    }
}
