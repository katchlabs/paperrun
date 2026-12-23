//! DOCX ZIP package inspection, active-content rejection, and paragraph extraction.
//!
//! Failure scenarios guarded here:
//! - Oversized DOCX archives (> 8 MiB) or ZIP bombs (> 32 MiB uncompressed or > 512 entries)
//! - Corrupted ZIP archives, encrypted ZIP entries, duplicate entry names, path traversal
//! - Missing required OOXML parts (`word/document.xml`, `[Content_Types].xml`, `_rels/.rels`)
//! - Macros, VBA projects, ActiveX controls, embedded objects, comments, executables/scripts
//! - Oversized raster images (> 16 megapixels) or scripted SVGs in `word/media/`
//! - XML DOCTYPE / entity declarations (XXE), malformed XML, or node-flood XML
//! - Non-hyperlink external relationships (linked templates, external images, OLE links)
//! - Tracked revisions (`ins`, `del`, `moveFrom`, `moveTo`, `*PrChange`), comments,
//!   hidden text (`vanish`, `webHidden`, `specVanish`, non-style `hidden`), `altChunk`,
//!   `object`, `subDoc`, and external Word field instructions (`INCLUDE`, `DDE`, `LINK`, etc.)
//! - Template tags placed in unsupported XML parts outside body/headers/footers/notes

use std::collections::HashSet;
use std::io::{Cursor, Read};
use std::ops::Range;

use image::ImageReader;
use roxmltree::{Document, Node, ParsingOptions};
use zip::ZipArchive;

use crate::error::Error;
use crate::limits::{
    MAX_EXPANDED_ZIP_BYTES, MAX_IMAGE_PIXELS, MAX_SOURCE_BYTES, MAX_XML_NODES, MAX_ZIP_ENTRIES,
};

pub(crate) const WML_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
pub(crate) const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub(crate) const CT_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";

/// A validated DOCX archive along with extracted tagged paragraphs in document order.
#[derive(Debug, Clone)]
pub(crate) struct InspectedPackage {
    /// All archive entries in original order: `(part_name, raw_bytes)`.
    pub entries: Vec<(String, Vec<u8>)>,
    /// Paragraphs containing `{{` or `{%` across allowed Word XML parts.
    pub tagged_paragraphs: Vec<TaggedParagraph>,
}

/// Metadata for a single `<w:p>` containing template delimiters.
#[derive(Debug, Clone)]
pub(crate) struct TaggedParagraph {
    pub part: String,
    pub text: String,
    pub in_textbox: bool,
    /// Byte range of `<w:p>...</w:p>` within the UTF-8 XML string (BOM stripped).
    pub para_range: Range<usize>,
    /// Byte range of `<w:pPr>...</w:pPr>` child if present.
    pub ppr_range: Option<Range<usize>>,
    /// Byte range of `<w:spacing .../>` inside `<w:pPr>` if present.
    pub spacing_range: Option<Range<usize>>,
    /// Prefix used on the `<w:p>` tag (e.g., `"w"` for `<w:p>`, or `""` for `<p>`).
    pub w_prefix: String,
}

const REJECTED_WML_TAGS: &[&str] = &[
    "ins",
    "del",
    "delText",
    "moveFrom",
    "moveTo",
    "moveFromRangeStart",
    "moveFromRangeEnd",
    "moveToRangeStart",
    "moveToRangeEnd",
    "rPrChange",
    "pPrChange",
    "sectPrChange",
    "tblPrChange",
    "trPrChange",
    "tcPrChange",
    "tblGridChange",
    "numberingChange",
    "commentRangeStart",
    "commentRangeEnd",
    "commentReference",
    "object",
    "altChunk",
    "subDoc",
    "control",
];

const TOGGLE_HIDDEN_TAGS: &[&str] = &["vanish", "webHidden", "specVanish"];

const DISALLOWED_EXTENSIONS: &[&str] = &[
    ".exe", ".dll", ".js", ".vbs", ".vbe", ".ps1", ".bat", ".cmd", ".sh", ".jar", ".msi", ".scr",
    ".com", ".hta",
];

const DISALLOWED_CONTENT_TYPES: &[&str] = &[
    "macroenabled",
    "vbaproject",
    "vbadata",
    "activex",
    "oleobject",
    "comments+xml",
];

const DISALLOWED_REL_TYPES: &[&str] = &[
    "vbaproject",
    "activex",
    "comments",
    "oleobject",
    "attachedtemplate",
    "subdocument",
    "control",
];

const DISALLOWED_FIELD_KEYWORDS: &[&str] = &[
    "INCLUDE",
    "INCLUDETEXT",
    "INCLUDEPICTURE",
    "DDE",
    "DDEAUTO",
    "LINK",
    "IMPORT",
    "DATA",
    "RD",
    "AUTOTEXT",
    "MACROBUTTON",
];

pub(crate) fn inspect_package(source: &[u8]) -> Result<InspectedPackage, Error> {
    if source.is_empty() {
        return Err(Error::invalid_package("Input DOCX is empty."));
    }
    if source.len() > MAX_SOURCE_BYTES {
        return Err(Error::invalid_package(
            "Input DOCX exceeds the 8 MiB size limit.",
        ));
    }

    reject_duplicate_zip_entries(source)?;

    let mut archive = ZipArchive::new(Cursor::new(source)).map_err(|_| {
        Error::invalid_package("Cannot read this Word file. Provide a clean, unencrypted DOCX.")
    })?;

    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(Error::invalid_package(
            "DOCX package exceeds the maximum allowed entry count.",
        ));
    }

    let mut seen_names = HashSet::with_capacity(archive.len());
    let mut entries = Vec::with_capacity(archive.len());
    let mut total_uncompressed: u64 = 0;

    for idx in 0..archive.len() {
        let file = archive.by_index(idx).map_err(|_| {
            Error::invalid_package("Cannot read this Word file. Provide a clean, unencrypted DOCX.")
        })?;

        if file.encrypted() {
            return Err(Error::invalid_package(
                "Encrypted DOCX packages are unsupported.",
            ));
        }

        let name = file
            .name()
            .map_err(|_| Error::invalid_package("Unsupported or non-UTF-8 path in DOCX package."))?
            .into_owned();
        validate_entry_path(&name)?;

        if !seen_names.insert(name.clone()) {
            return Err(Error::invalid_package(
                "DOCX package contains duplicate entry paths.",
            ));
        }

        check_disallowed_entry_path(&name)?;

        let remaining = MAX_EXPANDED_ZIP_BYTES.saturating_sub(total_uncompressed);
        if file.size() > remaining {
            return Err(Error::invalid_package(
                "Expanded DOCX content exceeds the 32 MiB safety limit.",
            ));
        }

        let mut bytes = Vec::with_capacity(file.size().min(1024 * 1024) as usize);
        let read_limit = remaining.saturating_add(1);
        file.take(read_limit).read_to_end(&mut bytes).map_err(|_| {
            Error::invalid_package("Failed to decompress an entry in the DOCX package.")
        })?;

        total_uncompressed = total_uncompressed.saturating_add(bytes.len() as u64);
        if total_uncompressed > MAX_EXPANDED_ZIP_BYTES {
            return Err(Error::invalid_package(
                "Expanded DOCX content exceeds the 32 MiB safety limit.",
            ));
        }

        entries.push((name, bytes));
    }

    for required in ["word/document.xml", "[Content_Types].xml", "_rels/.rels"] {
        if !seen_names.contains(required) {
            return Err(Error::invalid_package(format!(
                "Invalid DOCX package: missing required part '{required}'."
            )));
        }
    }

    let mut tagged_paragraphs = Vec::new();

    for (name, bytes) in &entries {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("word/media/") {
            inspect_media_part(name, bytes)?;
            continue;
        }
        if !lower.ends_with(".xml") && !lower.ends_with(".rels") {
            continue;
        }

        let xml_str = decode_utf8_xml(bytes)?;
        let doc = parse_xml_strict(xml_str)?;

        if name == "[Content_Types].xml" {
            inspect_content_types(&doc)?;
            continue;
        }

        if lower.ends_with(".rels") {
            inspect_relationships(&doc)?;
            continue;
        }

        if lower.starts_with("word/") {
            inspect_word_xml(name, xml_str, &doc, &mut tagged_paragraphs)?;
        }
    }

    Ok(InspectedPackage {
        entries,
        tagged_paragraphs,
    })
}

pub(crate) fn is_templated_word_part(path: &str) -> bool {
    if path == "word/document.xml" || path == "word/footnotes.xml" || path == "word/endnotes.xml" {
        return true;
    }
    is_numbered_part(path, "word/header") || is_numbered_part(path, "word/footer")
}

pub(crate) fn is_header_or_footer_or_body(path: &str) -> bool {
    path == "word/document.xml"
        || is_numbered_part(path, "word/header")
        || is_numbered_part(path, "word/footer")
}

fn is_numbered_part(path: &str, prefix: &str) -> bool {
    let Some(rest) = path.strip_prefix(prefix) else {
        return false;
    };
    let Some(digits) = rest.strip_suffix(".xml") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn decode_utf8_xml(bytes: &[u8]) -> Result<&str, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::invalid_package("DOCX XML part is not valid UTF-8."))?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text))
}

pub(crate) fn parse_xml_strict(xml: &str) -> Result<Document<'_>, Error> {
    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_XML_NODES,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(xml, opts).map_err(|err| {
        if err.to_string().contains("DTD") {
            Error::invalid_package("XML document type declarations (DOCTYPE) are unsupported.")
        } else {
            Error::invalid_package("DOCX contains malformed or overly complex XML.")
        }
    })
}

fn validate_entry_path(path: &str) -> Result<(), Error> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.split('/').any(|seg| seg == "..")
    {
        return Err(Error::invalid_package(
            "Unsupported or unsafe path inside DOCX package.",
        ));
    }
    Ok(())
}

fn check_disallowed_entry_path(path: &str) -> Result<(), Error> {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("word/comments")
        || lower.starts_with("word/embeddings")
        || lower.starts_with("word/activex")
        || lower.starts_with("word/vba")
        || (lower.ends_with(".bin") && !lower.starts_with("word/printersettings/"))
        || DISALLOWED_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
    {
        return Err(Error::invalid_package(
            "Remove comments, macros, active controls, and embedded objects from the source DOCX.",
        ));
    }
    Ok(())
}

fn inspect_media_part(path: &str, bytes: &[u8]) -> Result<(), Error> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".svg") {
        let xml = decode_utf8_xml(bytes)?;
        let doc = parse_xml_strict(xml)?;
        for node in doc.descendants() {
            if !node.is_element() {
                continue;
            }
            let tag = node.tag_name().name().to_ascii_lowercase();
            if tag == "script" || tag == "foreignobject" {
                return Err(Error::invalid_package(
                    "Remove active or scripted content from embedded SVG images.",
                ));
            }
            for attr in node.attributes() {
                let name = attr.name().to_ascii_lowercase();
                let val = attr.value().to_ascii_lowercase();
                if name.starts_with("on") || val.contains("javascript:") {
                    return Err(Error::invalid_package(
                        "Remove active or scripted content from embedded SVG images.",
                    ));
                }
            }
        }
        return Ok(());
    }

    if let Ok(reader) = ImageReader::new(Cursor::new(bytes)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
        && u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS
    {
        return Err(Error::invalid_package(
            "Embedded image exceeds the 16-megapixel limit.",
        ));
    }

    Ok(())
}

fn inspect_content_types(doc: &Document<'_>) -> Result<(), Error> {
    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }
        let tag = node.tag_name();
        if tag.namespace() != Some(CT_NS) && tag.namespace().is_some() {
            continue;
        }
        if let Some(ct) = node.attribute("ContentType") {
            let lower = ct.to_ascii_lowercase();
            if DISALLOWED_CONTENT_TYPES
                .iter()
                .any(|bad| lower.contains(bad))
            {
                return Err(Error::invalid_package(
                    "Remove macros, comments, and active content from the source DOCX.",
                ));
            }
        }
    }
    Ok(())
}

fn inspect_relationships(doc: &Document<'_>) -> Result<(), Error> {
    for node in doc.descendants() {
        if !node.is_element() || node.tag_name().name() != "Relationship" {
            continue;
        }
        if let Some(ns) = node.tag_name().namespace()
            && ns != REL_NS
        {
            continue;
        }
        let rel_type = node.attribute("Type").unwrap_or("");
        let rel_type_lower = rel_type.to_ascii_lowercase();
        if DISALLOWED_REL_TYPES
            .iter()
            .any(|bad| rel_type_lower.contains(bad))
        {
            return Err(Error::invalid_package(
                "Remove comments, macros, linked templates, and embedded objects from the source DOCX.",
            ));
        }
        if let Some(mode) = node.attribute("TargetMode")
            && mode.eq_ignore_ascii_case("External")
            && !rel_type_lower.ends_with("/hyperlink")
        {
            return Err(Error::invalid_package(
                "Remove linked templates, external resources, and external media from the source DOCX.",
            ));
        }
    }
    Ok(())
}

fn inspect_word_xml(
    part: &str,
    xml_str: &str,
    doc: &Document<'_>,
    tagged_paragraphs: &mut Vec<TaggedParagraph>,
) -> Result<(), Error> {
    for node in doc.descendants() {
        if !node.is_element() {
            continue;
        }

        let name = node.tag_name().name();
        let ns = node.tag_name().namespace();

        if name.eq_ignore_ascii_case("OLEObject") {
            return Err(Error::invalid_package(
                "Remove embedded OLE objects from the source DOCX.",
            ));
        }

        if ns != Some(WML_NS) {
            continue;
        }

        if TOGGLE_HIDDEN_TAGS.contains(&name) {
            if !is_disabled_toggle(node) {
                return Err(Error::invalid_package(
                    "Remove hidden text, tracked changes, comments, and embedded objects before compiling.",
                ));
            }
            continue;
        }

        if name == "hidden" {
            let parent_is_style = node
                .parent_element()
                .is_some_and(|p| p.has_tag_name((WML_NS, "style")));
            if !parent_is_style && !is_disabled_toggle(node) {
                return Err(Error::invalid_package(
                    "Remove hidden text, tracked changes, comments, and embedded objects before compiling.",
                ));
            }
            continue;
        }

        if REJECTED_WML_TAGS.contains(&name) {
            return Err(Error::invalid_package(
                "Accept tracked changes and remove comments, hidden text, and embedded objects before compiling.",
            ));
        }

        if name == "instrText"
            && let Some(text) = node.text()
            && has_disallowed_field_instruction(text)
        {
            return Err(Error::invalid_package(
                "External or active Word field instructions are unsupported.",
            ));
        }

        if name == "fldSimple"
            && let Some(instr) = node
                .attribute((WML_NS, "instr"))
                .or_else(|| node.attribute("instr"))
            && has_disallowed_field_instruction(instr)
        {
            return Err(Error::invalid_package(
                "External or active Word field instructions are unsupported.",
            ));
        }

        if name == "p" {
            let text = direct_paragraph_text(node);
            if text.contains("{{") || text.contains("{%") {
                if !is_templated_word_part(part) {
                    return Err(Error::invalid_template(
                        "Template tags must appear only in document body, headers, footers, or notes.",
                    ));
                }
                let in_textbox = node
                    .ancestors()
                    .skip(1)
                    .any(|anc| anc.has_tag_name((WML_NS, "txbxContent")));
                let ppr = node.children().find(|c| c.has_tag_name((WML_NS, "pPr")));
                let ppr_range = ppr.map(|n| n.range());
                let spacing_range = ppr
                    .and_then(|p| p.children().find(|c| c.has_tag_name((WML_NS, "spacing"))))
                    .map(|n| n.range());
                let w_prefix = extract_tag_prefix(xml_str, node.range());

                tagged_paragraphs.push(TaggedParagraph {
                    part: part.to_owned(),
                    text,
                    in_textbox,
                    para_range: node.range(),
                    ppr_range,
                    spacing_range,
                    w_prefix,
                });
            }
        }
    }

    Ok(())
}

fn is_disabled_toggle(node: Node<'_, '_>) -> bool {
    let val = node
        .attribute((WML_NS, "val"))
        .or_else(|| node.attribute("val"));
    matches!(
        val.map(str::to_ascii_lowercase).as_deref(),
        Some("false" | "off" | "0")
    )
}

fn has_disallowed_field_instruction(instr: &str) -> bool {
    for token in instr.split(|c: char| !c.is_ascii_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let upper = token.to_ascii_uppercase();
        if DISALLOWED_FIELD_KEYWORDS.contains(&upper.as_str()) {
            return true;
        }
    }
    false
}

/// Concatenates `<w:t>` elements belonging directly to `para` (not nested paragraphs
/// such as those inside floating text boxes).
pub(crate) fn direct_paragraph_text(para: Node<'_, '_>) -> String {
    let mut out = String::new();
    for desc in para.descendants() {
        if !desc.has_tag_name((WML_NS, "t")) {
            continue;
        }
        let nearest_p = desc
            .ancestors()
            .skip(1)
            .find(|a| a.has_tag_name((WML_NS, "p")));
        if nearest_p == Some(para)
            && let Some(t) = desc.text()
        {
            out.push_str(t);
        }
    }
    out
}

/// Extracts the XML namespace prefix from an opening element tag (e.g. `"w"` from `<w:p>`).
pub(crate) fn extract_tag_prefix(xml: &str, range: Range<usize>) -> String {
    let slice = &xml[range];
    let Some(after_lt) = slice.strip_prefix('<') else {
        return "w".to_owned();
    };
    let name_end = after_lt
        .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
        .unwrap_or(after_lt.len());
    let tag_name = &after_lt[..name_end];
    match tag_name.split_once(':') {
        Some((prefix, _)) => prefix.to_owned(),
        None => String::new(),
    }
}

/// Scans the raw ZIP Central Directory to detect duplicate entry names before `ZipArchive`
/// deduplicates them into its name map (prevents ZIP parser-differential attacks).
fn reject_duplicate_zip_entries(source: &[u8]) -> Result<(), Error> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    const MIN_EOCD_LEN: usize = 22;
    const MAX_COMMENT_LEN: usize = 65_535;

    if source.len() < MIN_EOCD_LEN {
        return Ok(());
    }

    let search_start = source.len().saturating_sub(MIN_EOCD_LEN + MAX_COMMENT_LEN);
    let mut eocd_pos = None;
    for pos in (search_start..=source.len() - MIN_EOCD_LEN).rev() {
        if source[pos..pos + 4] == EOCD_SIG {
            let comment_len = u16::from_le_bytes([source[pos + 20], source[pos + 21]]) as usize;
            if pos + MIN_EOCD_LEN + comment_len == source.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }

    let eocd = eocd_pos.ok_or_else(|| Error::invalid_package("Invalid ZIP trailer."))?;

    let total_entries = u16::from_le_bytes([source[eocd + 10], source[eocd + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        source[eocd + 12],
        source[eocd + 13],
        source[eocd + 14],
        source[eocd + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        source[eocd + 16],
        source[eocd + 17],
        source[eocd + 18],
        source[eocd + 19],
    ]) as usize;

    // A small template never needs ZIP64. Refuse forms we cannot scan unambiguously.
    if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        return Err(Error::invalid_package("ZIP64 packages are unsupported."));
    }

    if total_entries > MAX_ZIP_ENTRIES {
        return Err(Error::invalid_package(
            "DOCX package exceeds the maximum allowed entry count.",
        ));
    }

    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|end| *end == eocd)
        .ok_or_else(|| Error::invalid_package("Unexpected ZIP directory boundaries."))?;

    let mut records = 0;
    let mut pos = cd_offset;
    let mut seen: HashSet<&[u8]> = HashSet::with_capacity(total_entries);
    for _ in 0..total_entries {
        if pos + 46 > cd_end || source[pos..pos + 4] != CD_SIG {
            break;
        }
        let name_len = u16::from_le_bytes([source[pos + 28], source[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([source[pos + 30], source[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([source[pos + 32], source[pos + 33]]) as usize;
        let name_start = pos + 46;
        let Some(name_end) = name_start.checked_add(name_len) else {
            break;
        };
        let Some(next_pos) = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
        else {
            break;
        };
        if next_pos > cd_end {
            break;
        }
        if !seen.insert(&source[name_start..name_end]) {
            return Err(Error::invalid_package(
                "DOCX package contains duplicate entry paths.",
            ));
        }
        records += 1;
        pos = next_pos;
    }
    if records != total_entries || pos != cd_end {
        return Err(Error::invalid_package("Inconsistent ZIP directory."));
    }
    Ok(())
}
