//! Run the distributed binary with no frontend, Office packages or network
//! services. These tests exercise actual worker processes and downloadable files.
use reqwest::blocking::{
    Client, Response,
    multipart::{Form, Part},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{BufRead, BufReader, Cursor, Read},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};
use zip::ZipArchive;

const PROGRAM: &str = env!("CARGO_BIN_EXE_merge-lab");
const SAMPLE: &str = include_str!("../../../examples/data.json");

struct Server {
    process: Child,
    url: String,
    client: Client,
}
impl Server {
    fn start(auth: bool) -> Self {
        let mut command = Command::new(PROGRAM);
        command
            .env_remove("MERGE_TOKEN")
            .env_remove("MERGE_WEB_ROOT");
        if auth {
            command.env("MERGE_TOKEN", "local-only-example-token-for-http-tests");
        }
        let mut process = command
            .args([
                "serve",
                "--bind",
                "127.0.0.1:0",
                "--workers",
                "1",
                "--timeout",
                "90",
            ])
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the server");
        let mut message = String::new();
        let mut stderr = BufReader::new(process.stderr.take().expect("capture stderr"));
        stderr.read_line(&mut message).expect("listen address");
        let url = message
            .trim()
            .strip_prefix("Merge Lab listening on ")
            .expect("boot without diagnostics")
            .to_owned();
        let client = Client::builder()
            .timeout(Duration::from_secs(100))
            .no_proxy()
            .build()
            .expect("HTTP client");
        Self {
            process,
            url,
            client,
        }
    }

    fn file(&self, path: &str) -> Vec<u8> {
        self.client
            .get(format!("{}{path}", self.url))
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .unwrap()
            .to_vec()
    }
    fn post(&self, path: &str, form: Form) -> Response {
        self.client
            .post(format!("{}{path}", self.url))
            .multipart(form)
            .send()
            .unwrap()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn upload(doc: &[u8]) -> Form {
    Form::new().part(
        "template",
        Part::bytes(doc.to_vec()).file_name("input.docx"),
    )
}
fn read_entry(zip: &[u8], name: &str) -> Vec<u8> {
    let mut archive = ZipArchive::new(Cursor::new(zip)).expect("zip package");
    let mut bytes = vec![];
    archive
        .by_name(name)
        .expect("artifact")
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}
fn content(doc: &[u8]) -> String {
    let xml = read_entry(doc, "word/document.xml");
    let document = roxmltree::Document::parse(std::str::from_utf8(&xml).unwrap()).unwrap();
    document
        .descendants()
        .filter(|node| node.is_text())
        .filter_map(|n| n.text())
        .collect()
}
fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(&mut result, "{byte:02x}").unwrap();
    }
    result
}

#[test]
fn request_to_pdf_and_docx_preserves_roles_and_never_reuses_values() {
    let server = Server::start(false);
    let file = server.file("/examples/template.docx");
    let mut input: Value = serde_json::from_str(SAMPLE).unwrap();
    let evidence = env::var_os("MERGE_TEST_PROOFS").map(PathBuf::from);
    for expanded in [false, true] {
        if expanded {
            input["investor"] = json!({"name":"Julia & Pepper <North>", "entity":false});
            input["exhibits"] = Value::Array(
                (1..=60)
                    .map(|i| json!({"ref":format!("#{i:02}"),"title":format!("Schedule {i:02}")}))
                    .collect(),
            );
        }
        let response = server.post("/v1/render", upload(&file).text("data", input.to_string()));
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "application/zip");
        assert_eq!(response.headers()["cache-control"], "no-store");
        let bundle = response.bytes().unwrap();
        let doc = read_entry(&bundle, "document.docx");
        let pdf = read_entry(&bundle, "document.pdf");
        let manifest: Value =
            serde_json::from_slice(&read_entry(&bundle, "manifest.json")).unwrap();
        assert_eq!(digest(&pdf), manifest["pdfSha256"]);
        assert_eq!(digest(&doc), manifest["docxSha256"]);
        assert_eq!(digest(&file), manifest["templateSha256"]);
        assert_eq!(
            digest(input.to_string().as_bytes()),
            manifest["inputSha256"]
        );
        assert_eq!(manifest["warnings"], json!([]));
        let words = content(&doc);
        assert_eq!(
            words
                .matches(input["investor"]["name"].as_str().unwrap())
                .count(),
            2
        );
        assert_eq!(words.contains("individual investor"), expanded);
        assert_eq!(words.contains("Willow Ridge"), !expanded);
        assert_eq!(words.contains("Schedule 60"), expanded);
        assert!(!words.contains("{{") && !words.contains("{%"));
        let parsed = hayro::hayro_syntax::Pdf::new(pdf).unwrap();
        let count = parsed.pages().len();
        assert_eq!(count > 1, expanded);
        assert_eq!(manifest["pages"].as_array().unwrap().len(), count);
        let fields = manifest["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 4);
        for role in ["investor", "manager"] {
            for kind in ["SIGNATURE", "DATE"] {
                let f = fields
                    .iter()
                    .find(|f| f["role"] == role && f["kind"] == kind)
                    .unwrap();
                assert_eq!(f["page"], count);
                assert_eq!(f["x"].as_f64().unwrap() < 50., role == "investor");
            }
        }

        // Keep the bytes we actually checked so a reviewer can open the PDFs
        // without trying to recreate a particular render from screenshots.
        if let Some(root) = &evidence {
            let directory = root.join(if expanded { "expanded" } else { "short" });
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("template.docx"), &file).unwrap();
            fs::write(
                directory.join("data.json"),
                serde_json::to_vec_pretty(&input).unwrap(),
            )
            .unwrap();
            for part in ["document.docx", "document.pdf", "manifest.json"] {
                fs::write(directory.join(part), read_entry(&bundle, part)).unwrap();
            }
        }
    }
}

#[test]
fn editing_uses_original_offsets_rejects_stale_plans_and_exports_reusable_word() {
    let s = Server::start(false);
    let original = s.file("/examples/untagged.docx");
    let report: Value = s.post("/v1/inspect", upload(&original)).json().unwrap();
    let intro = report["paragraphs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["text"].as_str().unwrap().starts_with("This records"))
        .unwrap();
    let text = intro["text"].as_str().unwrap();
    let mut edits = vec![];
    for (blank, key) in [
        ("[LP name]", "lp.name"),
        ("[deal name]", "deal"),
        ("[series name]", "series"),
    ] {
        let offset = text.find(blank).unwrap();
        edits.push(json!({"kind":"value","paragraph":intro["index"],"start":offset,"end":offset+blank.len(),"key":key}));
    }
    let mapping = json!({"sourceSha256":report["sourceSha256"],"edits":edits});
    let prepared = s
        .post(
            "/v1/prepare",
            upload(&original).text("mapping", mapping.to_string()),
        )
        .error_for_status()
        .unwrap()
        .bytes()
        .unwrap();
    assert!(content(&prepared).contains("{{lp.name}} in {{deal}} through {{series}}"));
    let stale = s.post(
        "/v1/prepare",
        upload(&prepared).text("mapping", mapping.to_string()),
    );
    assert_eq!(stale.status(), 409);
    let mut repeated = mapping.clone();
    repeated["edits"]
        .as_array_mut()
        .unwrap()
        .push(edits[0].clone());
    assert_eq!(
        s.post(
            "/v1/prepare",
            upload(&original).text("mapping", repeated.to_string())
        )
        .status(),
        422
    );
    let values = json!({"lp":{"name":"Zoe Li"},"deal":"Summer","series":"Class B"});
    let doc = s
        .post(
            "/v1/render?format=docx",
            upload(&prepared).text("data", values.to_string()),
        )
        .error_for_status()
        .unwrap()
        .bytes()
        .unwrap();
    assert!(content(&doc).contains("Zoe Li in Summer through Class B"));
    let preview: Value = s
        .post(
            "/v1/preview",
            upload(&original)
                .text("mapping", mapping.to_string())
                .text("data", values.to_string()),
        )
        .error_for_status()
        .unwrap()
        .json()
        .unwrap();
    assert!(preview["image"].as_str().unwrap().starts_with("iVBOR"));
    assert_eq!(preview["manifest"]["templateSha256"], digest(&prepared));
    assert!(
        preview["regions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["index"] == intro["index"])
    );
}

#[test]
fn invalid_inputs_do_not_break_following_requests() {
    let s = Server::start(false);
    let file = s.file("/examples/template.docx");
    let malformed = s.post("/v1/inspect", upload(b"plain text"));
    assert_eq!(malformed.status(), 422);
    for bad in [
        "{}",
        r#"{"lp":{"name":"first","name":"second"}}"#,
        "null",
        "null extra",
    ] {
        assert_eq!(
            s.post("/v1/render", upload(&file).text("data", bad))
                .status(),
            422
        );
    }
    // The rest of this payload renders correctly. This must fail specifically
    // because choosing either of the duplicate keys would silently change text.
    let ambiguous = SAMPLE.replace(
        r#""name": "Willow Ridge Partners""#,
        r#""name":"Two Pines","name":"Willow Ridge Partners""#,
    );
    let duplicate = s.post("/v1/render", upload(&file).text("data", ambiguous));
    assert_eq!(duplicate.status(), 422);
    assert_eq!(duplicate.json::<Value>().unwrap()["code"], "invalid_input");
    let repeated = s.post(
        "/v1/render",
        upload(&file).text("data", SAMPLE).text("data", SAMPLE),
    );
    assert_eq!(repeated.status(), 422);
    let large = vec![0; 8 * 1024 * 1024 + 1];
    assert_eq!(s.post("/v1/inspect", upload(&large)).status(), 413);
    let response = s.post("/v1/render?format=pdf", upload(&file).text("data", SAMPLE));
    assert_eq!(response.status(), 200);
    assert!(response.bytes().unwrap().starts_with(b"%PDF"));
}

#[test]
fn bearer_protection_and_origin_checks_precede_rendering() {
    let s = Server::start(true);
    let source = s.file("/examples/template.docx");
    assert_eq!(s.post("/v1/inspect", upload(&source)).status(), 401);
    let url = format!("{}/v1/inspect", s.url);
    let post = || {
        s.client
            .post(&url)
            .bearer_auth("local-only-example-token-for-http-tests")
            .multipart(upload(&source))
    };
    assert_eq!(
        post()
            .header("Origin", "https://example.invalid")
            .send()
            .unwrap()
            .status(),
        403
    );
    assert_eq!(post().send().unwrap().status(), 200);
    assert_eq!(
        s.client
            .get(&url)
            .header("Host", "example.invalid")
            .send()
            .unwrap()
            .status(),
        403
    );
}

struct Files(PathBuf);
impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_builds_a_bundle_and_refuses_to_overwrite_it() {
    let dir = env::temp_dir().join(format!("merge-example-{}", std::process::id()));
    let example = Command::new(PROGRAM)
        .arg("example")
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        example.status.success(),
        "{}",
        String::from_utf8_lossy(&example.stderr)
    );
    let files = Files(dir);
    let render = || {
        Command::new(PROGRAM)
            .current_dir(&files.0)
            .args(["render", "template.docx", "data.json", "-o", "result.zip"])
            .output()
            .unwrap()
    };
    assert!(render().status.success());
    let artifact = files.0.join("result.zip");
    let bytes = fs::read(&artifact).unwrap();
    assert!(read_entry(&bytes, "document.pdf").starts_with(b"%PDF"));
    assert!(!render().status.success());
    assert_eq!(bytes, fs::read(artifact).unwrap());
}

#[test]
fn a_visible_value_in_a_reserved_signing_area_blocks_the_bundle() {
    let s = Server::start(false);
    let doc = s.file("/examples/untagged.docx");
    let report: Value = s.post("/v1/inspect", upload(&doc)).json().unwrap();
    let paragraphs = report["paragraphs"].as_array().unwrap();
    let anchor = paragraphs.iter().find(|p| p["cell"] == false).unwrap();
    let blank = paragraphs
        .iter()
        .find(|p| p["cell"] == true && p["text"].as_str().unwrap().starts_with("___"))
        .unwrap();
    let mut plan = json!({
        "sourceSha256": report["sourceSha256"],
        "edits": [{
            "paragraph": blank["index"],
            "kind": "signature",
            "key": "investor",
            "start": 0,
            "end": blank["text"].as_str().unwrap().chars().count()
        }]
    });
    let render = |mapping: &Value| {
        s.post(
            "/v1/render",
            upload(&doc)
                .text("mapping", mapping.to_string())
                .text("data", r#"{"label":"Reserved"}"#),
        )
    };
    let result = render(&plan).error_for_status().unwrap().bytes().unwrap();
    let manifest: Value = serde_json::from_slice(&read_entry(&result, "manifest.json")).unwrap();
    let field = &manifest["fields"][0];
    let page = &manifest["pages"][0];
    let from_percent = |key: &str, dimension: &str| {
        field[key].as_f64().unwrap() * page[dimension].as_f64().unwrap() / 100.
    };
    plan["edits"].as_array_mut().unwrap().push(json!({
        "paragraph": anchor["index"],
        "key": "label",
        "kind": "box",
        "width": 90,
        "left": from_percent("x","width") + 10.,
        "top": from_percent("y","height") + 5.
    }));
    let obstructed = render(&plan);
    assert_eq!(obstructed.status(), 422);
    assert_eq!(
        obstructed.json::<Value>().unwrap()["code"],
        "target_obstructed"
    );

    plan["edits"][1]["top"] = json!(15);
    let clean = render(&plan).error_for_status().unwrap().bytes().unwrap();
    let word = read_entry(&clean, "document.docx");
    // The fallback and modern Word branches both need the resolved scalar.
    assert_eq!(content(&word).matches("Reserved").count(), 2);
    let final_manifest: Value =
        serde_json::from_slice(&read_entry(&clean, "manifest.json")).unwrap();
    assert_eq!(final_manifest["fields"], manifest["fields"]);
    assert_eq!(
        digest(&read_entry(&clean, "document.pdf")),
        final_manifest["pdfSha256"]
    );
}
