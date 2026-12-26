# The only image this downloads: the official Rust image on Docker Hub, pinned.
# Keep its version equal to rust-toolchain.toml's, which stays out of the build
# because it asks for the wasm target and clippy.
FROM rust:1.94.1-alpine@sha256:77237dd363a0b127bb5ef532c2d64c0deb380b738e43a9c4bdac73398d6d0a08 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release --locked -p blindrtc-server \
    && cp target/release/blindrtc-server /blindrtc-server

# Nothing but the binary, which is linked statically.
FROM scratch
COPY --from=build /blindrtc-server /blindrtc-server
USER 65532:65532
ENV BLINDRTC_LISTEN=0.0.0.0:8080
EXPOSE 8080/tcp 8081/udp
# The server ends on SIGINT; as a container's first process it ignores SIGTERM.
STOPSIGNAL SIGINT
ENTRYPOINT ["/blindrtc-server"]
