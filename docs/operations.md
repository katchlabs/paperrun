# Build and operate Merge Lab

## Entry points

| Command | What runs |
| --- | --- |
| `docker compose up --build` | Local playground and API, published on 127.0.0.1:7878 |
| `cargo play` | Native server plus the compiled Rust/Wasm client |
| `cargo play --bind 127.0.0.1:8787` | Playground on a different port |
| `cargo build --release --locked` | The native `merge-lab` binary |
| `cargo web` | Static files in `target/playground` |
| `cargo notices` | Third-party license bundle for redistribution |
| `cargo verify` | Format, lint, tests, docs, dependency notices and playground compilation |

The first build requires network access for toolchains and dependencies. After the build, examples, fonts and UI are local. The Docker build caches dependencies by architecture and rebuilds workspace packages on changes, even if an extracted archive has older timestamps. For Docker Compose, change the host port with `MERGE_PORT=8787 docker compose up --build`. For native builds use rustup and an OS C/C++ build toolchain for transitive dependencies. On macOS install Xcode Command Line Tools. On Debian or Ubuntu install build-essential and ca-certificates.

## API-only container

Build the runtime target with no browser assets. This target requires an explicit bearer token to bind to the container network.

```sh
docker build --target runtime -t merge-lab:local .
export MERGE_TOKEN="$(openssl rand -hex 32)"
docker run --rm --init --read-only --cap-drop=ALL --security-opt=no-new-privileges \
  --memory=1g --cpus=2 --pids-limit=96 -e MERGE_TOKEN \
  -p 127.0.0.1:8787:7878 merge-lab:local
```

Use the same token in your caller's Authorization header. In a deployment, supply it through your platform's secret manager. Keep traffic private. Terminate TLS at your gateway and enforce authentication, tenant permissions, per-caller rate limits, request-body limits and timeouts there. Do not expose the demonstration container or run a public upload endpoint with only this shared secret.

| Setting | Default | Rule |
| --- | --- | --- |
| MERGE_BIND | 127.0.0.1:7878 natively, 0.0.0.0:7878 in Docker | Socket address |
| MERGE_TOKEN | unset | At least 32 visible ASCII characters when set. Use a random secret. Incompatible with the playground. |
| MERGE_WORKERS | 2 | 1–32 concurrent child processes |
| MERGE_TIMEOUT | 20 | Worker deadline in seconds, 1–300 |

Start with one active CPU job per available core and measure saturation on your documents. `GET /health` confirms the HTTP listener is up. It does not compile a document or guarantee spare capacity. Send the example render as a deployment smoke test.

## Runtime behavior

The Axum host validates origin, credentials and request limits before submitting a job. A bounded pool runs CPU work in child processes, launches workers on demand and retains one compiled template per child. Each process handles one merge at a time. A malformed frame, crash, cancellation or deadline discards that worker. Further requests can start a replacement. Saturation returns 503. The service provides no durable job queue.

The worker compiles the allowed template dialect, merges the DOCX, derives signing rectangles from the layout pass and checks for overlapping or off-page targets. The API and CLI also decode the PDF independently with Hayro, verify field pages and check reserved interiors for ink. The preview response includes the rendered page image. Its renderMs measurement covers document processing through PDF generation, excluding HTTP transport, the independent raster audit and the separate editor tracing pass.

Templates can remain in process memory until displaced or until shutdown. The HTTP service does not persist uploads or render results. Avoid PII in sample data, logs, crash reports and bug reproductions. The server uses a child process boundary for failure containment. This is not an OS sandbox. Use container memory and CPU limits, a read-only image, a non-root user and restricted egress. Isolate mutually untrusted users. The caller remains responsible for approval, storage, retention and signing delivery.

## Limits

| Resource | Limit |
| --- | ---: |
| Multipart request | 10 MiB |
| DOCX input | 8 MiB |
| JSON fields | 1 MiB per part and 1 MiB for the serialized worker request |
| DOCX archive | 512 entries and 32 MiB expanded |
| Raster image | 16 million pixels |
| Template nesting | 8 levels |
| List | 1,000 rows, subject to 15,000 total expansion steps |
| Scalar | 8,192 Unicode characters |
| Visual edits | 150 per request |
| Signing directives | 256 |
| Page count | 1–100 |
| Page dimension | 144–1,500 points per axis |
| Output | 32 MiB per PDF or Word file, 64 MiB per worker reply |

The importer rejects unsafe paths, ambiguous ZIP directories, ZIP64, encrypted packages, active content, tracked changes, comments, hidden text and unsupported external relationships. It is a format validator, not an antivirus product.

## Fonts and fidelity

Liberation Serif and Sans ship in regular, bold, italic and bold italic. The native renderer can also use locally installed fonts. A document that depends on other fonts can paginate differently across environments. Use a fixed image and the same font files for certification and rendering. Pin the image digest with the template version. The bundled layout engine is under active development. Test custom numbering, scripts, floating objects and long unbreakable content against reference exports.

## Shutdown

Stop the foreground process with Ctrl+C. The native host also handles SIGTERM on Unix. Stop the demo with `docker compose down`. Download any artifacts needed for later use before closing the browser tab.
