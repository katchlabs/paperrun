# Validation strategy

The public contract is the starting point for testing. Exercise the CLI and HTTP server with real Word packages, open the resulting archives and independently inspect the output. Include the playground in browser checks.

- A field can be split across runs, occur several times, or be quoted with XML punctuation. Confirm rendered values in the document body, tables and running text, and verify that unrelated text and style runs survive.
- Different JSON parsers can silently select different values from a repeated key. Reject a duplicate even if both alternatives are valid and the rest of the payload is complete. Check both the playground dialog and the HTTP endpoint.
- A missing branch flag or list can silently erase a paragraph. Compare both branches, an empty schedule and a schedule that moves the signature block. Reject missing or mistyped input.
- A stale or overlapping edit can damage another paragraph. Bind edits to the original digest. Validate offsets against the original source.
- An upload may be invalid, include comments or revisions, or expand beyond safe limits. Check that it is refused without terminating the next job. Keep diagnostics free of document data.
- A fast PDF can lose glyphs or signers. Verify page count and field type, role, position and dimensions. Fail on ambiguous fields. Check the final PDF for unexpected ink inside each reserved region. Try a floating value directly over a signature as well as one in the margin.
- Service pressure can block health checks, leak cached values, crash the parent, or leave processes behind. Test bounded admission, child failure and recovery, distinct data on repeated renders and clean shutdown. A worker that exits while idle must be replaced before accepting the next frame. A deadline must terminate the stalled process and restore a slot.
- Build results must be reproducible from a clean source archive. Rebuild with changed sample bytes and older timestamps. The container must serve the changed sample even with a warm Cargo cache. The example needs to work without cloud credentials, system office software or an externally hosted UI.

## Manual walkthrough

1. Start `cargo play`. Verify that the plain sample displays suggested blanks. Drag Deal name into the first paragraph and the table. Use the keyboard or a tap to repeat the same interaction without dragging.
2. Open **Edit JSON**. Change the deal name to a value containing an ampersand. Both occurrences should update. Remove the required key and check that the displayed proof remains intact while the error appears.
3. Place two signature and two date fields on their own lines. Use the role picker to change parties. Resize the viewport, toggle guides and inspect the signed areas. Remove one field and undo the removal.
4. Download the template, the input JSON and all outputs. Reopen the template in Word and confirm that the tags are editable. Verify that the populated file contains the correct values and that the PDF is readable.
5. Switch to **Conditional clauses & table rows**. Toggle the entity option, change to 40 exhibits and visit the last page. All active fields should follow the signing block. Check the field count and last-page number in the manifest.
6. Repeat through Docker, then on the API-only image. The browser and CLI must use the same engine and font assets. Byte-for-byte equality between independent renders is not required.

## Reproducible evidence

Run `cargo verify`. Open `target/proofs/short/document.pdf` and `target/proofs/expanded/document.pdf`. The first has three exhibits and the second has sixty. Both directories include the exact template, input data, filled DOCX and signing manifest used by the HTTP round-trip test. Repeated verification refreshes the files. Only use these folders for generated output.

To produce a separate bundle using the CLI, run the following commands.

```sh
cargo build --release --locked
target/release/merge-lab example target/proof
target/release/merge-lab render target/proof/template.docx target/proof/data.json -o target/proof/proof.zip
unzip target/proof/proof.zip -d target/proof/result
(cd target/proof/result && shasum -a 256 document.docx document.pdf && cat manifest.json)
```

Use a new folder for each run. The black-box tests in [roundtrip.rs](../crates/merge-lab/tests/roundtrip.rs) check digests automatically and drive the actual HTTP listener, subprocess and CLI. The core tests in [end_to_end.rs](../crates/merge-core/tests/end_to_end.rs) build fixtures in memory. Keep test inputs independent of local Office installations.
