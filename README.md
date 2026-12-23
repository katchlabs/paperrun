# PaperRun

**Turn paperwork into an API.** PaperRun is a Rust document engine for applications and agents. Give it a Word template and JSON. Get back an editable DOCX, a PDF and the signing coordinates for that exact PDF.

Keep the agreement in Word. Bind fields once, choose clauses with conditionals and repeat table rows for each record. When a schedule grows from three rows to sixty, the signing fields follow the text onto the right page.

## Try it locally

Clone the repository and start the playground with Docker Compose.

```sh
git clone https://github.com/katchlabs/paperrun.git
cd paperrun
docker compose up --build
```

Open **[localhost:7878](http://127.0.0.1:7878/)** when the server is listening. The first build downloads and compiles dependencies. Stop with Ctrl+C, then use `docker compose down` to remove the container.

**Prefer Rust?** With [rustup](https://rustup.rs/) and a native build toolchain installed, run `cargo play` from the repository root. The pinned toolchain installs the WebAssembly target. Both routes run locally without an account, API key, office suite or external rendering service.

![PaperRun playground showing fields placed in an agreement and signing areas for two recipients](docs/images/playground.png)

## A one-minute tour

1. Drag **Deal name** onto the bracketed text in the agreement. On a touch screen, tap the field and then the destination. Place the same value again in the table.
2. Select **Edit JSON**, change the deal name and apply it. Both occurrences update. Under **Download**, save the Word template for the next merge.
3. Choose **Conditional clauses & table rows**. Toggle the investor type and select **Use 40 exhibits**. Turn to the last page to see where the signature fields moved.
4. Choose **All outputs**. Open the ZIP and compare the editable Word file, PDF and field manifest.

The green and blue guides belong to the playground. The PDF has blank space for signatures. No document is sent for signing.

## Automate document preparation

An application or agent can use the [HTTP API](docs/api.md#prepare-a-document-programmatically) or CLI without opening the editor.

1. **Inspect** a DOCX to get its digest, paragraph text and existing fields.
2. **Prepare** a reusable template by mapping selected text ranges to data keys and signing roles. Review the mapping and sample outputs before approving the template.
3. **Render** the reviewed template once per record. Supply the data as JSON. Your application controls concurrency, approvals and delivery.

The engine needs no language model. The same template works in the playground, CLI and API.

## Make a template

Type a field like `{{investor.name}}` into Word. Use one control tag per paragraph or put the loop controls in separate rows around a repeating table row.

```text
Prepared for {{investor.name}}

{% if investor.entity %}
The representative confirms receipt for the entity.
{% else %}
The investor confirms personal receipt.
{% endif %}

{% for exhibit in exhibits %}
{{exhibit.ref}} — {{exhibit.title}}
{% endfor %}

{% signature investor width=195 height=40 %}
{% date investor %}
```

Send an object containing the corresponding values.

```json
{
  "investor": { "name": "Maple Street Partners", "entity": true },
  "exhibits": [
    { "ref": "A", "title": "Series supplement" },
    { "ref": "B", "title": "Acknowledgement" }
  ]
}
```

The [template rules](docs/templates.md) explain optional text, repeating rows, signing roles and the supported subset of Word.

## Call the API

With the playground running, these commands download the included example and render it. Use a fresh directory for the output files.

```sh
curl -fsS http://127.0.0.1:7878/examples/template.docx -o template.docx
curl -fsS http://127.0.0.1:7878/examples/data.json -o data.json
curl --fail-with-body http://127.0.0.1:7878/v1/render \
  -F 'template=@template.docx' -F 'data=<data.json' -o result.zip
unzip -l result.zip
```

| File | Contents |
| --- | --- |
| `document.docx` | Populated, editable Word document |
| `document.pdf` | Final paginated copy |
| `manifest.json` | Page sizes, SHA-256 digests, signing roles, field rectangles and warnings |

Add `?format=pdf`, `?format=docx` or `?format=manifest` to request just one output. For signing, take the PDF and its manifest from **the same bundle**. The caller must check the PDF hash, review warnings and map logical roles to verified recipients.

## Run without a server

```sh
cargo build --release --locked
target/release/paperrun example sample
target/release/paperrun inspect sample/template.docx
target/release/paperrun render sample/template.docx sample/data.json -o sample/result.zip
```

The CLI refuses to overwrite files. For API-only mode, run `target/release/paperrun serve`. The API binds to loopback by default. See [operations](docs/operations.md) for authentication, limits and deployment.

## Know the boundaries

This is an early release candidate for trusted templates. Word compatibility is incomplete. Check the fonts, text and pagination of every new template before relying on the output. Clean up comments, tracked changes and hidden content before import. Never expose the playground publicly.

The service is stateless across requests apart from an in-memory template cache. Your application owns access control, storage, approvals, versions, recipients and delivery. The service accepts DOCX input. It does not offer PDF editing, electronic signatures or a production tenant system.

## Project guide

- [API and programmatic template preparation](docs/api.md)
- [Engine, processes and security boundaries](docs/operations.md)
- [Contribution guide and lint rules](CONTRIBUTING.md) and [release checklist](docs/release.md)
- [Security reporting](SECURITY.md) and [test strategy](docs/validation.md)
- [Apache-2.0](LICENSE) · [NOTICE](NOTICE) · [Third-party components and font licenses](THIRD_PARTY.md)

The engine, CLI, service and playground behavior are written in Rust. The playground uses HTML, CSS and generated WebAssembly bindings. PaperRun builds on [docx-templating](https://crates.io/crates/docx-templating), [docxide-pdf](https://github.com/sverrejb/docxide-pdf) and [Hayro](https://github.com/LaurenzV/hayro).
