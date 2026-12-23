# HTTP and CLI contract

Start the playground with `cargo play` or the API alone with `cargo run --release --locked -- serve`. The default origin is `http://127.0.0.1:7878`. API requests are synchronous and independent. A caller does not need a browser, template ID or database.

## Requests

All POST endpoints accept multipart/form-data. Send the Word file as the binary `template` part. Send `data` and `mapping` as text parts containing UTF-8 JSON objects. Field names are case-sensitive. Duplicate multipart fields, duplicate JSON keys, unknown parts and malformed documents are refused.

| Method | Path | Parts | Result |
| --- | --- | --- | --- |
| GET | `/health` | — | Listener readiness and version |
| GET | `/examples/template.docx`, `/examples/data.json` | — | Tagged sample and data |
| GET | `/examples/untagged.docx`, `/examples/terms.json` | — | Plain sample and terms |
| POST | `/v1/inspect` | template | Source digest, inferred example, signing directives, selectable paragraphs |
| POST | `/v1/prepare` | template, mapping | Reusable tagged DOCX |
| POST | `/v1/preview?page=1` | template, data, optional mapping | One base64 PNG, page number, layout regions, manifest and render time |
| POST | `/v1/render?format=bundle` | template, data, optional mapping | ZIP containing DOCX, PDF and manifest |
| POST | `/v1/render?format=pdf` | same | PDF bytes |
| POST | `/v1/render?format=docx` | same | Editable DOCX bytes |
| POST | `/v1/render?format=manifest` | same | JSON manifest |

Use `Authorization: Bearer <token>` for all `/v1/` operations on a protected instance. Example files and health are public. Configure credentials only on a trusted backend. See [deployment](operations.md).

## Prepare a document programmatically

Download the plain example, then inspect its supported paragraphs.

```sh
base=http://127.0.0.1:7878
curl -fsS "$base/examples/untagged.docx" -o original.docx
curl -fsS -F 'template=@original.docx' "$base/v1/inspect" -o inspection.json
```

Find the paragraph with text `[Deal name]`. Copy its index and the exact source digest. The start is inclusive and the end is exclusive. Offsets count Unicode code points in that original paragraph, including spaces. Overlapping edits and changes to the source invalidate a mapping.

This example uses [jq](https://jqlang.org/) to select the exact occurrence. A programmatic agent can produce the same JSON directly.

```sh
jq '{
  sourceSha256,
  edits: [.paragraphs[] | select(.text == "[Deal name]") |
    {kind: "value", key: "deal.name", paragraph: .index, start: 0, end: (.text | length)}]
}' inspection.json > mapping.json
curl -fsS "$base/v1/prepare" -F 'template=@original.docx' \
  -F 'mapping=<mapping.json' -o prepared.docx
curl -fsS "$base/v1/render?format=pdf" -F 'template=@prepared.docx' \
  -F 'data={"deal":{"name":"Sequoia Ridge"}}' -o proof.pdf
```

Use `kind` of `value` for text replacement. Equal start and end positions insert text. For `signature`, `date`, `initials` and `name`, use a simple role as the key and the full range of an underscore or bracketed line. For `box`, give a body paragraph index, field key, left and top coordinates in page points and an optional width in points. Use a zero text range. Page-relative boxes move with their anchor paragraph across pages, so review their positions after reflow.

An agent should retrieve the real inspection, reason about context and return a proposal for review. A bracketed clause may be editorial language. Never approve a financial or legal document solely because every placeholder matched.

## Manifest

`schemaVersion` identifies the output contract. `engine` is the application version. `inputSha256` hashes the compact parsed JSON as serialized by the server. `templateSha256` identifies the actual prepared Word template. `pdfSha256` and `docxSha256` identify the exact delivered bytes. Store the artifacts with the manifest. Separate render requests are not a guarantee of identical bytes.

Each page has a width and height in points. Each signing field contains a logical role, an uppercase kind, a one-based page and percentages from the visible top-left corner. The example below is illustrative.

```json
{
  "role": "investor",
  "kind": "SIGNATURE",
  "page": 2,
  "x": 10,
  "y": 70,
  "width": 32,
  "height": 5
}
```

When integrating an e-signature provider, verify the PDF digest and resolve role, recipient and item in the host. Check positions again with the provider before distribution. Regenerate positions if the host adds, removes or rearranges pages. The `warnings` list calls out issues such as missing fonts and layout overflow. Do not auto-send a document with unresolved warnings.

## Failures

Application failures carry a JSON `code` and `message`. HTTP framework rejections, such as a missing multipart boundary or invalid query string, may use plain text. Check the HTTP status before treating a response as a binary artifact.

| Status | Meaning | Caller action |
| --- | --- | --- |
| 400 | Invalid HTTP request | Check multipart encoding and query |
| 401 or 403 | Credential, host or origin refused | Check deployment settings |
| 409 | Stale source SHA-256 | Inspect and reconcile the new source |
| 413 | Size or count limit | Reduce input or output |
| 422 | Invalid package, template, field or render | Correct input or layout |
| 503 | No free worker | Respect Retry-After, add jitter and cap retries |
| 504 | Deadline expired | Review complexity before retrying |
| 500 | Worker failed | Preserve a synthetic reproduction and check resources |

## CLI equivalents

```sh
target/release/merge-lab inspect original.docx > inspection.json
target/release/merge-lab prepare original.docx mapping.json -o prepared-2.docx
target/release/merge-lab render prepared-2.docx data.json --format pdf -o proof-2.pdf
```

The CLI reads local files, uses the same native worker as the HTTP service and refuses to overwrite existing output.
