# syntax=docker/dockerfile:1
FROM rust:1.96.0-bookworm@sha256:5e2214abe154fe26e39f64488952e5c991eeed1d6d6da7cc8381ae83927f0cfc AS build
ARG TARGETARCH
WORKDIR /build
RUN rustup target add wasm32-unknown-unknown
COPY Cargo.toml Cargo.lock LICENSE ./
COPY .cargo .cargo
COPY crates crates
COPY assets assets
COPY examples examples
COPY xtask xtask
COPY playground playground
# Archive timestamps may predate the cache. Rebuild our own crates on
# source changes, including include_bytes! assets, while retaining dependencies.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=merge-lab-1.96-${TARGETARCH},target=/build/target,sharing=locked \
    cargo clean --workspace --locked --release && \
    cargo clean --workspace --locked --release --target wasm32-unknown-unknown && \
    rm -rf target/playground && \
    cargo build --locked --release -j 4 -p merge-lab -p xtask && \
    cargo web && cargo notices && \
    mkdir -p /dist && \
    cp target/release/merge-lab target/THIRD-PARTY-NOTICES.txt /dist/ && \
    cp -r target/playground /dist/web

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS runtime
WORKDIR /opt/merge-lab
COPY --from=build /dist/merge-lab /usr/local/bin/merge-lab
COPY --from=build /dist/THIRD-PARTY-NOTICES.txt ./
COPY LICENSE NOTICE THIRD_PARTY.md ./
COPY assets/fonts/OFL.txt ./assets/fonts/OFL.txt
USER 65532:65532
ENV MERGE_BIND=0.0.0.0:7878
EXPOSE 7878
ENTRYPOINT ["merge-lab"]
CMD ["serve"]

FROM runtime AS playground
COPY --from=build /dist/web ./web
CMD ["serve","--web-root","/opt/merge-lab/web","--allow-unauthenticated"]
