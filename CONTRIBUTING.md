# Contributing to PaperRun

Start from a clean checkout with [rustup](https://rustup.rs/) and a platform C toolchain. The workspace pins Rust 1.96.0, Clippy, rustfmt and wasm32-unknown-unknown. Cargo installs the toolchain components on first use.

```sh
cargo play
```

Open [the playground](http://127.0.0.1:7878/). The first build also compiles the matching wasm-bindgen tooling. Stop the process with Ctrl+C. No local secret file or external test account is needed.

## Before opening a change

Run the normal gate from the repository root.

```sh
cargo verify
```

This runs the following checks. CI uses the same entry point on Linux and macOS.

| Check | Rule |
| --- | --- |
| `cargo fmt --all -- --check` | Format all Rust packages with the pinned toolchain. |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | Treat warnings as failures in libraries, binaries, tests and build tooling. |
| `cargo clippy -p paperrun-playground --target wasm32-unknown-unknown --locked -- -D warnings` | Lint code gated to the actual browser target. |
| `cargo test --workspace --locked` | Exercise real DOCX, PDF, subprocess, CLI and HTTP behavior. |
| Rustdoc with warnings denied | Keep public types and links accurate. |
| `cargo notices` | Generate notices from the locked sources. Investigate missing license texts. |
| `cargo web` | Compile the frontend and generate the Wasm bridge. |

The HTTP tests leave their verified PDFs, editable files, data, templates and manifests in `target/proofs/short` and `target/proofs/expanded`. Open both PDFs to review pagination and signing placement.

Run `cargo fmt --all` to fix formatting. The workspace forbids unsafe code and rejects dbg!, todo! and unimplemented! in Clippy. Avoid blanket allowances. If an exception is necessary, scope it to the smallest item and explain it. CI also smoke-tests the container and checks the dependency graph.

```sh
cargo install cargo-deny --version 0.22.3 --locked
cargo deny --locked check
(cd assets/fonts && shasum -a 256 -c SHA256SUMS)
```

Align shared dependencies in the root Cargo.toml. Update wasm-bindgen and wasm-bindgen-cli-support together. Commit Cargo.lock. Check dependency provenance and license obligations. Resolve advisories instead of ignoring them. Use `cargo tree -d` to review duplicate-version warnings. The policy permits transitive version differences and denies wildcard registry requirements, unknown registries and Git sources.

## Where changes belong

| Directory | Responsibility |
| --- | --- |
| crates/paperrun-contract | Shared types for the API, signing coordinates, placements and strict JSON validation. Keep this crate portable to Wasm. |
| crates/paperrun-core | Validate the package, compile the dialect, merge Word and return layout coordinates. No network or service state. |
| crates/paperrun | CLI, HTTP, worker protocol, visual edit planning, independent PDF verification and sample generator. |
| playground | Rust/Wasm browser client and its HTML and CSS. Keep the demo usable without third-party scripts, fonts or analytics. |
| xtask | Reproducible developer commands. Generated artifacts stay under target. |
| examples | Fictional data only. Generate matching DOCX samples with the example command. |
| docs | Interface rules, safety limits, testing and release runbooks. |

## Review standard

- Explain the user-visible change, failure modes and any API compatibility implications. Keep unrelated cleanup separate.
- Add an end-to-end regression for a real failure. A render should produce something a reviewer can open and check. Describe the failing scenario before writing an isolated test.
- Use synthetic, redistributable fixtures. Screenshots must show fictional data. Do not submit customer files, keys, signed agreements, private infrastructure details or local account paths.
- Validate the exact PDF consumed downstream. Verify role, page, position and size. Keep signatures and delivery outside the engine.
- Make edit failures recoverable. Keep errors beside the action. Preserve the last usable preview when an edit fails.
- For browser changes, exercise drag, click or tap, undo, JSON editing, a multi-page document and a download. Include a screenshot if appearance changes.
- Never add co-author trailers to commits or pull requests. Follow [the security policy](SECURITY.md) for sensitive reports.

By contributing, you agree to make your contribution available under the project's [Apache License 2.0](LICENSE).
