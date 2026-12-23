//! Shared wire types for the native renderer and WebAssembly client.
//! This crate deliberately has no dependency on networking, Word or PDF runtimes.

#![deny(missing_docs)]

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Post-layout position and size of an active signing target in the rendered PDF.
///
/// Coordinates are expressed as percentages (`0.0..=100.0`) relative to the
/// top-left corner of `page`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    /// Signer role identifier (for example `"investor"` or `"manager"`).
    pub role: String,
    /// Uppercase target kind: `"SIGNATURE"`, `"DATE"`, `"NAME"`, or `"INITIALS"`.
    pub kind: String,
    /// One-based page index where the target was laid out.
    pub page: usize,
    /// Left edge as a percentage (`0.0..=100.0`) of the page width.
    pub x: f64,
    /// Top edge as a percentage (`0.0..=100.0`) of the page height.
    pub y: f64,
    /// Width as a percentage (`0.0..=100.0`) of the page width.
    pub width: f64,
    /// Height as a percentage (`0.0..=100.0`) of the page height.
    pub height: f64,
}

/// Signing target declared by a compiled template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// Signer role identifier.
    pub role: String,
    /// Uppercase target kind: `"SIGNATURE"`, `"DATE"`, `"NAME"`, or `"INITIALS"`.
    pub kind: String,
}

/// A proposed set of edits to a specific unmodified Word file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Mapping {
    /// Lowercase SHA-256 digest returned by inspection.
    pub source_sha256: String,
    /// Positions in the *original* document. Application order is irrelevant.
    pub edits: Vec<Edit>,
}

/// Operation to apply to a paragraph.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Replace or insert inline text.
    Value,
    /// Reserve an area for a signature.
    Signature,
    /// Reserve an area for a date.
    Date,
    /// Reserve an area for a signer's name.
    Name,
    /// Reserve an area for initials.
    Initials,
    /// Insert a page-positioned text box.
    Box,
}

impl Kind {
    /// Field type used by mappings and signing directives.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Signature => "signature",
            Self::Date => "date",
            Self::Initials => "initials",
            Self::Name => "name",
            Self::Box => "box",
        }
    }

    /// Whether this operation reserves a signing field.
    pub fn signing(self) -> bool {
        !matches!(self, Self::Value | Self::Box)
    }
}

/// One edit bound to a paragraph in the inspected source.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    /// Index provided by inspection, never a byte offset.
    pub paragraph: usize,
    /// Dotted path for scalar values or simple signer role for signing targets.
    pub key: String,
    /// Placement operation.
    pub kind: Kind,
    /// Inclusive Unicode scalar index in the original text.
    #[serde(default)]
    pub start: usize,
    /// Exclusive Unicode scalar index. Equal endpoints insert.
    #[serde(default)]
    pub end: usize,
    /// Page-relative box origin in points from the left.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<f64>,
    /// Page-relative box origin in points from the top.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top: Option<f64>,
    /// Width in points, only for a positioned box.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f64>,
}

/// Visible size of one PDF page in points.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PageSize {
    /// Width in points.
    pub width: f64,
    /// Height in points.
    pub height: f64,
}

/// Digests, diagnostics and coordinates paired with a single render.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// Contract version, currently 1.
    pub schema_version: u32,
    /// Service name and version.
    pub engine: String,
    /// SHA-256 of prepared template bytes.
    pub template_sha256: String,
    /// SHA-256 of the serialized input object.
    pub input_sha256: String,
    /// SHA-256 of the delivered PDF.
    pub pdf_sha256: String,
    /// SHA-256 of the delivered editable DOCX.
    pub docx_sha256: String,
    /// Signing regions from the final layout.
    pub fields: Vec<Field>,
    /// Review these diagnostics before using the PDF.
    pub warnings: Vec<String>,
    /// Page sizes in PDF order.
    pub pages: Vec<PageSize>,
}

/// Selectable paragraph whose glyphs exactly matched the expected text.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Region<T = f32> {
    /// Original paragraph index.
    pub index: usize,
    /// Text before applying edits.
    pub text: String,
    /// Whether the paragraph is in a table.
    pub cell: bool,
    /// Each array holds left, top, right, bottom (points), original start,
    /// original end and owner (one-based edit position, zero for untouched).
    pub glyphs: Vec<[T; 7]>,
}

/// One rendered page with its corresponding field geometry.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview<T = f32> {
    /// Base64-encoded PNG.
    pub image: String,
    /// Time through PDF creation, excluding the separate raster and tracing passes.
    pub render_ms: f64,
    /// One-based page number.
    pub page: usize,
    /// Full document manifest.
    pub manifest: Manifest,
    /// Selectable paragraphs on this page.
    pub regions: Vec<Region<T>>,
}

/// A duplicate key should never silently choose which investor to print.
///
/// # Errors
/// Reject malformed JSON, duplicate keys at any depth, and non-object roots.
/// Error messages never echo a supplied key or value.
pub fn parse_object(input: &[u8]) -> Result<Value, &'static str> {
    struct Unique(Value);
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
            struct Parse;
            impl<'de> serde::de::Visitor<'de> for Parse {
                type Value = Unique;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("valid JSON with unique keys")
                }
                fn visit_map<M: serde::de::MapAccess<'de>>(
                    self,
                    mut m: M,
                ) -> std::result::Result<Unique, M::Error> {
                    let mut map = serde_json::Map::new();
                    while let Some(key) = m.next_key::<String>()? {
                        if map.contains_key(&key) {
                            return Err(serde::de::Error::custom("duplicate key"));
                        }
                        map.insert(key, m.next_value::<Unique>()?.0);
                    }
                    Ok(Unique(Value::Object(map)))
                }
                fn visit_seq<S: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: S,
                ) -> std::result::Result<Unique, S::Error> {
                    let mut values = vec![];
                    while let Some(v) = seq.next_element::<Unique>()? {
                        values.push(v.0);
                    }
                    Ok(Unique(Value::Array(values)))
                }
                fn visit_str<E>(self, v: &str) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_bool<E>(self, v: bool) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_i64<E>(self, v: i64) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_u64<E>(self, v: u64) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_f64<E>(self, v: f64) -> std::result::Result<Unique, E> {
                    Ok(Unique(v.into()))
                }
                fn visit_unit<E>(self) -> std::result::Result<Unique, E> {
                    Ok(Unique(Value::Null))
                }
            }
            d.deserialize_any(Parse)
        }
    }
    match serde_json::from_slice::<Unique>(input) {
        Ok(Unique(v)) if v.is_object() => Ok(v),
        _ => Err("Expected a JSON object with unique keys."),
    }
}
