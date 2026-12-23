use paperrun_contract::{Edit, Kind, Mapping};
use serde_json::Value;
use web_sys::Blob;

pub type Preview = paperrun_contract::Preview<f64>;

#[derive(Clone, Default)]
pub struct Document {
    pub file: Option<Blob>,
    pub name: String,
    pub data: Value,
    pub digest: String,
    pub edits: Vec<Edit>,
    pub mode: String,
    pub tagged: bool,
}
impl Document {
    pub fn mapping(&self) -> Option<String> {
        if self.edits.is_empty() {
            return None;
        }
        serde_json::to_string(&Mapping {
            source_sha256: self.digest.clone(),
            edits: self.edits.clone(),
        })
        .ok()
    }
    pub fn value(&self, key: &str) -> String {
        key.split('.')
            .try_fold(&self.data, |v, k| v.get(k))
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .unwrap_or_default()
    }
}

#[derive(Clone)]
pub struct Tool {
    pub key: String,
    pub kind: Kind,
    pub from: Option<usize>,
}

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    fn contains(self, x: f64, y: f64) -> bool {
        self.x - 3. <= x
            && x <= self.x + self.w + 3.
            && self.y - 3. <= y
            && y <= self.y + self.h + 3.
    }
    fn around(glyphs: &[[f64; 7]]) -> Self {
        let (mut x, mut y, mut r, mut b) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for g in glyphs {
            x = x.min(g[0]);
            y = y.min(g[1]);
            r = r.max(g[2]);
            b = b.max(g[3]);
        }
        Self {
            x: x - 1.,
            y: y - 2.,
            w: r - x + 2.,
            h: b - y + 4.,
        }
    }
}
pub struct Slot {
    pub rect: Rect,
    pub paragraph: usize,
    pub start: usize,
    pub end: usize,
    pub whole: bool,
    pub label: String,
}

impl Slot {
    pub fn edit(&self, tool: &Tool) -> Edit {
        Edit {
            key: tool.key.clone(),
            kind: tool.kind,
            paragraph: self.paragraph,
            start: self.start,
            end: self.end,
            left: None,
            top: None,
            width: None,
        }
    }
}

pub fn slots(page: &Preview) -> Vec<Slot> {
    let mut result = vec![];
    for row in &page.regions {
        let chars: Vec<char> = row.text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let start = i;
            if chars[i] == '_' {
                while i < chars.len() && chars[i] == '_' {
                    i += 1;
                }
                if i - start < 3 {
                    continue;
                }
            } else if chars[i] == '[' {
                let Some(n) = chars[i..].iter().take(72).position(|c| *c == ']') else {
                    i += 1;
                    continue;
                };
                i += n + 1;
            } else {
                i += 1;
                continue;
            }
            let glyphs: Vec<_> = row
                .glyphs
                .iter()
                .copied()
                .filter(|g| g[4] >= start as f64 && g[5] <= i as f64 && g[6] == 0.)
                .collect();
            if !glyphs.is_empty() {
                result.push(Slot {
                    rect: Rect::around(&glyphs),
                    paragraph: row.index,
                    start,
                    end: i,
                    whole: start == 0 && i == chars.len(),
                    label: if chars[start] == '_' {
                        format!("line in paragraph {}", row.index + 1)
                    } else {
                        chars[start..i].iter().collect()
                    },
                });
            }
        }
    }
    result
}

/// For a wrapped value, highlight separately on each line.
pub fn placed(page: &Preview) -> Vec<(usize, Rect)> {
    let mut spans = vec![];
    for row in &page.regions {
        let mut run = vec![];
        let mut active = 0;
        let mut bottom = 0.0_f64;
        for g in row.glyphs.iter().chain(std::iter::once(&[0.; 7])) {
            if !run.is_empty() && (active != g[6] as usize || g[1] > bottom + 2.) {
                spans.push((active - 1, Rect::around(&run)));
                run.clear();
                bottom = 0.;
            }
            active = g[6] as usize;
            if active != 0 {
                bottom = bottom.max(g[3]);
                run.push(*g)
            }
        }
    }
    spans
}

pub struct DropPoint {
    pub edit: Edit,
    pub rect: Rect,
    pub label: &'static str,
}
fn distance(a: f64, b: f64) -> f64 {
    (a - b).abs()
}

pub fn destination(
    doc: &Document,
    page: &Preview,
    tool: &Tool,
    x: f64,
    y: f64,
) -> Option<DropPoint> {
    let kind = tool.kind;
    let mut edit = Edit {
        key: tool.key.clone(),
        kind,
        paragraph: 0,
        start: 0,
        end: 0,
        left: None,
        top: None,
        width: None,
    };
    if let Some(slot) = slots(page).iter().find(|s| s.rect.contains(x, y)) {
        if kind != Kind::Value && !slot.whole {
            return None;
        }
        return Some(DropPoint {
            edit: slot.edit(tool),
            rect: slot.rect,
            label: "Replace blank",
        });
    }
    if kind != Kind::Value {
        return None;
    }
    let mut nearest = None;
    let mut shortest = f64::MAX;
    for p in &page.regions {
        let letters: Vec<_> = p.text.chars().collect();
        for g in &p.glyphs {
            if g[6] != 0. || y < g[1] - 3. || y > g[3] + 3. {
                continue;
            }
            for (point, k) in [(g[0], g[4] as usize), (g[2], g[5] as usize)] {
                if k > 0
                    && k < letters.len()
                    && letters[k - 1].is_alphanumeric()
                    && letters[k].is_alphanumeric()
                {
                    continue;
                }
                let delta = distance(point, x);
                if delta <= 20. && delta < shortest {
                    shortest = delta;
                    edit.paragraph = p.index;
                    edit.start = k;
                    edit.end = k;
                    nearest = Some(Rect {
                        x: point,
                        y: g[1],
                        w: 1.4,
                        h: g[3] - g[1],
                    });
                }
            }
        }
    }
    if let Some(rect) = nearest {
        return Some(DropPoint {
            edit,
            rect,
            label: "Insert in paragraph",
        });
    }
    let anchor = page
        .regions
        .iter()
        .filter(|r| !r.cell)
        .min_by(|a, b| distance(a.glyphs[0][1], y).total_cmp(&distance(b.glyphs[0][1], y)))?;
    let size = &page.manifest.pages[page.page - 1];
    let width = (doc.value(&tool.key).chars().count() as f64 * 7. + 12.)
        .clamp(65., (size.width - 16.).min(420.));
    let left = (x - 3.).clamp(6., size.width - width - 6.);
    let top = (y - 7.).clamp(6., size.height - 24.);
    edit.paragraph = anchor.index;
    edit.kind = Kind::Box;
    edit.left = Some(left);
    edit.top = Some(top);
    edit.width = Some(width);
    Some(DropPoint {
        edit,
        rect: Rect {
            x: left,
            y: top,
            w: width,
            h: 16.,
        },
        label: "Place text box",
    })
}

pub fn terms(data: &Value) -> Vec<(String, String)> {
    fn visit(prefix: &str, obj: &Value, out: &mut Vec<(String, String)>) {
        if let Some(map) = obj.as_object() {
            for (k, v) in map {
                let key = format!("{prefix}{k}");
                if v.is_object() {
                    visit(&format!("{key}."), v, out);
                }
                if v.is_string() || v.is_number() {
                    out.push((key, v.as_str().map_or_else(|| v.to_string(), str::to_owned)));
                }
            }
        }
    }
    let mut out = Vec::new();
    visit("", data, &mut out);
    out.sort_by_key(|(key, _)| match key.as_str() {
        "deal.name" => 0,
        "series.name" => 1,
        "investor.name" => 2,
        "manager.name" => 3,
        "effective_date" => 4,
        _ => 5,
    });
    out
}
pub fn title(path: &str) -> String {
    if path == "investor.name" {
        return "LP name".into();
    }
    if path == "investor.address" {
        return "LP address".into();
    }
    let mut words = path.replace(['.', '_'], " ");
    if let Some(first) = words.get_mut(0..1) {
        first.make_ascii_uppercase()
    }
    words
}
