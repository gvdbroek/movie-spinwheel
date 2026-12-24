# The compiler runs natively and cross-compiles, so building for the Pi on a PC needs no emulation.
FROM --platform=$BUILDPLATFORM rust:1-alpine AS build
ARG TARGETARCH
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN set -eu; \
    case "$TARGETARCH" in \
      arm64) t=aarch64-unknown-linux-musl ;; \
      arm)   t=armv7-unknown-linux-musleabihf ;; \
      amd64) t=x86_64-unknown-linux-musl ;; \
      *) echo "unsupported architecture: $TARGETARCH"; exit 1 ;; \
    esac; \
    host=$(rustc -vV | sed -n 's/^host: //p'); \
    if [ "$t" != "$host" ]; then \
      rustup target add "$t"; \
      export "CARGO_TARGET_$(echo "$t" | tr 'a-z-' 'A-Z_')_LINKER=rust-lld"; \
    fi; \
    cargo build --release --locked --target "$t"; \
    mkdir -p /out/data; \
    cp "target/$t/release/spinwheel" /out/

FROM scratch
COPY --from=build /out/spinwheel /spinwheel
COPY --from=build --chown=1000:1000 /out/data /data
USER 1000:1000
VOLUME /data
EXPOSE 8080
# Saves are atomic, so there is nothing to shut down gracefully.
STOPSIGNAL SIGKILL
ENTRYPOINT ["/spinwheel"]
