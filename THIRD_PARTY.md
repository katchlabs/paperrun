# Third-party components

Merge Lab's own source is under Apache-2.0. The upstream projects retain their own copyrights and licenses. Dependencies are consumed as crates and pinned in [Cargo.lock](Cargo.lock).

| Component | Responsibility | Upstream license |
| --- | --- | --- |
| [docx-templating](https://crates.io/crates/docx-templating/1.0.0) | DOCX fields, loops and conditions | MIT or Apache-2.0 |
| [docxide-pdf](https://crates.io/crates/docxide-pdf/0.23.2) | Word layout and PDF writing | Apache-2.0 |
| [Hayro](https://crates.io/crates/hayro/0.10.0) | PDF inspection and preview rasterization | MIT or Apache-2.0 |
| [Axum](https://github.com/tokio-rs/axum) and [Tokio](https://github.com/tokio-rs/tokio) | HTTP service and asynchronous process supervision | MIT |
| [wasm-bindgen](https://github.com/wasm-bindgen/wasm-bindgen) | Generated browser bindings | MIT or Apache-2.0 |

The eight unmodified Liberation Serif and Liberation Sans 2.1.5 faces under assets/fonts come from the [Debian fonts-liberation2 package](https://deb.debian.org/debian/pool/main/f/fonts-liberation2/fonts-liberation2_2.1.5-1_all.deb), SHA-256 `35ffaa54f117e633e89a5da89af235a073b34dbe582726fbf6989568f7fd9bda`. Their [upstream license](https://github.com/liberationfonts/liberation-fonts/blob/2.1.5/LICENSE) is included in [OFL.txt](assets/fonts/OFL.txt). Verify them with `cd assets/fonts && shasum -a 256 -c SHA256SUMS`.

Use `cargo deny list` for the resolved graph. Recheck [the license allowlist](deny.toml) when updating the lockfile. The application does not redistribute fonts from the host. Check embedding rights for any additional fonts you supply.
