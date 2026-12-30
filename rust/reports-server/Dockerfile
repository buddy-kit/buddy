# syntax=docker/dockerfile:1
FROM rust:bookworm AS build
WORKDIR /Buddy
ARG BUDDY_REPORT_GAMES=dota2,ravenswatch
RUN apt-get update && apt-get install -y --no-install-recommends python3 && rm -rf /var/lib/apt/lists/*
COPY Cargo.lock Cargo.toml ./
COPY rust/reports-web/Cargo.lock rust/reports-web/Cargo.lock
RUN rustup target add wasm32-unknown-unknown \
    && cargo install wasm-bindgen-cli --locked --version "$(python3 -c 'import tomllib; print(next(p["version"] for p in tomllib.load(open("rust/reports-web/Cargo.lock","rb"))["package"] if p["name"]=="wasm-bindgen"))')"
COPY rust/ rust/
# Compatibility build: the report adapters are still statically compiled from
# explicit plugin source contexts. The independent desktop host is not.
COPY --from=dota rust/ /mod-dota/rust/
COPY --from=ravenswatch Cargo.toml /mod-ravenswatch/Cargo.toml
COPY --from=ravenswatch src/ /mod-ravenswatch/src/
COPY --from=ravenswatch data/ /mod-ravenswatch/data/
COPY --from=ravenswatch packaging/ /mod-ravenswatch/packaging/
RUN python3 rust/reports-web/build.py --games "$BUDDY_REPORT_GAMES" \
    && cargo build --manifest-path rust/reports-server/Cargo.toml --locked --release --no-default-features --features "$BUDDY_REPORT_GAMES"

FROM debian:bookworm-slim
ARG BUDDY_REPORT_BUILD_REVISION
ARG BUDDY_REPORT_DOTA_REVISION
ARG BUDDY_REPORT_RAVEN_REVISION
ENV BUDDY_REPORT_BUILD_REVISION=${BUDDY_REPORT_BUILD_REVISION} \
    BUDDY_REPORT_DOTA_REVISION=${BUDDY_REPORT_DOTA_REVISION} \
    BUDDY_REPORT_RAVEN_REVISION=${BUDDY_REPORT_RAVEN_REVISION}
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* && useradd -m -u 10001 reports \
    && install -d -o reports -g reports /var/lib/dk2b
COPY --from=build /Buddy/rust/reports-server/target/release/dk2b-reports /opt/dk2b/dk2b-reports
COPY --from=build /Buddy/target/reports-web/ /opt/dk2b/reports-web/
ENV DK2B_REPORT_LISTEN=0.0.0.0:8090 DK2B_REPORT_DATA_DIR=/var/lib/dk2b
USER reports
EXPOSE 8090
ENTRYPOINT ["/opt/dk2b/dk2b-reports"]
