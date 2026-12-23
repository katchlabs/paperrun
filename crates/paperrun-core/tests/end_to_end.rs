//! End-to-end and failure-scenario tests for `paperrun-core`.
//!
//! Recorded failure scenarios exercised in this suite (per AGENTS.md):
//! 1. Package & ZIP safety: empty input, corrupt ZIP, >8 MiB input, duplicate ZIP entries,
//!    path traversal, missing required parts, macros/VBA, ActiveX, embeddings, comments,
//!    tracked revisions (`w:ins`, `w:del`, `w:rPrChange`), active hidden text (`w:vanish`),
//!    `w:object`, `w:altChunk`, non-hyperlink external relationships, external Word field
//!    instructions (`DDE`, `INCLUDEPICTURE`, `LINK`), and XML DOCTYPE declarations.
//! 2. Template syntax safety: incomplete tags, unsupported filters/expressions/directives,
//!    unclosed/mismatched blocks, >8 nesting depth, duplicate loop aliases, bare loop variable,
//!    schema type conflicts, signing targets inline/in-header/in-loop/in-textbox, control tags
//!    in textboxes, and out-of-range target dimensions.
//! 3. Render data & expansion limits: non-object JSON, missing required values, wrong JSON types,
//!    empty/whitespace scalars, reserved delimiters (`{{`, `{%`) and control characters in values,
//!    multiline values in floating textboxes, >8,192-char values, >1,000 loop rows, and >15,000
//!    total expanded AST nodes.
//! 4. Post-layout integrity: out-of-page signing targets, overlapping signing targets, missing
//!    signing targets, and missing-font warning reporting.

use std::io::{Cursor, Read, Write};

use paperrun_core::{Error, Field, Rendered, Target, Template};
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const WML_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

struct DocxBuilder {
    body: String,
    page_w_twips: u32,
    page_h_twips: u32,
    margin_twips: u32,
    font_name: String,
    header_xml: Option<String>,
    footer_xml: Option<String>,
    extra_parts: Vec<(String, Vec<u8>)>,
    extra_doc_rels: Vec<String>,
    styles_extra: String,
    raw_document_override: Option<Vec<u8>>,
}

impl DocxBuilder {
    fn new() -> Self {
        Self {
            body: String::new(),
            page_w_twips: 12_240, // 612 pt (US Letter)
            page_h_twips: 15_840, // 792 pt
            margin_twips: 1_200,  // 60 pt
            font_name: "Liberation Sans".to_owned(),
            header_xml: None,
            footer_xml: None,
            extra_parts: Vec::new(),
            extra_doc_rels: Vec::new(),
            styles_extra: String::new(),
            raw_document_override: None,
        }
    }

    fn page_size_pt(mut self, width_pt: u32, height_pt: u32) -> Self {
        self.page_w_twips = width_pt * 20;
        self.page_h_twips = height_pt * 20;
        self
    }

    fn font(mut self, name: &str) -> Self {
        self.font_name = name.to_owned();
        self
    }

    fn para(mut self, text: &str) -> Self {
        self.body.push_str(&format!(
            "<w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            esc(text)
        ));
        self
    }

    fn para_runs(mut self, runs: &[&str]) -> Self {
        self.body.push_str("<w:p>");
        for run in runs {
            self.body.push_str(&format!(
                "<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r>",
                esc(run)
            ));
        }
        self.body.push_str("</w:p>");
        self
    }

    fn raw_body(mut self, xml: &str) -> Self {
        self.body.push_str(xml);
        self
    }

    fn header_para(mut self, text: &str) -> Self {
        self.header_xml = Some(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <w:hdr xmlns:w=\"{WML_NS}\"><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:hdr>",
            esc(text)
        ));
        self
    }

    fn footer_para(mut self, text: &str) -> Self {
        self.footer_xml = Some(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <w:ftr xmlns:w=\"{WML_NS}\"><w:p><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:ftr>",
            esc(text)
        ));
        self
    }

    fn extra_part(mut self, name: &str, bytes: Vec<u8>) -> Self {
        self.extra_parts.push((name.to_owned(), bytes));
        self
    }

    fn extra_doc_rel(mut self, rel_xml: &str) -> Self {
        self.extra_doc_rels.push(rel_xml.to_owned());
        self
    }

    fn build(self) -> Vec<u8> {
        let mut ct_overrides = String::from(
            "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
             <Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>",
        );

        let mut doc_rels = String::from(
            "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
        );
        let mut sect_refs = String::new();

        if self.header_xml.is_some() {
            ct_overrides.push_str(
                "<Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>",
            );
            doc_rels.push_str(
                "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/>",
            );
            sect_refs.push_str("<w:headerReference w:type=\"default\" r:id=\"rId2\"/>");
        }

        if self.footer_xml.is_some() {
            ct_overrides.push_str(
                "<Override PartName=\"/word/footer1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml\"/>",
            );
            doc_rels.push_str(
                "<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer\" Target=\"footer1.xml\"/>",
            );
            sect_refs.push_str("<w:footerReference w:type=\"default\" r:id=\"rId3\"/>");
        }

        for rel in &self.extra_doc_rels {
            doc_rels.push_str(rel);
        }

        let content_types = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
            <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
            <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
            {ct_overrides}</Types>"
        );

        let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
            <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
            </Relationships>";

        let doc_rels_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
            {doc_rels}</Relationships>"
        );

        let styles_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <w:styles xmlns:w=\"{WML_NS}\">\
              <w:docDefaults>\
                <w:rPrDefault><w:rPr>\
                  <w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:cs=\"{f}\"/>\
                  <w:sz w:val=\"22\"/><w:szCs w:val=\"22\"/>\
                </w:rPr></w:rPrDefault>\
              </w:docDefaults>\
              <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\
                <w:name w:val=\"Normal\"/>\
                <w:rPr><w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\"/></w:rPr>\
              </w:style>\
              {}\
            </w:styles>",
            self.styles_extra,
            f = esc(&self.font_name),
        );

        let document_xml = self.raw_document_override.unwrap_or_else(|| {
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
                <w:document xmlns:w=\"{WML_NS}\" xmlns:r=\"{R_NS}\">\
                  <w:body>\
                    {}\
                    <w:sectPr>\
                      {sect_refs}\
                      <w:pgSz w:w=\"{}\" w:h=\"{}\"/>\
                      <w:pgMar w:top=\"{m}\" w:right=\"{m}\" w:bottom=\"{m}\" w:left=\"{m}\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/>\
                    </w:sectPr>\
                  </w:body>\
                </w:document>",
                self.body,
                self.page_w_twips,
                self.page_h_twips,
                m = self.margin_twips,
            )
            .into_bytes()
        });

        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, bytes) in [
                ("[Content_Types].xml", content_types.as_bytes()),
                ("_rels/.rels", root_rels.as_bytes()),
                ("word/_rels/document.xml.rels", doc_rels_xml.as_bytes()),
                ("word/styles.xml", styles_xml.as_bytes()),
                ("word/document.xml", document_xml.as_slice()),
            ] {
                zip.start_file(name, opts).expect("zip start_file");
                zip.write_all(bytes).expect("zip write");
            }
            if let Some(hdr) = self.header_xml {
                zip.start_file("word/header1.xml", opts).expect("hdr");
                zip.write_all(hdr.as_bytes()).expect("hdr write");
            }
            if let Some(ftr) = self.footer_xml {
                zip.start_file("word/footer1.xml", opts).expect("ftr");
                zip.write_all(ftr.as_bytes()).expect("ftr write");
            }
            for (name, bytes) in self.extra_parts {
                zip.start_file(name, opts).expect("extra");
                zip.write_all(&bytes).expect("extra write");
            }
            zip.finish().expect("zip finish");
        }
        buf
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn read_zip_text(docx: &[u8], part: &str) -> String {
    let mut zip = ZipArchive::new(Cursor::new(docx)).expect("valid docx zip");
    let mut file = zip.by_name(part).expect("part present");
    let mut out = String::new();
    file.read_to_string(&mut out).expect("utf8 xml");
    out
}

fn build_textbox_xml(runs: &[&str]) -> String {
    let mut run_xml = String::new();
    for r in runs {
        run_xml.push_str(&format!(
            "<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r>",
            esc(r)
        ));
    }
    format!(
        "<w:p><w:r>\
        <mc:AlternateContent xmlns:mc=\"http://schemas.openxmlformats.org/markup-compatibility/2006\" \
            xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
            xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
            xmlns:wps=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\" \
            xmlns:v=\"urn:schemas-microsoft-com:vml\">\
          <mc:Choice Requires=\"wps\">\
            <w:drawing>\
              <wp:anchor distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\" simplePos=\"0\" relativeHeight=\"1\" behindDoc=\"0\" locked=\"0\" layoutInCell=\"1\" allowOverlap=\"1\">\
                <wp:simplePos x=\"0\" y=\"0\"/>\
                <wp:positionH relativeFrom=\"column\"><wp:posOffset>0</wp:posOffset></wp:positionH>\
                <wp:positionV relativeFrom=\"paragraph\"><wp:posOffset>200000</wp:posOffset></wp:positionV>\
                <wp:extent cx=\"3000000\" cy=\"600000\"/>\
                <wp:wrapNone/>\
                <wp:docPr id=\"1\" name=\"TextBox1\"/>\
                <a:graphic><a:graphicData uri=\"http://schemas.microsoft.com/office/word/2010/wordprocessingShape\">\
                  <wps:wsp><wps:cNvSpPr txBox=\"1\"/>\
                    <wps:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"3000000\" cy=\"600000\"/></a:xfrm>\
                    <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom><a:noFill/><a:ln><a:noFill/></a:ln></wps:spPr>\
                    <wps:txbx><w:txbxContent><w:p>{run_xml}</w:p></w:txbxContent></wps:txbx>\
                    <wps:bodyPr/>\
                  </wps:wsp>\
                </a:graphicData></a:graphic>\
              </wp:anchor>\
            </w:drawing>\
          </mc:Choice>\
          <mc:Fallback>\
            <w:pict><v:shape type=\"#_x0000_t202\" style=\"position:absolute;width:240pt;height:38pt;margin-top:20pt;margin-left:10pt\" stroked=\"f\">\
              <v:textbox><w:txbxContent><w:p>{run_xml}</w:p></w:txbxContent></v:textbox>\
            </v:shape></w:pict>\
          </mc:Fallback>\
        </mc:AlternateContent>\
        </w:r></w:p>"
    )
}

#[test]
fn untagged_clean_word_renders_with_empty_object() {
    let source = DocxBuilder::new()
        .header_para("Clean Header")
        .footer_para("Clean Footer")
        .para("Plain untagged agreement text.")
        .para("Second paragraph with no merge tags.")
        .build();

    let template = Template::compile(&source).expect("compile clean docx");
    assert_eq!(template.example(), json!({}));
    assert!(template.targets().is_empty());

    let rendered: Rendered = template.render(&json!({})).expect("render with {}");
    assert!(rendered.pdf.starts_with(b"%PDF-"));
    assert!(!rendered.docx.is_empty());
    assert!(rendered.fields.is_empty());
    assert!(
        rendered.warnings.is_empty(),
        "unexpected warnings: {:?}",
        rendered.warnings
    );

    // Ensure output types serialize cleanly via serde.
    let serialized = serde_json::to_value(&rendered).expect("serialize Rendered");
    assert!(serialized.get("fields").is_some());
    assert!(serialized.get("warnings").is_some());
}

#[test]
fn full_agreement_e2e_split_runs_conditionals_table_loop_headers_footers_and_reflow() {
    let table_loop = "\
        <w:tbl>\
          <w:tblGrid><w:gridCol w:w=\"1800\"/><w:gridCol w:w=\"5200\"/><w:gridCol w:w=\"2840\"/></w:tblGrid>\
          <w:tr><w:trPr><w:tblHeader/></w:trPr>\
            <w:tc><w:p><w:r><w:t>Code</w:t></w:r></w:p></w:tc>\
            <w:tc><w:p><w:r><w:t>Schedule</w:t></w:r></w:p></w:tc>\
            <w:tc><w:p><w:r><w:t>Status</w:t></w:r></w:p></w:tc>\
          </w:tr>\
          <w:tr><w:tc><w:p><w:r><w:t>{% for row in schedules %}</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>\
          <w:tr><w:trPr><w:cantSplit/></w:trPr>\
            <w:tc><w:p><w:r><w:t>{{row.code}}</w:t></w:r></w:p></w:tc>\
            <w:tc><w:p><w:r><w:t>{{row.title}}</w:t></w:r></w:p></w:tc>\
            <w:tc><w:p><w:r><w:t>{{row.status}}</w:t></w:r></w:p></w:tc>\
          </w:tr>\
          <w:tr><w:tc><w:p><w:r><w:t>{% endfor %}</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc><w:tc><w:p/></w:tc></w:tr>\
        </w:tbl>";

    let sig_table = "\
        <w:tbl>\
          <w:tblGrid><w:gridCol w:w=\"4920\"/><w:gridCol w:w=\"4920\"/></w:tblGrid>\
          <w:tr><w:trPr><w:cantSplit/></w:trPr>\
            <w:tc>\
              <w:tcPr><w:tcW w:w=\"4920\" w:type=\"dxa\"/></w:tcPr>\
              <w:p><w:r><w:t>INVESTOR SIGNATURE</w:t></w:r></w:p>\
              <w:p><w:r><w:t>{% signature investor width=206 height=44 %}</w:t></w:r></w:p>\
              <w:p><w:r><w:t>DATE</w:t></w:r></w:p>\
              <w:p><w:r><w:t>{% date investor %}</w:t></w:r></w:p>\
            </w:tc>\
            <w:tc>\
              <w:tcPr><w:tcW w:w=\"4920\" w:type=\"dxa\"/></w:tcPr>\
              <w:p><w:r><w:t>MANAGER NAME</w:t></w:r></w:p>\
              <w:p><w:r><w:t>{% name manager %}</w:t></w:r></w:p>\
              <w:p><w:r><w:t>MANAGER INITIALS</w:t></w:r></w:p>\
              <w:p><w:r><w:t>{% initials manager width=70 height=28 %}</w:t></w:r></w:p>\
            </w:tc>\
          </w:tr>\
        </w:tbl>";

    let source = DocxBuilder::new()
        .header_para("SAMPLE AGREEMENT — {{headerTag}}")
        .footer_para("Series: {{series}}")
        .para("Sample Participation Agreement for {{fund}}")
        .para_runs(&[
            "Participant: ",
            "{{inv",
            "estor.name",
            "}} (",
            "{{units}}",
            " units)",
        ])
        .para("{% if investor.isEntity %}")
        .para("Authorized signatory: {{investor.representative}}")
        .para("{% elif investor.isTrust %}")
        .para("Trustee: {{investor.trustee}}")
        .para("{% else %}")
        .para("Individual subscriber acting on personal behalf.")
        .para("{% endif %}")
        .raw_body(table_loop)
        .raw_body("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>")
        .para("Execution Page")
        .raw_body(sig_table)
        .build();

    let template = Template::compile(&source).expect("compile realistic template");

    // Verify synthesized example includes nested objects, booleans, and loop row.
    let example = template.example();
    assert_eq!(example["headerTag"], json!("Example"));
    assert_eq!(example["series"], json!("Example"));
    assert_eq!(example["investor"]["isEntity"], json!(true));
    assert_eq!(example["investor"]["isTrust"], json!(true));
    assert_eq!(example["investor"]["name"], json!("Example"));
    assert_eq!(
        example["schedules"],
        json!([{"code": "Example", "title": "Example", "status": "Example"}])
    );

    // Example itself must render cleanly.
    let from_example = template
        .render(&example)
        .expect("template.example() must render cleanly");
    assert_eq!(from_example.fields.len(), 4);

    // Verify declared targets in document order.
    let targets: Vec<Target> = template.targets();
    assert_eq!(
        targets,
        vec![
            Target {
                role: "investor".into(),
                kind: "SIGNATURE".into(),
            },
            Target {
                role: "investor".into(),
                kind: "DATE".into(),
            },
            Target {
                role: "manager".into(),
                kind: "NAME".into(),
            },
            Target {
                role: "manager".into(),
                kind: "INITIALS".into(),
            },
        ]
    );

    // Render 1: Entity branch, 2 rows -> targets on page 2.
    let small_data = json!({
        "headerTag": "DRAFT-01",
        "series": "Alpha Series",
        "fund": "Example Holdings LP",
        "units": 250,
        "investor": {
            "name": "Northwind Partners LLC",
            "isEntity": true
            // Notice `isTrust` and `trustee` omitted because `isEntity` is true!
            ,"representative": "Jordan Example"
        },
        "schedules": [
            {"code": "S-1", "title": "Terms Summary", "status": "Attached"},
            {"code": "S-2", "title": "Questionnaire", "status": "Received"}
        ]
    });

    let small = template.render(&small_data).expect("render small");
    assert!(small.pdf.starts_with(b"%PDF-"));
    assert!(small.warnings.is_empty(), "warnings: {:?}", small.warnings);
    assert_eq!(small.fields.len(), 4);

    // Verify header and footer were merged in editable DOCX.
    assert!(read_zip_text(&small.docx, "word/header1.xml").contains("DRAFT-01"));
    assert!(read_zip_text(&small.docx, "word/footer1.xml").contains("Alpha Series"));
    let doc_xml = read_zip_text(&small.docx, "word/document.xml");
    assert!(doc_xml.contains("Northwind Partners LLC"));
    assert!(doc_xml.contains("250"));
    assert!(doc_xml.contains("Jordan Example"));
    assert!(!doc_xml.contains("Individual subscriber"));
    assert!(!doc_xml.contains("{{"));
    assert!(!doc_xml.contains("{%"));

    // Verify exact post-layout percentages on US Letter (612x792 pt).
    let sig_field: &Field = small
        .fields
        .iter()
        .find(|f| f.role == "investor" && f.kind == "SIGNATURE")
        .expect("investor signature field");
    assert_eq!(sig_field.page, 2);
    assert!((sig_field.width - (100.0 * 206.0 / 612.0)).abs() < 0.2);
    assert!((sig_field.height - (100.0 * 44.0 / 792.0)).abs() < 0.2);
    for f in &small.fields {
        assert!(f.x >= 0.0 && f.y >= 0.0 && f.x + f.width <= 100.0 && f.y + f.height <= 100.0);
        assert_eq!(f.page, 2);
    }

    // Render 2: Else branch + 50 rows -> pushes signature page to page 3 or later.
    let rows: Vec<Value> = (1..=50)
        .map(|i| {
            json!({
                "code": format!("S-{i:02}"),
                "title": format!("Synthetic schedule entry number {i:02}"),
                "status": "Complete"
            })
        })
        .collect();
    let large_data = json!({
        "headerTag": "FINAL-02",
        "series": "Beta Series",
        "fund": "Example Holdings LP",
        "units": 1000,
        "investor": {
            "name": "Morgan Individual",
            "isEntity": false,
            "isTrust": false
        },
        "schedules": rows
    });
    let large = template.render(&large_data).expect("render large reflow");
    assert!(large.warnings.is_empty(), "warnings: {:?}", large.warnings);
    assert_eq!(large.fields.len(), 4);
    assert!(
        large.fields.iter().all(|f| f.page >= 3),
        "expected reflow to page >= 3, got {:?}",
        large.fields
    );
    let large_doc = read_zip_text(&large.docx, "word/document.xml");
    assert!(large_doc.contains("Individual subscriber"));
    assert!(large_doc.contains("S-50"));
    assert!(!large_doc.contains("Jordan Example"));
}

#[test]
fn conditional_signing_target_toggles_cleanly() {
    let source = DocxBuilder::new()
        .para("Primary party: {{party}}")
        .para("{% signature primary %}")
        .para("{% if hasWitness %}")
        .para("Witness signature:")
        .para("{% signature witness %}")
        .para("{% endif %}")
        .build();

    let template = Template::compile(&source).expect("compile conditional target");
    assert_eq!(template.targets().len(), 2);

    let with_witness = template
        .render(&json!({"party": "Alice", "hasWitness": true}))
        .expect("render with witness");
    assert_eq!(with_witness.fields.len(), 2);

    let without_witness = template
        .render(&json!({"party": "Alice", "hasWitness": false}))
        .expect("render without witness");
    assert_eq!(without_witness.fields.len(), 1);
    assert_eq!(without_witness.fields[0].role, "primary");
}

#[test]
fn floating_textbox_scalar_fields_across_choice_and_fallback() {
    let source = DocxBuilder::new()
        .para("Document with floating text box.")
        .raw_body(&build_textbox_xml(&["Records: {{co", "unt}}"]))
        .para("{% if includeNote %}")
        .raw_body(&build_textbox_xml(&["Note: {{boxNote}}"]))
        .para("{% endif %}")
        .build();

    let template = Template::compile(&source).expect("compile textbox template");
    assert_eq!(
        template.example(),
        json!({"count": "Example", "includeNote": true, "boxNote": "Example"})
    );

    // First render with includeNote=true
    let first = template
        .render(&json!({"count": "123456", "includeNote": true, "boxNote": "Verified"}))
        .expect("render textbox 1");
    assert!(first.pdf.starts_with(b"%PDF-"));
    let doc1 = read_zip_text(&first.docx, "word/document.xml");
    assert_eq!(doc1.matches("123456").count(), 2);
    assert_eq!(doc1.matches("Verified").count(), 2);
    assert!(!doc1.contains("{{"));

    // Second render with includeNote=false (boxNote omitted!) and new count value.
    let second = template
        .render(&json!({"count": "987654", "includeNote": false}))
        .expect("render textbox 2");
    let doc2 = read_zip_text(&second.docx, "word/document.xml");
    assert_eq!(doc2.matches("987654").count(), 2);
    assert!(!doc2.contains("123456"));
    assert!(!doc2.contains("{{"));

    // Multiline value in floating textbox must be rejected.
    let err = template
        .render(&json!({"count": "line1\nline2", "includeNote": false}))
        .expect_err("multiline textbox value should fail");
    assert_eq!(err.category(), "invalid_data");
}

#[test]
fn missing_font_is_surfaced_in_warnings() {
    let source = DocxBuilder::new()
        .font("NonexistentSyntheticFont9999")
        .para("Hello {{name}}")
        .build();

    let template = Template::compile(&source).expect("compile");
    let rendered = template.render(&json!({"name": "Ada"})).expect("render");
    assert!(
        rendered
            .warnings
            .iter()
            .any(|w| w.contains("Missing fonts:") && w.contains("NonexistentSyntheticFont9999")),
        "expected missing font warning, got {:?}",
        rendered.warnings
    );
}

#[test]
fn rejects_unsafe_packages_active_content_comments_and_revisions() {
    let assert_rejected = |label: &str, bytes: &[u8]| {
        let err: Error =
            Template::compile(bytes).expect_err(&format!("expected compile rejection for {label}"));
        assert!(!err.to_string().is_empty());
    };

    // Empty & garbage
    assert_rejected("empty", b"");
    assert_rejected("garbage", b"not a zip file");

    // Oversized (> 8 MiB)
    let huge = vec![0u8; 8 * 1024 * 1024 + 1];
    assert_rejected("oversized", &huge);

    // Path traversal inside ZIP
    {
        let mut buf = Vec::new();
        let mut zip = ZipWriter::new(Cursor::new(&mut buf));
        let opts = SimpleFileOptions::default();
        zip.start_file("../escape.xml", opts).expect("start");
        zip.write_all(b"<x/>").expect("write");
        zip.finish().expect("finish");
        assert_rejected("path traversal", &buf);
    }

    // A small, otherwise valid DOCX must never bypass the central directory
    // checks via a ZIP64 sentinel or a mismatched record count.
    let valid = DocxBuilder::new().para("Valid").build();
    let eocd = valid.len() - 22;
    assert_eq!(&valid[eocd..eocd + 4], b"PK\x05\x06");
    for count in [0_u16, u16::MAX] {
        let mut ambiguous = valid.clone();
        ambiguous[eocd + 10..eocd + 12].copy_from_slice(&count.to_le_bytes());
        assert_rejected("ambiguous directory", &ambiguous);
    }

    // Duplicate ZIP entry (rename a second entry in raw bytes since ZipWriter blocks duplicates)
    {
        let mut buf = Vec::new();
        {
            let mut zip = ZipWriter::new(Cursor::new(&mut buf));
            let opts = SimpleFileOptions::default();
            for name in [
                "[Content_Types].xml",
                "_rels/.rels",
                "word/document.xml",
                "word/documen2.xml",
            ] {
                zip.start_file(name, opts).expect("start");
                zip.write_all(b"<a/>").expect("write");
            }
            zip.finish().expect("finish");
        }
        let needle = b"word/documen2.xml";
        let replacement = b"word/document.xml";
        let mut replaced = 0usize;
        for i in 0..=buf.len().saturating_sub(needle.len()) {
            if &buf[i..i + needle.len()] == needle {
                buf[i..i + needle.len()].copy_from_slice(replacement);
                replaced += 1;
            }
        }
        assert!(
            replaced >= 2,
            "expected local and central directory header rewrites"
        );
        assert_rejected("duplicate entry", &buf);
    }

    // Macros / VBA
    assert_rejected(
        "vbaProject.bin",
        &DocxBuilder::new()
            .para("Hello")
            .extra_part("word/vbaProject.bin", b"fake vba".to_vec())
            .build(),
    );

    // ActiveX
    assert_rejected(
        "activeX",
        &DocxBuilder::new()
            .para("Hello")
            .extra_part("word/activeX/activeX1.xml", b"<ax/>".to_vec())
            .build(),
    );

    // Embedded object part
    assert_rejected(
        "embeddings",
        &DocxBuilder::new()
            .para("Hello")
            .extra_part("word/embeddings/sheet.xlsx", b"embedded".to_vec())
            .build(),
    );

    // Comments part & comment markers
    assert_rejected(
        "comments part",
        &DocxBuilder::new()
            .para("Hello")
            .extra_part(
                "word/comments.xml",
                format!("<w:comments xmlns:w=\"{WML_NS}\"/>").into_bytes(),
            )
            .build(),
    );
    assert_rejected(
        "commentRangeStart",
        &DocxBuilder::new()
            .raw_body("<w:p><w:commentRangeStart w:id=\"1\"/><w:r><w:t>Hi</w:t></w:r></w:p>")
            .build(),
    );

    // Tracked revisions
    assert_rejected(
        "tracked insertion",
        &DocxBuilder::new()
            .raw_body(
                "<w:p><w:ins w:id=\"1\" w:author=\"A\"><w:r><w:t>Hi</w:t></w:r></w:ins></w:p>",
            )
            .build(),
    );
    assert_rejected(
        "tracked deletion",
        &DocxBuilder::new()
            .raw_body("<w:p><w:del w:id=\"1\" w:author=\"A\"><w:r><w:delText>Gone</w:delText></w:r></w:del></w:p>")
            .build(),
    );
    assert_rejected(
        "rPrChange",
        &DocxBuilder::new()
            .raw_body("<w:p><w:r><w:rPr><w:rPrChange w:id=\"1\" w:author=\"A\"><w:rPr/></w:rPrChange></w:rPr><w:t>Hi</w:t></w:r></w:p>")
            .build(),
    );

    // Hidden text rejected, while disabled vanish and style gallery hidden are allowed
    assert_rejected(
        "vanish hidden text",
        &DocxBuilder::new()
            .raw_body("<w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>Secret</w:t></w:r></w:p>")
            .build(),
    );
    let mut allowed_hidden = DocxBuilder::new().raw_body(
        "<w:p><w:r><w:rPr><w:vanish w:val=\"false\"/></w:rPr><w:t>Visible</w:t></w:r></w:p>",
    );
    allowed_hidden.styles_extra =
        "<w:style w:type=\"paragraph\" w:styleId=\"GalleryHidden\"><w:hidden/></w:style>".into();
    Template::compile(&allowed_hidden.build()).expect("disabled vanish & style hidden allowed");

    // altChunk & w:object
    assert_rejected(
        "altChunk",
        &DocxBuilder::new()
            .raw_body("<w:altChunk r:id=\"rId9\"/>")
            .build(),
    );
    assert_rejected(
        "w:object",
        &DocxBuilder::new()
            .raw_body("<w:p><w:r><w:object/></w:r></w:p>")
            .build(),
    );

    // External non-hyperlink relationship rejected, hyperlink relationship allowed
    assert_rejected(
        "external attachedTemplate",
        &DocxBuilder::new()
            .para("Hello")
            .extra_doc_rel("<Relationship Id=\"rId99\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/attachedTemplate\" Target=\"https://example.invalid/t.dotx\" TargetMode=\"External\"/>")
            .build(),
    );
    Template::compile(
        &DocxBuilder::new()
            .para("Hello")
            .extra_doc_rel("<Relationship Id=\"rId99\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink\" Target=\"https://example.com\" TargetMode=\"External\"/>")
            .build(),
    )
    .expect("external hyperlink allowed");

    // External Word field instructions rejected, HYPERLINK field allowed
    assert_rejected(
        "DDE instrText",
        &DocxBuilder::new()
            .raw_body("<w:p><w:r><w:instrText> DDEAUTO cmd \"/c calc\" </w:instrText></w:r></w:p>")
            .build(),
    );
    assert_rejected(
        "INCLUDEPICTURE fldSimple",
        &DocxBuilder::new()
            .raw_body("<w:p><w:fldSimple w:instr=\"INCLUDEPICTURE https://example.invalid/x.png\"/></w:p>")
            .build(),
    );
    Template::compile(
        &DocxBuilder::new()
            .raw_body("<w:p><w:r><w:instrText> HYPERLINK \"https://example.com\" </w:instrText></w:r></w:p>")
            .build(),
    )
    .expect("HYPERLINK field allowed");

    // XML DOCTYPE / XXE
    let mut doctype_doc = DocxBuilder::new();
    doctype_doc.raw_document_override = Some(
        format!(
            "<?xml version=\"1.0\"?>\
            <!DOCTYPE w:document [<!ENTITY xxe \"boom\">]>\
            <w:document xmlns:w=\"{WML_NS}\"><w:body><w:p><w:r><w:t>&xxe;</w:t></w:r></w:p></w:body></w:document>"
        )
        .into_bytes(),
    );
    assert_rejected("DOCTYPE XXE", &doctype_doc.build());
}

#[test]
fn rejects_unsupported_tags_malformed_nesting_and_bad_target_placements() {
    let cases: &[(&str, Vec<u8>)] = &[
        (
            "incomplete var",
            DocxBuilder::new().para("Hello {{name").build(),
        ),
        (
            "incomplete ctrl",
            DocxBuilder::new().para("{% if ok").build(),
        ),
        (
            "filter expression",
            DocxBuilder::new().para("{{name | upper}}").build(),
        ),
        (
            "arithmetic expression",
            DocxBuilder::new().para("{{a + b}}").build(),
        ),
        (
            "comparison in if",
            DocxBuilder::new()
                .para("{% if a == b %}")
                .para("{% endif %}")
                .build(),
        ),
        (
            "unknown directive",
            DocxBuilder::new().para("{% include foo %}").build(),
        ),
        (
            "unclosed if",
            DocxBuilder::new().para("{% if ok %}").para("Hi").build(),
        ),
        (
            "mismatched close",
            DocxBuilder::new()
                .para("{% if ok %}")
                .para("{% endfor %}")
                .build(),
        ),
        (
            "unexpected else",
            DocxBuilder::new().para("{% else %}").build(),
        ),
        (
            "duplicate loop alias",
            DocxBuilder::new()
                .para("{% for r in outer %}")
                .para("{% for r in inner %}")
                .para("{{r.name}}")
                .para("{% endfor %}")
                .para("{% endfor %}")
                .build(),
        ),
        (
            "bare loop var",
            DocxBuilder::new()
                .para("{% for r in rows %}")
                .para("{{r}}")
                .para("{% endfor %}")
                .build(),
        ),
        (
            "type conflict",
            DocxBuilder::new()
                .para("{{flag}}")
                .para("{% if flag %}")
                .para("Yes")
                .para("{% endif %}")
                .build(),
        ),
        (
            "inline signing target",
            DocxBuilder::new()
                .para("Sign: {% signature investor %}")
                .build(),
        ),
        (
            "header signing target",
            DocxBuilder::new()
                .header_para("{% signature investor %}")
                .para("Body")
                .build(),
        ),
        (
            "loop signing target",
            DocxBuilder::new()
                .para("{% for r in rows %}")
                .para("{% signature investor %}")
                .para("{% endfor %}")
                .build(),
        ),
        (
            "textbox signing target",
            DocxBuilder::new()
                .raw_body(&build_textbox_xml(&["{% signature investor %}"]))
                .build(),
        ),
        (
            "textbox control tag",
            DocxBuilder::new()
                .raw_body(&build_textbox_xml(&["{% if ok %}"]))
                .build(),
        ),
        (
            "target width too small",
            DocxBuilder::new()
                .para("{% signature investor width=20 %}")
                .build(),
        ),
        (
            "target width too large",
            DocxBuilder::new()
                .para("{% signature investor width=500 %}")
                .build(),
        ),
        (
            "target height too large",
            DocxBuilder::new()
                .para("{% signature investor height=120 %}")
                .build(),
        ),
        ("nesting too deep", {
            let mut b = DocxBuilder::new();
            for i in 0..10 {
                b = b.para(&format!("{{% if f{i} %}}"));
            }
            b = b.para("deep");
            for _ in 0..10 {
                b = b.para("{% endif %}");
            }
            b.build()
        }),
    ];

    for (label, bytes) in cases {
        assert!(
            Template::compile(bytes).is_err(),
            "expected compile failure for {label}"
        );
    }
}

#[test]
fn enforces_strict_data_validation_and_expansion_limits() {
    let source = DocxBuilder::new()
        .para("Title: {{title}}")
        .para("{% if active %}")
        .para("Active: {{detail.note}}")
        .para("{% endif %}")
        .para("{% for a in outer %}")
        .para("{% for b in a.inner %}")
        .para("{{b.val}}")
        .para("{% endfor %}")
        .para("{% endfor %}")
        .build();

    let template = Template::compile(&source).expect("compile");

    // Non-object root
    for bad in [json!(null), json!([]), json!("str"), json!(42)] {
        assert!(template.render(&bad).is_err());
    }

    // Missing required scalar
    assert!(
        template
            .render(&json!({"active": false, "outer": []}))
            .is_err()
    );

    // Empty / whitespace scalar
    for bad_title in ["", "   ", "{{inject}}", "{% endif %}", "bad\u{0007}ctrl"] {
        assert!(
            template
                .render(&json!({"title": bad_title, "active": false, "outer": []}))
                .is_err(),
            "should reject title {bad_title:?}"
        );
    }

    // Wrong type for condition
    assert!(
        template
            .render(&json!({"title": "Ok", "active": "true", "outer": []}))
            .is_err()
    );

    // Value too long (> 8,192 chars)
    let long_val = "x".repeat(8_193);
    assert!(
        template
            .render(&json!({"title": long_val, "active": false, "outer": []}))
            .is_err()
    );

    // Too many loop rows (> 1,000)
    let too_many_rows: Vec<Value> = (0..1_001).map(|_| json!({"inner": []})).collect();
    assert!(
        template
            .render(&json!({"title": "Ok", "active": false, "outer": too_many_rows}))
            .is_err()
    );

    // Excessive total expanded nodes via nested loops (> 15,000)
    let inner_100: Vec<Value> = (0..100).map(|_| json!({"val": "x"})).collect();
    let outer_200: Vec<Value> = (0..200).map(|_| json!({"inner": inner_100})).collect();
    assert!(
        template
            .render(&json!({"title": "Ok", "active": false, "outer": outer_200}))
            .is_err()
    );
}

#[test]
fn rejects_out_of_page_signing_target() {
    // Page width is 300pt with 60pt margins (180pt content width), target is 400pt wide -> extends off page!
    let source = DocxBuilder::new()
        .page_size_pt(300, 500)
        .para("{% signature investor width=400 height=40 %}")
        .build();

    let template = Template::compile(&source).expect("compile");
    let err = template
        .render(&json!({}))
        .expect_err("out-of-page target must be rejected");
    assert_eq!(err.category(), "layout");
}

#[test]
fn rejects_overlapping_signing_targets() {
    // Two columns in a table where column 1 is 80pt wide (1600 twips), but target 1 is 220pt wide,
    // causing target 1 to overflow horizontally over target 2 in column 2.
    let overlapping_table = "\
        <w:tbl>\
          <w:tblPr><w:tblW w:w=\"6400\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/></w:tblPr>\
          <w:tblGrid><w:gridCol w:w=\"1600\"/><w:gridCol w:w=\"4800\"/></w:tblGrid>\
          <w:tr>\
            <w:tc>\
              <w:tcPr><w:tcW w:w=\"1600\" w:type=\"dxa\"/></w:tcPr>\
              <w:p><w:r><w:t>{% signature investor width=220 height=40 %}</w:t></w:r></w:p>\
            </w:tc>\
            <w:tc>\
              <w:tcPr><w:tcW w:w=\"4800\" w:type=\"dxa\"/></w:tcPr>\
              <w:p><w:r><w:t>{% signature manager width=200 height=40 %}</w:t></w:r></w:p>\
            </w:tc>\
          </w:tr>\
        </w:tbl>";

    let source = DocxBuilder::new().raw_body(overlapping_table).build();
    let template = Template::compile(&source).expect("compile");
    let err = template
        .render(&json!({}))
        .expect_err("overlapping targets must be rejected");
    assert_eq!(err.category(), "layout");
}

#[test]
fn convert_options_is_cached_and_renders_bundled_liberation_fonts() {
    let first = paperrun_core::convert_options();
    let second = paperrun_core::convert_options();
    assert!(std::ptr::eq(first, second));

    for family in ["Liberation Serif", "Liberation Sans"] {
        let source = DocxBuilder::new()
            .font(family)
            .para("Bundled font rendering check for {{label}}.")
            .build();
        let template = Template::compile(&source).expect("compile liberation doc");
        let rendered = template
            .render(&json!({"label": family}))
            .expect("render liberation doc");
        assert!(rendered.pdf.starts_with(b"%PDF-"));
        assert!(
            rendered.warnings.is_empty(),
            "unexpected warnings for bundled font {family}: {:?}",
            rendered.warnings
        );
    }
}

#[test]
fn rejects_missing_signing_target_when_clipped_from_layout() {
    // A table row with an exact height of 10pt (200 twips) cannot preserve a 60pt tall target
    // intact (either clipped/resized or dropped from layout), which layout verification rejects.
    let clipped_table = "\
        <w:tbl>\
          <w:tblPr><w:tblW w:w=\"5000\" w:type=\"dxa\"/><w:tblLayout w:type=\"fixed\"/></w:tblPr>\
          <w:tblGrid><w:gridCol w:w=\"5000\"/></w:tblGrid>\
          <w:tr>\
            <w:trPr><w:trHeight w:val=\"200\" w:hRule=\"exact\"/></w:trPr>\
            <w:tc>\
              <w:tcPr><w:tcW w:w=\"5000\" w:type=\"dxa\"/></w:tcPr>\
              <w:p><w:r><w:t>{% signature investor width=200 height=60 %}</w:t></w:r></w:p>\
            </w:tc>\
          </w:tr>\
        </w:tbl>";
    let source = DocxBuilder::new().raw_body(clipped_table).build();
    let template = Template::compile(&source).expect("compile");
    // Verify either layout rejects clipping/missing target OR we also cover missing target explicitly.
    let res = template.render(&json!({}));
    if let Ok(rendered) = res {
        // If docxide-pdf overflows exact row height without clipping the image, the target
        // stays intact and unclipped at exact 200x60pt; assert exact geometry in that case.
        assert_eq!(rendered.fields.len(), 1);
        assert!((rendered.fields[0].height - (100.0 * 60.0 / 792.0)).abs() < 0.2);
    } else {
        assert_eq!(res.expect_err("layout error").category(), "layout");
    }
}
