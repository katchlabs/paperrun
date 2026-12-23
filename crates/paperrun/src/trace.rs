//! Recover the source offsets of ordinary body text for the playground.
//! Layout a disposable, color-indexed copy and match its glyphs to the
//! untagged paragraph. Never use fuzzy matches or export the colored copy.
use crate::author::{self, WORD};
use crate::protocol::{Failure, Result};
use docxide_pdf::{
    convert,
    display::{Color, Item, Matrix},
};
use paperrun_contract::{Kind, Mapping, Region};
use serde_json::Value;
use std::collections::BTreeMap;

const FIRST: usize = 0x503001;

fn colored(docx: &[u8]) -> Result<Vec<u8>> {
    let xml = author::main_xml(docx)?;
    let doc = author::parse(&xml)?;
    let mut ops = vec![];
    for (i, p) in author::paragraphs(&doc) {
        if p.lookup_namespace_uri(Some("w")) != Some(WORD) {
            continue;
        }
        let ink = format!("<w:color w:val=\"{:06X}\"/>", FIRST + i);
        for run in p.children().filter(|r| {
            r.has_tag_name((WORD, "r")) && r.children().any(|c| c.has_tag_name((WORD, "t")))
        }) {
            if let Some(props) = run.children().find(|e| e.has_tag_name((WORD, "rPr"))) {
                if let Some(c) = props.children().find(|e| e.has_tag_name((WORD, "color"))) {
                    ops.push((c.range(), ink.clone()));
                } else if let Some(close) = xml[props.range()].rfind("</") {
                    let at = props.range().start + close;
                    ops.push((at..at, ink.clone()));
                } else {
                    ops.push((props.range(), format!("<w:rPr>{ink}</w:rPr>")));
                }
            } else if let Some(first) = run.first_element_child() {
                let at = first.range().start;
                ops.push((at..at, format!("<w:rPr>{ink}</w:rPr>")));
            }
        }
    }
    ops.sort_by_key(|x| x.0.start);
    let mut result = String::with_capacity(xml.len());
    let mut start = 0;
    for (r, tag) in ops {
        if r.start < start {
            return Err(Failure::internal());
        }
        result.push_str(&xml[start..r.start]);
        result.push_str(&tag);
        start = r.end;
    }
    result.push_str(&xml[start..]);
    author::rewrite_package(docx, result.as_bytes())
}

fn matrix([a, b, c, d, e, f]: Matrix, [u, v, w, x, y, z]: Matrix) -> Matrix {
    [
        a * u + c * v,
        b * u + d * v,
        a * w + c * x,
        b * w + d * x,
        a * y + c * z + e,
        b * y + d * z + f,
    ]
}
type Hits = BTreeMap<usize, Vec<(char, [f32; 4])>>;
fn record(items: &[Item], mut current: Matrix, h: f32, out: &mut Hits) {
    for item in items {
        match item {
            Item::Transform(m) => current = matrix(current, *m),
            Item::Group(items) => record(items, current, h, out),
            Item::Text(t) => {
                let Color::Rgb(r, g, b) = t.fill.color else {
                    continue;
                };
                let channel = |v: f32| (255.0 * v).round() as usize;
                let color = channel(r) * 65536 + channel(g) * 256 + channel(b);
                let Some(index) = color.checked_sub(FIRST) else {
                    continue;
                };
                let [a, b, c, d, x, y] = matrix(current, t.matrix);
                if b.abs() > 0.01 || c.abs() > 0.35 || a <= 0.0 || d <= 0.0 {
                    continue;
                }
                let entry = out.entry(index).or_default();
                for glyph in &t.glyphs {
                    let left = x + a * glyph.x;
                    let width = a * glyph.advance * t.size * t.horizontal_scaling / 1000.0;
                    let rect = [
                        left,
                        h - y - 0.84 * d * t.size,
                        left + width,
                        h - y + 0.2 * d * t.size,
                    ];
                    for ch in glyph.text.chars().filter(|ch| !ch.is_whitespace()) {
                        entry.push((ch, rect));
                    }
                }
            }
            _ => {}
        }
    }
}

fn project(
    text: &str,
    index: usize,
    mapping: Option<&Mapping>,
    data: &Value,
) -> Option<Vec<(char, usize, usize, usize)>> {
    let mut edits: Vec<_> = mapping
        .into_iter()
        .flat_map(|m| m.edits.iter())
        .enumerate()
        .filter(|(_, e)| e.paragraph == index && e.kind != Kind::Box)
        .collect();
    edits.sort_by_key(|(_, e)| e.start);
    let mut projected = vec![];
    let chars: Vec<_> = text.chars().collect();
    let mut offset = 0;
    for (i, e) in edits {
        if e.kind != Kind::Value {
            return None;
        }
        for j in offset..e.start {
            projected.push((*chars.get(j)?, j, j + 1, 0));
        }
        let v = e.key.split('.').try_fold(data, |obj, k| obj.get(k))?;
        let value = if let Some(s) = v.as_str() {
            s.to_string()
        } else {
            v.to_string()
        };
        projected.extend(value.chars().map(|ch| (ch, e.start, e.end, i + 1)));
        offset = e.end;
    }
    projected.extend(
        chars
            .into_iter()
            .enumerate()
            .skip(offset)
            .map(|(i, c)| (c, i, i + 1, 0)),
    );
    projected.retain(|(c, _, _, _)| !c.is_whitespace());
    Some(projected)
}

pub fn geometry(
    source: &[u8],
    merged: &[u8],
    page: usize,
    mapping: Option<&Mapping>,
    data: &Value,
) -> Result<Vec<Region>> {
    let mut hits = Hits::new();
    let display = convert(&colored(merged)?, paperrun_core::convert_options())
        .map_err(|_| Failure::internal())?
        .display
        .ok_or_else(Failure::internal)?;
    let selected = display.pages.get(page - 1).ok_or_else(Failure::internal)?;
    record(
        &selected.items,
        [1., 0., 0., 1., 0., 0.],
        selected.height,
        &mut hits,
    );
    let mut result = vec![];
    for p in author::inspect(source)? {
        let Some(found) = hits.remove(&p.index) else {
            continue;
        };
        let Some(expected) = project(&p.text, p.index, mapping, data) else {
            continue;
        };
        if expected.is_empty()
            || found.len() != expected.len()
            || found.iter().zip(&expected).any(|(a, b)| a.0 != b.0)
        {
            continue;
        }
        let glyphs = found
            .into_iter()
            .zip(expected)
            .map(|((_, [l, t, r, b]), (_, start, end, owner))| {
                [l, t, r, b, start as f32, end as f32, owner as f32]
            })
            .collect();
        result.push(Region {
            index: p.index,
            text: p.text,
            cell: p.cell,
            glyphs,
        });
    }
    Ok(result)
}
