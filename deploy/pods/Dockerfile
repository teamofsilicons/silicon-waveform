# syntax=docker/dockerfile:1.7
# Waveform's backend as a pod: `docker build -f deploy/pods/Dockerfile .` in the repository's main folder.
# The Dockerfile in the main folder is today's server.

FROM rust:1.98.0-bookworm AS builder
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN --mount=type=cache,id=waveform-pods-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=waveform-pods-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=waveform-pods-target,target=/build/target \
    cargo build --locked --release --bin waveform-api && cp target/release/waveform-api /server

FROM debian:12-slim
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates ffmpeg \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt /var/log/apt /var/log/dpkg.log
COPY --from=builder /server /server
ENV WAVEFORM_ENVIRONMENT=production \
    WAVEFORM_BIND_ADDR=0.0.0.0:8080 \
    WAVEFORM_FFMPEG_PATH=/usr/bin/ffmpeg \
    WAVEFORM_REQUIRE_FULL_PROVIDER_CHAIN=true \
    WAVEFORM_LOG_JSON=true
USER 65532
EXPOSE 8080
ENTRYPOINT ["/server"]
CMD ["serve"]
