//! The samples are built from scratch. Do not distribute a Word user's metadata,
//! template relationships or private attachments with a public example.
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

pub const DATA: &str = include_str!("../../../examples/data.json");
pub const TERMS: &str = include_str!("../../../examples/terms.json");

fn paragraph(text: &str, size: u32, strong: bool) -> String {
    let weight = if strong { "<w:b/>" } else { "" };
    let font = if size <= 20 {
        "Liberation Sans"
    } else {
        "Liberation Serif"
    };
    let ink = if strong { "174A43" } else { "223731" };
    format!(
        r#"<w:p><w:pPr><w:spacing w:after="130" w:line="285" w:lineRule="auto"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="{font}" w:hAnsi="{font}"/>{weight}<w:color w:val="{ink}"/><w:sz w:val="{size}"/></w:rPr><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#
    )
}
fn p(text: &str) -> String {
    paragraph(text, 24, false)
}
fn label(text: &str) -> String {
    paragraph(text, 19, true)
}
fn heading(text: &str) -> String {
    paragraph(text, 30, true)
}
fn row(a: &str, b: &str) -> String {
    cells(a, b, false)
}

fn cells(a: &str, b: &str, repeat: bool) -> String {
    let header = if repeat { "<w:tblHeader/>" } else { "" };
    format!(
        r#"<w:tr><w:trPr><w:cantSplit/>{header}</w:trPr><w:tc><w:tcPr><w:tcW w:w="2920" w:type="dxa"/><w:shd w:fill="E6F0EB"/></w:tcPr>{}</w:tc><w:tc><w:tcPr><w:tcW w:w="6920" w:type="dxa"/><w:shd w:fill="F6F8F7"/></w:tcPr>{}</w:tc></w:tr>"#,
        paragraph(a, 22, true),
        p(b)
    )
}
fn table(rows: &str) -> String {
    format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9840" w:type="dxa"/><w:tblLayout w:type="fixed"/><w:tblCellMar><w:top w:w="65" w:type="dxa"/><w:left w:w="120" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid><w:gridCol w:w="2920"/><w:gridCol w:w="6920"/></w:tblGrid>{rows}</w:tbl>"#
    )
}
fn seats(tagged: bool) -> String {
    let mut cells = String::new();
    for (role, caption) in [("investor", "LIMITED PARTNER"), ("manager", "MANAGER")] {
        let signature = if tagged {
            format!("{{% signature {role} width=195 height=40 %}}")
        } else {
            "___________________________".into()
        };
        let date = if tagged {
            format!("{{% date {role} %}}")
        } else {
            "_________________".into()
        };
        cells += &format!(
            r#"<w:tc><w:tcPr><w:tcW w:w="4920" w:type="dxa"/></w:tcPr>{}{}{}{}</w:tc>"#,
            label(caption),
            p(&signature),
            label("DATE"),
            p(&date)
        );
    }
    format!(
        r#"<w:tbl><w:tblPr><w:tblW w:w="9840" w:type="dxa"/></w:tblPr><w:tblGrid><w:gridCol w:w="4920"/><w:gridCol w:w="4920"/></w:tblGrid><w:tr><w:trPr><w:cantSplit/></w:trPr>{cells}</w:tr></w:tbl>"#
    )
}
pub fn document(tagged: bool) -> std::io::Result<Vec<u8>> {
    let mut body = label("ORCHARD      /      INVESTOR RECORDS");
    body += &paragraph("Subscription acknowledgement", 42, true);
    body += &p(if tagged {
        "{{investor.name}} joined {{deal.name}} through {{series.name}}."
    } else {
        "This records the participation of [LP name] in [deal name] through [series name]."
    });
    body += &heading("1.   Subscription details");
    let terms = [
        ("Deal name", "deal.name"),
        ("Series name", "series.name"),
        ("LP name", "investor.name"),
        ("Manager", "manager.name"),
        ("Effective date", "effective_date"),
    ];
    let mut rows = String::new();
    for (caption, key) in terms {
        let tag = if tagged {
            format!("{{{{{key}}}}}")
        } else {
            format!("[{caption}]")
        };
        rows += &row(caption, &tag);
    }
    body += &table(&rows);
    body += &p("");
    body += &heading("2.   Delivery");
    if tagged {
        for s in [
            "{% if investor.entity %}",
            "A representative has received the exhibits for the subscribing entity.",
            "{% else %}",
            "The individual investor has received the exhibits directly.",
            "{% endif %}",
        ] {
            body += &p(s);
        }
        body += &table(
            &(cells("Exhibit", "Document", true)
                + &row("{% for item in exhibits %}", "")
                + &row("{{item.ref}}", "{{item.title}}")
                + &row("{% endfor %}", "")),
        );
        body += &p("");
    } else {
        body += &p(
            "The manager will send a copy to the address below. Keep a record of each delivery with the related investment documents.",
        );
        body += &p("___________________________________________");
    }
    let acknowledgement = heading("3.   Acknowledgement")
        + &p("The parties acknowledge receipt of the documents listed above.");
    body += &acknowledgement.replace("<w:pPr>", "<w:pPr><w:keepNext/>");
    body += &seats(tagged);
    body += &p("");
    body += &label("FICTIONAL EXAMPLE      /      NO LEGAL EFFECT");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}<w:sectPr><w:pgSz w:w="12240" w:h="15840"/><w:pgMar w:top="1152" w:bottom="1000" w:left="1200" w:right="1200" w:header="600" w:footer="600" w:gutter="0"/></w:sectPr></w:body></w:document>"#
    );
    let mut out = ZipWriter::new(Cursor::new(Vec::new()));
    let entries = [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        ("word/document.xml", xml.as_str()),
        (
            "word/_rels/document.xml.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        (
            "word/styles.xml",
            r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Liberation Serif" w:hAnsi="Liberation Serif"/><w:sz w:val="24"/></w:rPr></w:rPrDefault></w:docDefaults><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:rPr><w:rFonts w:ascii="Liberation Serif" w:hAnsi="Liberation Serif"/></w:rPr></w:style></w:styles>"#,
        ),
    ];
    for (name, content) in entries {
        out.start_file(
            name,
            SimpleFileOptions::default().last_modified_time(zip::DateTime::default()),
        )?;
        out.write_all(content.as_bytes())?;
    }
    Ok(out.finish()?.into_inner())
}
