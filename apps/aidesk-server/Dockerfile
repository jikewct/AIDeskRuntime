# syntax=docker/dockerfile:1
ARG RUST_IMAGE=rust:1-bookworm
ARG RUNTIME_IMAGE=debian:bookworm-slim
FROM ${RUST_IMAGE} AS build
ARG CARGO_BUILD_JOBS=1
ARG CARGO_REGISTRY_MIRROR=
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/target \
    set -eu; \
    set --; \
    if [ -n "${CARGO_REGISTRY_MIRROR}" ]; then \
      printf "[source.crates-io]\nreplace-with = 'deployment-mirror'\n[source.deployment-mirror]\nregistry = '%s'\n" "${CARGO_REGISTRY_MIRROR}" > /tmp/aidesk-cargo.toml; \
      set -- --config /tmp/aidesk-cargo.toml; \
    fi; \
    cargo "$@" build --release --locked --jobs "${CARGO_BUILD_JOBS}" -p aidesk-server \
    && cp target/release/aidesk-server /aidesk-server

FROM ${RUNTIME_IMAGE}
ARG DEBIAN_MIRROR=http://deb.debian.org/debian
ARG DEBIAN_SECURITY_MIRROR=http://deb.debian.org/debian-security
RUN sed -i "s|http://deb.debian.org/debian-security|${DEBIAN_SECURITY_MIRROR}|g; s|http://deb.debian.org/debian|${DEBIAN_MIRROR}|g" /etc/apt/sources.list.d/debian.sources \
    && apt-get -o Acquire::Retries=3 -o Acquire::http::Timeout=20 update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home aidesk
COPY --from=build /aidesk-server /usr/local/bin/aidesk-server
ENV AIDESK_BIND=0.0.0.0:8080 RUST_LOG=info
USER aidesk
EXPOSE 8080
ENTRYPOINT ["aidesk-server"]
CMD ["serve"]
