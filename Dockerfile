# syntax=docker/dockerfile:1
#
# Runtime image: the static mongo-sh binary on distroless.
#
#   docker buildx build --platform linux/amd64,linux/arm64 -t mongo-sh .
#   docker run --rm -it mongo-sh mongodb://host.docker.internal:27017
#
# `make image` and `make image-push` wrap the build. The build stage runs on the
# build machine's own architecture and cross-compiles with cargo-zigbuild, so
# building the static image for another architecture needs no emulation.

# The patched libraries, always from the patches and never from local edits.
FROM --platform=$BUILDPLATFORM alpine:3.25 AS vendor
RUN apk add --no-cache ca-certificates git python3
WORKDIR /src
COPY scripts/vendor.py ./scripts/
COPY vendor ./vendor
RUN python3 scripts/vendor.py && rm -r vendor/.downloads

FROM --platform=$BUILDPLATFORM ghcr.io/rust-cross/cargo-zigbuild:latest AS build
ARG TARGETARCH
# The base image can lag behind the Rust version that the dependencies need.
ENV RUSTUP_TOOLCHAIN=1.100.1

RUN case "$TARGETARCH" in \
        amd64) echo x86_64-unknown-linux-musl ;; \
        arm64) echo aarch64-unknown-linux-musl ;; \
        *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac > /rust-target \
    && rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --target "$(cat /rust-target)"

WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY --from=vendor /src/vendor ./vendor
COPY src ./src
# The registry cache is shared by both architectures' builds: lock it so they
# do not unpack the same crate at once.
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=mongo-sh-target-${TARGETARCH} \
    target="$(cat /rust-target)" \
    && cargo zigbuild --release --locked --target "$target" \
    && cp "target/${target}/release/mongo-sh" /mongo-sh

# Kerberos links to the platform's GSSAPI library. Build against the same
# Alpine release used in the endpoint image so its loader and libraries match.
FROM rust:1.100.1-alpine3.25 AS kerberos-build
ARG TARGETARCH
RUN apk add --no-cache build-base clang-dev cmake krb5-dev pkgconf
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY --from=vendor /src/vendor ./vendor
COPY src ./src
ENV RUSTFLAGS="-C target-feature=-crt-static"
ENV CMAKE_BUILD_PARALLEL_LEVEL=5
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/src/target,id=mongo-sh-kerberos-${TARGETARCH} \
    cargo build --release --locked --features kerberos --jobs 5 \
    && cp target/release/mongo-sh /mongo-sh

# Adaptive endpoint pods need sh, tail and openssl. Kerberos authentication
# uses the mounted ticket cache or a cache initialized with kinit.
FROM alpine:3.25 AS alpine
RUN apk upgrade --no-cache \
    && apk add --no-cache ca-certificates krb5 libgcc openssl \
    && addgroup -g 65532 nonroot \
    && adduser -D -u 65532 -G nonroot -h /home/nonroot nonroot
COPY --from=kerberos-build /mongo-sh /usr/local/bin/mongo-sh
RUN ln -s mongo-sh /usr/local/bin/mongosh
COPY LICENSE /usr/share/doc/mongo-sh/LICENSE
COPY --from=vendor /src/vendor/node/LICENSE /usr/share/doc/mongo-sh/LICENSE.node
COPY --from=vendor /src/vendor/libmongocrypt/LICENSE /usr/share/doc/mongo-sh/LICENSE.libmongocrypt
COPY --from=vendor /src/vendor/mongo-c-driver/THIRD_PARTY_NOTICES /usr/share/doc/mongo-sh/THIRD_PARTY_NOTICES.libbson
COPY --from=vendor /src/vendor/IntelRDFPMathLib/eula.txt /usr/share/doc/mongo-sh/LICENSE.inteldfp
USER 65532:65532
WORKDIR /home/nonroot
ENTRYPOINT ["/usr/local/bin/mongo-sh"]

# Default target. The binary is static and carries its own TLS root
# certificates (webpki-roots). The nonroot user's writable home holds the shell
# history (~/.mongodb/mongo-sh).
FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /mongo-sh /usr/local/bin/mongo-sh
COPY LICENSE /usr/share/doc/mongo-sh/LICENSE
COPY --from=vendor /src/vendor/node/LICENSE /usr/share/doc/mongo-sh/LICENSE.node
COPY --from=vendor /src/vendor/libmongocrypt/LICENSE /usr/share/doc/mongo-sh/LICENSE.libmongocrypt
COPY --from=vendor /src/vendor/mongo-c-driver/THIRD_PARTY_NOTICES /usr/share/doc/mongo-sh/THIRD_PARTY_NOTICES.libbson
COPY --from=vendor /src/vendor/IntelRDFPMathLib/eula.txt /usr/share/doc/mongo-sh/LICENSE.inteldfp
ENTRYPOINT ["/usr/local/bin/mongo-sh"]
