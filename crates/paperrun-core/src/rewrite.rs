//! Lossless OOXML rewriting for signing-target spacer installation and floating text-box merging.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::ops::Range;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::Error;
use crate::package::{
    CT_NS, REL_NS, WML_NS, decode_utf8_xml, is_header_or_footer_or_body, is_templated_word_part,
    parse_xml_strict,
};
use crate::syntax::{TargetSpec, is_valid_path};

const EMUS_PER_PT: u64 = 12_700;
const IMAGE_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image";

/// Installs transparent 16x8 PNG signing spacers into `word/document.xml`, coalesces
/// split-run template tags into single `<w:t>` runs (avoiding upstream multi-run pruning
/// shifts when a paragraph holds multiple placeholders), registers media parts,
/// relationships, and PNG content type, and returns the prepared DOCX bytes.
pub(crate) fn prepare_package(
    entries: &[(String, Vec<u8>)],
    targets: &[TargetSpec],
) -> Result<Vec<u8>, Error> {
    let existing_names: HashSet<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    let mut updated_entries: Vec<(String, Vec<u8>)> =
        Vec::with_capacity(entries.len() + targets.len() + 1);

    let mut media_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(targets.len());
    let mut rel_targets: Vec<(String, String)> = Vec::with_capacity(targets.len());

    if !targets.is_empty() {
        let existing_rels_bytes = entries
            .iter()
            .find(|(n, _)| n == "word/_rels/document.xml.rels")
            .map(|(_, b)| b.as_slice());
        let mut used_rel_ids = collect_existing_rel_ids(existing_rels_bytes)?;

        let mut next_rel_num = 1usize;
        for (idx, target) in targets.iter().enumerate() {
            let key_hex = hex_encode(&target.key);
            let mut suffix = 0usize;
            let filename = loop {
                let candidate = if suffix == 0 {
                    format!("merge_target_{idx}_{}.png", &key_hex[..8])
                } else {
                    format!("merge_target_{idx}_{}_{suffix}.png", &key_hex[..8])
                };
                let full_path = format!("word/media/{candidate}");
                if !existing_names.contains(full_path.as_str())
                    && !media_files.iter().any(|(p, _)| p == &full_path)
                {
                    break candidate;
                }
                suffix += 1;
            };

            let rel_id = loop {
                let candidate = format!("rIdMergeTarget{next_rel_num}");
                next_rel_num += 1;
                if used_rel_ids.insert(candidate.clone()) {
                    break candidate;
                }
            };

            let png_bytes = encode_marker_png(&target.key)?;
            media_files.push((format!("word/media/{filename}"), png_bytes));
            rel_targets.push((rel_id, format!("media/{filename}")));
        }
    }

    let mut saw_rels = false;

    for (name, bytes) in entries {
        if name == "word/document.xml" {
            let with_targets = if targets.is_empty() {
                bytes.clone()
            } else {
                rewrite_document_with_targets(bytes, targets, &rel_targets)?
            };
            let coalesced = coalesce_split_tags_in_part(&with_targets)?;
            updated_entries.push((name.clone(), coalesced));
        } else if !targets.is_empty() && name == "word/_rels/document.xml.rels" {
            saw_rels = true;
            let rewritten = append_image_relationships(Some(bytes.as_slice()), &rel_targets)?;
            updated_entries.push((name.clone(), rewritten));
        } else if !targets.is_empty() && name == "[Content_Types].xml" {
            let rewritten = ensure_png_content_type(bytes)?;
            updated_entries.push((name.clone(), rewritten));
        } else if is_templated_word_part(name) {
            let coalesced = coalesce_split_tags_in_part(bytes)?;
            updated_entries.push((name.clone(), coalesced));
        } else {
            updated_entries.push((name.clone(), bytes.clone()));
        }
    }

    if !targets.is_empty() && !saw_rels {
        let created = append_image_relationships(None, &rel_targets)?;
        updated_entries.push(("word/_rels/document.xml.rels".to_owned(), created));
    }

    updated_entries.extend(media_files);
    write_zip_entries(&updated_entries)
}

/// Coalesces any `{{...}}` or `{%...%}` tag split across multiple `<w:t>` runs inside a
/// paragraph (outside floating text boxes) into the first `<w:t>` of that tag so each tag
/// occupies a single XML text node.
fn coalesce_split_tags_in_part(xml_bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let xml = decode_utf8_xml(xml_bytes)?;
    if !xml.contains("{{") && !xml.contains("{%") {
        return Ok(xml_bytes.to_vec());
    }

    let doc = parse_xml_strict(xml)?;
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();

    for node in doc.descendants() {
        if !node.has_tag_name((WML_NS, "p")) {
            continue;
        }
        if node
            .ancestors()
            .skip(1)
            .any(|a| a.has_tag_name((WML_NS, "txbxContent")))
        {
            continue;
        }

        let mut t_nodes = Vec::new();
        for desc in node.descendants() {
            if !desc.has_tag_name((WML_NS, "t")) {
                continue;
            }
            let nearest_p = desc
                .ancestors()
                .skip(1)
                .find(|a| a.has_tag_name((WML_NS, "p")));
            if nearest_p == Some(node) {
                t_nodes.push(desc);
            }
        }
        if t_nodes.len() < 2 {
            continue;
        }

        let mut texts: Vec<String> = t_nodes
            .iter()
            .map(|n| n.text().unwrap_or("").to_owned())
            .collect();
        let full_text: String = texts.concat();
        if !full_text.contains("{{") && !full_text.contains("{%") {
            continue;
        }

        let spans = find_all_tag_spans(&full_text);
        if spans.is_empty() {
            continue;
        }

        let run_spans = compute_run_spans(&texts);
        let split_spans: Vec<(usize, usize)> = spans
            .into_iter()
            .filter(|&(start, end)| tag_spans_multiple_runs(start, end, &run_spans))
            .collect();
        if split_spans.is_empty() {
            continue;
        }

        let mut changed = vec![false; texts.len()];
        for (start, end) in split_spans.into_iter().rev() {
            let tag_text = &full_text[start..end];
            replace_range_across_runs(&mut texts, &mut changed, start, end, tag_text);
        }

        for ((t_node, new_text), did_change) in t_nodes.iter().zip(texts).zip(changed) {
            if !did_change {
                continue;
            }
            let tag_name = extract_full_tag_name(xml, t_node.range());
            let escaped = escape_xml_text(&new_text);
            edits.push((
                t_node.range(),
                format!("<{tag_name} xml:space=\"preserve\">{escaped}</{tag_name}>"),
            ));
        }
    }

    if edits.is_empty() {
        return Ok(xml_bytes.to_vec());
    }

    let rewritten = apply_byte_edits(xml, edits)?;
    Ok(rewritten.into_bytes())
}

fn find_all_tag_spans(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let rest = &text[pos..];
        let next_var = rest.find("{{");
        let next_ctrl = rest.find("{%");
        let (rel, close) = match (next_var, next_ctrl) {
            (Some(v), Some(c)) if v < c => (v, "}}"),
            (Some(_), Some(c)) => (c, "%}"),
            (Some(v), None) => (v, "}}"),
            (None, Some(c)) => (c, "%}"),
            (None, None) => break,
        };
        let start = pos + rel;
        let inner_start = start + 2;
        let Some(close_rel) = text[inner_start..].find(close) else {
            break;
        };
        let end = inner_start + close_rel + 2;
        out.push((start, end));
        pos = end;
    }
    out
}

fn compute_run_spans(runs: &[String]) -> Vec<(usize, usize)> {
    let mut spans = Vec::with_capacity(runs.len());
    let mut pos = 0usize;
    for r in runs {
        let end = pos + r.len();
        spans.push((pos, end));
        pos = end;
    }
    spans
}

fn tag_spans_multiple_runs(start: usize, end: usize, run_spans: &[(usize, usize)]) -> bool {
    let mut touched = 0usize;
    for &(r_start, r_end) in run_spans {
        if start < r_end && r_start < end {
            touched += 1;
            if touched > 1 {
                return true;
            }
        }
    }
    false
}

/// Replaces simple scalar `{{path}}` tags inside `<w:txbxContent>` floating text boxes
/// across `word/document.xml`, `word/header*.xml`, and `word/footer*.xml`.
pub(crate) fn fill_textboxes(
    docx_bytes: &[u8],
    values: &HashMap<String, String>,
) -> Result<Vec<u8>, Error> {
    let mut archive = ZipArchive::new(Cursor::new(docx_bytes))
        .map_err(|_| Error::render("Failed to read prepared DOCX archive."))?;

    let mut entries = Vec::with_capacity(archive.len());
    let mut any_changed = false;

    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|_| Error::render("Failed to read entry from prepared DOCX archive."))?;
        let name = file
            .name()
            .map_err(|_| Error::render("Failed to read entry name from prepared DOCX archive."))?
            .into_owned();
        let mut bytes = Vec::with_capacity(file.size().min(1024 * 1024) as usize);
        file.read_to_end(&mut bytes)
            .map_err(|_| Error::render("Failed to decompress prepared DOCX entry."))?;

        if is_header_or_footer_or_body(&name)
            && let Some(rewritten) = rewrite_part_textboxes(&bytes, values)?
        {
            any_changed = true;
            entries.push((name, rewritten));
        } else {
            entries.push((name, bytes));
        }
    }

    if !any_changed {
        return Ok(docx_bytes.to_vec());
    }

    write_zip_entries(&entries)
}

fn rewrite_part_textboxes(
    xml_bytes: &[u8],
    values: &HashMap<String, String>,
) -> Result<Option<Vec<u8>>, Error> {
    let xml = decode_utf8_xml(xml_bytes)?;
    if !xml.contains("txbxContent") || !xml.contains("{{") {
        return Ok(None);
    }

    let doc = parse_xml_strict(xml)?;
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();

    for node in doc.descendants() {
        if !node.has_tag_name((WML_NS, "p")) {
            continue;
        }
        let in_txbx = node
            .ancestors()
            .skip(1)
            .any(|a| a.has_tag_name((WML_NS, "txbxContent")));
        if !in_txbx {
            continue;
        }

        let mut t_nodes = Vec::new();
        for desc in node.descendants() {
            if !desc.has_tag_name((WML_NS, "t")) {
                continue;
            }
            let nearest_p = desc
                .ancestors()
                .skip(1)
                .find(|a| a.has_tag_name((WML_NS, "p")));
            if nearest_p == Some(node) {
                t_nodes.push(desc);
            }
        }
        if t_nodes.is_empty() {
            continue;
        }

        let mut texts: Vec<String> = t_nodes
            .iter()
            .map(|n| n.text().unwrap_or("").to_owned())
            .collect();
        let full_text: String = texts.concat();
        if !full_text.contains("{{") {
            continue;
        }

        let matches = find_scalar_matches(&full_text);
        if matches.is_empty() {
            continue;
        }

        let mut changed = vec![false; texts.len()];
        for (start, end, path) in matches.into_iter().rev() {
            let replacement = values.get(&path).map(String::as_str).unwrap_or("");
            replace_range_across_runs(&mut texts, &mut changed, start, end, replacement);
        }

        for ((t_node, new_text), did_change) in t_nodes.iter().zip(texts).zip(changed) {
            if !did_change {
                continue;
            }
            let tag_name = extract_full_tag_name(xml, t_node.range());
            let escaped = escape_xml_text(&new_text);
            edits.push((
                t_node.range(),
                format!("<{tag_name} xml:space=\"preserve\">{escaped}</{tag_name}>"),
            ));
        }
    }

    if edits.is_empty() {
        return Ok(None);
    }

    let rewritten = apply_byte_edits(xml, edits)?;
    Ok(Some(rewritten.into_bytes()))
}

fn find_scalar_matches(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = text[pos..].find("{{") {
        let start = pos + rel;
        let inner_start = start + 2;
        let Some(close_rel) = text[inner_start..].find("}}") else {
            break;
        };
        let inner = text[inner_start..inner_start + close_rel].trim();
        let end = inner_start + close_rel + 2;
        if is_valid_path(inner) {
            out.push((start, end, inner.to_owned()));
        }
        pos = end;
    }
    out
}

fn replace_range_across_runs(
    runs: &mut [String],
    changed: &mut [bool],
    start: usize,
    end: usize,
    replacement: &str,
) {
    let mut pos = 0usize;
    for (idx, run) in runs.iter_mut().enumerate() {
        let len = run.len();
        let stop = pos + len;
        if start < stop && pos < end {
            let prefix_end = start.saturating_sub(pos).min(len);
            let suffix_start = end.saturating_sub(pos).min(len);
            let mut updated =
                String::with_capacity(prefix_end + replacement.len() + (len - suffix_start));
            updated.push_str(&run[..prefix_end]);
            if pos <= start && start < stop {
                updated.push_str(replacement);
            }
            updated.push_str(&run[suffix_start..]);
            *run = updated;
            changed[idx] = true;
        }
        pos = stop;
    }
}

fn rewrite_document_with_targets(
    xml_bytes: &[u8],
    targets: &[TargetSpec],
    rel_targets: &[(String, String)],
) -> Result<Vec<u8>, Error> {
    let xml = decode_utf8_xml(xml_bytes)?;
    let doc = parse_xml_strict(xml)?;

    // Choose drawing IDs higher than any numeric id attribute already present in document.xml.
    let mut next_drawing_id: u64 = 100_000;
    for node in doc.descendants() {
        if let Some(id_val) = node.attribute("id")
            && let Ok(n) = id_val.parse::<u64>()
        {
            next_drawing_id = next_drawing_id.max(n.saturating_add(1));
        }
    }

    let mut edits = Vec::with_capacity(targets.len());

    for (idx, (target, (rel_id, rel_path))) in targets.iter().zip(rel_targets).enumerate() {
        let para_slice = xml.get(target.para_range.clone()).ok_or_else(|| {
            Error::invalid_template("Failed to locate signing target paragraph in document XML.")
        })?;
        let Some(open_end) = para_slice.find('>') else {
            return Err(Error::invalid_template(
                "Malformed paragraph tag around signing target.",
            ));
        };
        let open_tag = &para_slice[..=open_end];
        let wp = if target.w_prefix.is_empty() {
            String::new()
        } else {
            format!("{}:", target.w_prefix)
        };

        let ppr_xml = build_ppr_with_single_spacing(xml, target, &wp)?;

        let doc_pr_id = next_drawing_id;
        next_drawing_id = next_drawing_id.saturating_add(1);
        let pic_id = next_drawing_id;
        next_drawing_id = next_drawing_id.saturating_add(1);

        let cx = u64::from(target.width_pt) * EMUS_PER_PT;
        let cy = u64::from(target.height_pt) * EMUS_PER_PT;
        let pic_name = rel_path.strip_prefix("media/").unwrap_or(rel_path);

        let drawing_run = format!(
            "<{wp}r><{wp}drawing>\
            <wp:inline xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
            <wp:extent cx=\"{cx}\" cy=\"{cy}\"/>\
            <wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/>\
            <wp:docPr id=\"{doc_pr_id}\" name=\"SigningTarget{idx}\"/>\
            <wp:cNvGraphicFramePr>\
            <a:graphicFrameLocks xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" noChangeAspect=\"1\"/>\
            </wp:cNvGraphicFramePr>\
            <a:graphic xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
            <a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
            <pic:pic xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
            <pic:nvPicPr>\
            <pic:cNvPr id=\"{pic_id}\" name=\"{pic_name}\"/>\
            <pic:cNvPicPr/>\
            </pic:nvPicPr>\
            <pic:blipFill>\
            <a:blip xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" r:embed=\"{rel_id}\"/>\
            <a:stretch><a:fillRect/></a:stretch>\
            </pic:blipFill>\
            <pic:spPr>\
            <a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
            <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>\
            </pic:spPr>\
            </pic:pic>\
            </a:graphicData>\
            </a:graphic>\
            </wp:inline>\
            </{wp}drawing></{wp}r>"
        );

        let replacement = format!("{open_tag}{ppr_xml}{drawing_run}</{wp}p>");
        edits.push((target.para_range.clone(), replacement));
    }

    let rewritten = apply_byte_edits(xml, edits)?;
    Ok(rewritten.into_bytes())
}

fn build_ppr_with_single_spacing(
    xml: &str,
    target: &TargetSpec,
    wp: &str,
) -> Result<String, Error> {
    let default_spacing = format!("<{wp}spacing {wp}line=\"240\" {wp}lineRule=\"auto\"/>");
    let Some(ppr_range) = &target.ppr_range else {
        return Ok(format!("<{wp}pPr>{default_spacing}</{wp}pPr>"));
    };

    let ppr_slice = xml.get(ppr_range.clone()).ok_or_else(|| {
        Error::invalid_template("Failed to locate paragraph properties for signing target.")
    })?;

    if let Some(sp_range) = &target.spacing_range {
        let sp_slice = xml.get(sp_range.clone()).ok_or_else(|| {
            Error::invalid_template("Failed to locate paragraph spacing for signing target.")
        })?;
        let updated_spacing = rewrite_spacing_element(sp_slice, wp);
        let rel_start = sp_range.start.saturating_sub(ppr_range.start);
        let rel_end = sp_range.end.saturating_sub(ppr_range.start);
        let mut out = String::with_capacity(ppr_slice.len() + 32);
        out.push_str(&ppr_slice[..rel_start]);
        out.push_str(&updated_spacing);
        out.push_str(&ppr_slice[rel_end..]);
        return Ok(out);
    }

    if let Some(without_close) = ppr_slice.strip_suffix("/>") {
        return Ok(format!("{without_close}>{default_spacing}</{wp}pPr>"));
    }

    let close_tag = format!("</{wp}pPr>");
    if let Some(pos) = ppr_slice.rfind(&close_tag) {
        let mut out = String::with_capacity(ppr_slice.len() + default_spacing.len());
        out.push_str(&ppr_slice[..pos]);
        out.push_str(&default_spacing);
        out.push_str(&ppr_slice[pos..]);
        return Ok(out);
    }

    Ok(format!("<{wp}pPr>{default_spacing}</{wp}pPr>"))
}

fn rewrite_spacing_element(sp_slice: &str, wp: &str) -> String {
    // Parse attributes from the existing spacing tag, keeping before/after/etc. while
    // forcing single-line auto spacing so inline spacers are never vertically clipped.
    let wrapped = format!("<root xmlns:w=\"{WML_NS}\" xmlns=\"{WML_NS}\">{sp_slice}</root>");
    let mut attrs = Vec::new();
    if let Ok(doc) = roxmltree::Document::parse(&wrapped)
        && let Some(el) = doc.root_element().first_element_child()
    {
        for attr in el.attributes() {
            let name = attr.name();
            if name == "line" || name == "lineRule" {
                continue;
            }
            let prefix = if attr.namespace() == Some(WML_NS) {
                wp
            } else {
                ""
            };
            attrs.push(format!(
                " {prefix}{name}=\"{}\"",
                escape_xml_attr(attr.value())
            ));
        }
    }
    format!(
        "<{wp}spacing{} {wp}line=\"240\" {wp}lineRule=\"auto\"/>",
        attrs.concat()
    )
}

fn collect_existing_rel_ids(rels_bytes: Option<&[u8]>) -> Result<HashSet<String>, Error> {
    let mut ids = HashSet::new();
    let Some(bytes) = rels_bytes else {
        return Ok(ids);
    };
    let xml = decode_utf8_xml(bytes)?;
    let doc = parse_xml_strict(xml)?;
    for node in doc.descendants() {
        if node.is_element()
            && node.tag_name().name() == "Relationship"
            && let Some(id) = node.attribute("Id")
        {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

fn append_image_relationships(
    existing_bytes: Option<&[u8]>,
    rel_targets: &[(String, String)],
) -> Result<Vec<u8>, Error> {
    let mut rels_xml = String::new();
    for (id, target) in rel_targets {
        rels_xml.push_str(&format!(
            "<Relationship Id=\"{id}\" Type=\"{IMAGE_REL_TYPE}\" Target=\"{target}\"/>"
        ));
    }

    let Some(bytes) = existing_bytes else {
        let fresh = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <Relationships xmlns=\"{REL_NS}\">{rels_xml}</Relationships>"
        );
        return Ok(fresh.into_bytes());
    };

    let xml = decode_utf8_xml(bytes)?;
    if let Some(pos) = xml.rfind("</Relationships>") {
        let mut out = String::with_capacity(xml.len() + rels_xml.len());
        out.push_str(&xml[..pos]);
        out.push_str(&rels_xml);
        out.push_str(&xml[pos..]);
        return Ok(out.into_bytes());
    }

    // Handle self-closing <Relationships .../>
    let doc = parse_xml_strict(xml)?;
    let root = doc.root_element();
    let root_slice = &xml[root.range()];
    if let Some(without_close) = root_slice.strip_suffix("/>") {
        let mut out = String::with_capacity(xml.len() + rels_xml.len() + 20);
        out.push_str(&xml[..root.range().start]);
        out.push_str(without_close);
        out.push('>');
        out.push_str(&rels_xml);
        out.push_str("</Relationships>");
        out.push_str(&xml[root.range().end..]);
        return Ok(out.into_bytes());
    }

    Err(Error::invalid_package(
        "Malformed word/_rels/document.xml.rels in source DOCX.",
    ))
}

fn ensure_png_content_type(ct_bytes: &[u8]) -> Result<Vec<u8>, Error> {
    let xml = decode_utf8_xml(ct_bytes)?;
    let doc = parse_xml_strict(xml)?;

    for node in doc.descendants() {
        if node.is_element()
            && node.tag_name().name() == "Default"
            && (node.tag_name().namespace() == Some(CT_NS) || node.tag_name().namespace().is_none())
            && node
                .attribute("Extension")
                .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        {
            return Ok(ct_bytes.to_vec());
        }
    }

    let root = doc.root_element();
    let root_slice = &xml[root.range()];
    let default_tag = "<Default Extension=\"png\" ContentType=\"image/png\"/>";

    if let Some(without_close) = root_slice.strip_suffix("/>") {
        let mut out = String::with_capacity(xml.len() + default_tag.len() + 16);
        out.push_str(&xml[..root.range().start]);
        out.push_str(without_close);
        out.push('>');
        out.push_str(default_tag);
        out.push_str("</Types>");
        out.push_str(&xml[root.range().end..]);
        return Ok(out.into_bytes());
    }

    let Some(open_end_rel) = root_slice.find('>') else {
        return Err(Error::invalid_package(
            "Malformed [Content_Types].xml in source DOCX.",
        ));
    };
    let insert_at = root.range().start + open_end_rel + 1;
    let mut out = String::with_capacity(xml.len() + default_tag.len());
    out.push_str(&xml[..insert_at]);
    out.push_str(default_tag);
    out.push_str(&xml[insert_at..]);
    Ok(out.into_bytes())
}

/// Encodes a 16x8 fully transparent RGBA PNG whose RGB channel repeats the 12-byte key 32 times.
fn encode_marker_png(key: &[u8; 12]) -> Result<Vec<u8>, Error> {
    let mut rgba = [0u8; 16 * 8 * 4];
    for pixel in 0..(16 * 8) {
        let rgb_base = pixel * 3;
        let out_base = pixel * 4;
        rgba[out_base] = key[rgb_base % 12];
        rgba[out_base + 1] = key[(rgb_base + 1) % 12];
        rgba[out_base + 2] = key[(rgb_base + 2) % 12];
        rgba[out_base + 3] = 0; // Fully transparent spacer
    }

    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, 16, 8);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|_| Error::render("Failed to encode signing spacer image."))?;
        writer
            .write_image_data(&rgba)
            .map_err(|_| Error::render("Failed to write signing spacer image."))?;
    }
    Ok(buf)
}

fn apply_byte_edits(xml: &str, mut edits: Vec<(Range<usize>, String)>) -> Result<String, Error> {
    edits.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(xml.len() + 256);
    let mut cursor = 0usize;
    for (range, replacement) in edits {
        if range.start < cursor || range.end > xml.len() || range.start > range.end {
            return Err(Error::render(
                "Internal XML edit range overlap while preparing document.",
            ));
        }
        out.push_str(&xml[cursor..range.start]);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&xml[cursor..]);
    Ok(out)
}

fn extract_full_tag_name(xml: &str, range: Range<usize>) -> &str {
    let slice = &xml[range];
    let after_lt = slice.strip_prefix('<').unwrap_or(slice);
    let end = after_lt
        .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .unwrap_or(after_lt.len());
    &after_lt[..end]
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn write_zip_entries(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    {
        let mut writer = ZipWriter::new(Cursor::new(&mut out));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, bytes) in entries {
            writer
                .start_file(name, options)
                .map_err(|_| Error::render("Failed to write DOCX archive entry."))?;
            writer
                .write_all(bytes)
                .map_err(|_| Error::render("Failed to write DOCX archive bytes."))?;
        }
        writer
            .finish()
            .map_err(|_| Error::render("Failed to finalize DOCX archive."))?;
    }
    Ok(out)
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
