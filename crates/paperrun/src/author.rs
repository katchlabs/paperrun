//! Operate on immutable Word paragraphs. Byte ranges are taken from the XML
//! parser; public offsets count Unicode scalars, not bytes or UTF-16 units.
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read, Write},
    ops::Range,
};

use paperrun_contract::{Edit, Kind, Mapping};
use roxmltree::{Document, Node};
use serde::Serialize;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::protocol::{Failure, Result, digest};

pub(crate) const WORD: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const PART: &str = "word/document.xml";

#[derive(Serialize, Debug)]
pub struct Paragraph {
    pub index: usize,
    pub text: String,
    pub cell: bool,
}

fn package_error<E>(_: E) -> Failure {
    Failure::invalid("Unable to read the validated Word document.")
}
pub(crate) fn main_xml(raw: &[u8]) -> Result<String> {
    let mut zip = ZipArchive::new(Cursor::new(raw)).map_err(package_error)?;
    let mut xml = String::new();
    zip.by_name(PART)
        .map_err(package_error)?
        .read_to_string(&mut xml)
        .map_err(package_error)?;
    Ok(xml)
}
pub(crate) fn parse(xml: &str) -> Result<Document<'_>> {
    Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: 250_000,
            ..Default::default()
        },
    )
    .map_err(package_error)
}

pub(crate) fn paragraphs<'a>(doc: &'a Document<'a>) -> impl Iterator<Item = (usize, Node<'a, 'a>)> {
    doc.descendants()
        .filter(|p| {
            p.has_tag_name((WORD, "p"))
                && !p.ancestors().any(|a| a.has_tag_name((WORD, "txbxContent")))
        })
        .enumerate()
        .filter(|(_, p)| {
            p.parent()
                .is_some_and(|n| n.has_tag_name((WORD, "body")) || n.has_tag_name((WORD, "tc")))
        })
}
fn runs<'a>(p: Node<'a, 'a>) -> Vec<Node<'a, 'a>> {
    // Avoid replacing a label inside a drawing, a link, a field or a revision.
    if p.children().any(|n| {
        n.is_element()
            && !matches!(
                n.tag_name().name(),
                "pPr" | "r" | "bookmarkStart" | "bookmarkEnd" | "proofErr"
            )
    }) {
        return vec![];
    }
    let mut nodes = vec![];
    for r in p.children().filter(|n| n.has_tag_name((WORD, "r"))) {
        for n in r.children().filter(|n| n.is_element()) {
            if n.has_tag_name((WORD, "t")) {
                nodes.push(n)
            } else if !n.has_tag_name((WORD, "rPr")) {
                return vec![];
            }
        }
    }
    nodes
}
fn joined(nodes: &[Node<'_, '_>]) -> String {
    nodes.iter().filter_map(Node::text).collect()
}

pub fn inspect(raw: &[u8]) -> Result<Vec<Paragraph>> {
    let xml = main_xml(raw)?;
    let doc = parse(&xml)?;
    Ok(paragraphs(&doc)
        .filter_map(|(index, p)| {
            let text = joined(&runs(p));
            if text.trim().is_empty() || text.contains("{{") || text.contains("{%") {
                return None;
            }
            Some(Paragraph {
                index,
                text,
                cell: p.parent().is_some_and(|n| n.has_tag_name((WORD, "tc"))),
            })
        })
        .collect())
}

fn key_valid(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 100
        && key.split('.').all(|s| {
            !s.is_empty()
                && !matches!(s, "__proto__" | "prototype" | "constructor")
                && s.bytes().enumerate().all(|(i, b)| {
                    b.is_ascii_alphabetic() || b == b'_' || (i > 0 && b.is_ascii_digit())
                })
        })
}
fn blank(s: &str) -> bool {
    let s = s.trim();
    (s.len() >= 3 && s.bytes().all(|b| b == b'_'))
        || (s.starts_with('[') && s.ends_with(']') && !s[1..s.len() - 1].contains([']', '[']))
}

fn render_tag(e: &Edit, text: &[char]) -> Result<String> {
    if e.kind != Kind::Value {
        if !blank(&text.iter().collect::<String>())
            || e.key.contains('.')
            || e.start != 0
            || e.end != text.len()
        {
            return Err(Failure::invalid(
                "Use the full range of one blank line and a simple role name for a signing field.",
            ));
        }
        let kind = e.kind.as_str();
        return Ok(format!("{{% {kind} {} %}}", e.key));
    }
    let mut tag = format!("{{{{{}}}}}", e.key);
    if e.start == e.end {
        if e.start > 0 && text[e.start - 1].is_alphanumeric() {
            tag.insert(0, ' ');
        }
        if text.get(e.end).is_some_and(|c| c.is_alphanumeric()) {
            tag.push(' ');
        }
    }
    Ok(tag)
}

fn positioned(e: &Edit, id: u32) -> Result<String> {
    let x = e
        .left
        .ok_or_else(|| Failure::invalid("A box needs a left coordinate."))?;
    let y = e
        .top
        .ok_or_else(|| Failure::invalid("A box needs a top coordinate."))?;
    let w = e.width.unwrap_or(180.);
    if !(0.0..=1500.0).contains(&x)
        || !(0.0..=1500.0).contains(&y)
        || !(36.0..=1000.0).contains(&w)
        || e.start != 0
        || e.end != 0
    {
        return Err(Failure::invalid("Invalid box dimensions or text offsets."));
    }
    let content = format!(
        "<w:txbxContent><w:p><w:pPr><w:spacing w:before=\"0\" w:after=\"0\"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii=\"Liberation Serif\" w:hAnsi=\"Liberation Serif\"/><w:sz w:val=\"24\"/></w:rPr><w:t>{{{{{}}}}}</w:t></w:r></w:p></w:txbxContent>",
        e.key
    );
    Ok(format!(
        "<w:r>{}</w:r>",
        include_str!("textbox.xml")
            .replace("{id}", &id.to_string())
            .replace("{content}", &content)
            .replace("{left}", &x.to_string())
            .replace("{top}", &y.to_string())
            .replace("{width}", &w.to_string())
            .replace("{x}", &(x * 12700.).round().to_string())
            .replace("{y}", &(y * 12700.).round().to_string())
            .replace("{w}", &(w * 12700.).round().to_string())
    ))
}

pub(crate) fn rewrite_package(raw: &[u8], content: &[u8]) -> Result<Vec<u8>> {
    let mut input = ZipArchive::new(Cursor::new(raw)).map_err(package_error)?;
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    for idx in 0..input.len() {
        let entry = input.by_index(idx).map_err(package_error)?;
        if entry.name().map_err(package_error)? == PART {
            out.start_file(
                PART,
                SimpleFileOptions::default().last_modified_time(zip::DateTime::default()),
            )
            .map_err(package_error)?;
            out.write_all(content).map_err(package_error)?;
        } else {
            out.raw_copy_file(entry).map_err(package_error)?;
        }
    }
    Ok(out.finish().map_err(package_error)?.into_inner())
}

type Patch = (Range<usize>, String);
fn patch_text(
    nodes: &[Node<'_, '_>],
    text: &[char],
    edits: &[&Edit],
    changes: &mut Vec<Patch>,
) -> Result<()> {
    let mut fragments: Vec<_> = nodes
        .iter()
        .map(|n| n.text().unwrap_or_default().chars().collect::<Vec<_>>())
        .collect();
    let mut end = text.len() + 1;
    for e in edits.iter().rev() {
        if e.start > e.end || e.end > text.len() || e.end > end || e.start >= end {
            return Err(Failure::invalid(
                "Overlapping, duplicate or out-of-bounds edit.",
            ));
        }
        end = e.start;
        let tag = render_tag(e, text)?;
        let mut inserted = false;
        let mut pos = 0;
        for fragment in &mut fragments {
            let next = pos + fragment.len();
            // Work backwards in source order. Original offsets to the left still hold.
            if !inserted
                && e.start >= pos
                && (e.start < next || (e.start == next && e.start == e.end))
            {
                fragment.splice((e.start - pos)..(e.end.min(next) - pos), tag.chars());
                inserted = true;
            } else if inserted && pos < e.end {
                fragment.drain(..(e.end.min(next) - pos));
            }
            pos = next;
            if pos >= e.end && inserted {
                break;
            }
        }
        if !inserted {
            return Err(Failure::invalid("No editable text at this position."));
        }
    }
    for (node, fragment) in nodes.iter().zip(fragments) {
        let value: String = fragment.into_iter().collect();
        if value != node.text().unwrap_or_default() {
            let escaped = quick_xml::escape::escape(&value);
            changes.push((
                node.range(),
                format!("<w:t xml:space=\"preserve\">{escaped}</w:t>"),
            ));
        }
    }
    Ok(())
}

/// The caller compiles the uploaded package before this function, and compiles
/// the rewritten package again before releasing it.
pub fn prepare(raw: &[u8], mapping: &Mapping) -> Result<Vec<u8>> {
    if digest(raw) != mapping.source_sha256 {
        return Err(Failure::new(
            "stale_source",
            "The template has changed. Inspect it again.",
        ));
    }
    if mapping.edits.is_empty() || mapping.edits.len() > 150 {
        return Err(Failure::invalid("Provide 1 to 150 edits."));
    }
    let xml = main_xml(raw)?;
    let doc = parse(&xml)?;
    let mut tasks: BTreeMap<usize, Vec<&Edit>> = BTreeMap::new();
    for e in &mapping.edits {
        if !key_valid(&e.key) {
            return Err(Failure::invalid("Use a simple field path or role name."));
        }
        tasks.entry(e.paragraph).or_default().push(e);
    }
    let mut id = doc
        .descendants()
        .filter_map(|n| n.attribute("id")?.parse::<u32>().ok())
        .max()
        .unwrap_or(0);
    let mut changes = Vec::new();
    for (index, p) in paragraphs(&doc) {
        let Some(mut edits) = tasks.remove(&index) else {
            continue;
        };
        let nodes = runs(p);
        let joined = joined(&nodes);
        if joined.trim().is_empty()
            || joined.contains("{{")
            || joined.contains("{%")
            || p.lookup_namespace_uri(Some("w")) != Some(WORD)
        {
            return Err(Failure::invalid(
                "Choose an ordinary untagged Word paragraph.",
            ));
        }
        let mut additions = String::new();
        for e in edits.iter().filter(|e| e.kind == Kind::Box) {
            if !p.parent().is_some_and(|v| v.has_tag_name((WORD, "body"))) {
                return Err(Failure::invalid("Anchor a text box to a body paragraph."));
            }
            id = id.checked_add(1).ok_or_else(Failure::limit)?;
            additions += &positioned(e, id)?;
        }
        if !additions.is_empty() {
            let at = p.range().start + xml[p.range()].rfind("</").ok_or_else(Failure::internal)?;
            changes.push((at..at, additions));
        }
        edits.retain(|e| e.kind != Kind::Box);
        if edits.is_empty() {
            continue;
        }
        if edits.iter().any(|e| e.kind != Kind::Value) && edits.len() != 1 {
            return Err(Failure::invalid("Signing fields require a separate line."));
        }
        edits.sort_by_key(|e| (e.start, e.end));
        let starts: BTreeSet<_> = edits.iter().map(|e| e.start).collect();
        if starts.len() != edits.len() {
            return Err(Failure::invalid("Duplicate insertion point."));
        }
        patch_text(
            &nodes,
            &joined.chars().collect::<Vec<_>>(),
            &edits,
            &mut changes,
        )?;
    }
    if !tasks.is_empty() {
        return Err(Failure::invalid("Unknown Word paragraph."));
    }
    changes.sort_by_key(|(r, _)| r.start);
    let mut result = String::with_capacity(xml.len());
    let mut offset = 0;
    for (r, value) in changes {
        if r.start < offset {
            return Err(Failure::invalid("Ambiguous edits."));
        }
        result.push_str(&xml[offset..r.start]);
        result.push_str(&value);
        offset = r.end;
    }
    result.push_str(&xml[offset..]);
    rewrite_package(raw, result.as_bytes())
}
