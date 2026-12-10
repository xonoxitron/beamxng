# Multi-stage build for minimal image size
FROM rust:1-slim AS builder

WORKDIR /build
COPY Cargo.toml ./
COPY src ./src

# Build release binary
RUN cargo build --release

# Runtime stage
FROM debian:bookworm-slim

# Install CA certificates and curl (for container healthchecks)
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/*

# Create non-root user
RUN useradd -m -u 1000 beamxng

WORKDIR /app
COPY --from=builder /build/target/release/beamxng /app/beamxng
RUN chown -R beamxng:beamxng /app

USER beamxng

ENV BEAMXNG_ADDR=0.0.0.0
ENV BEAMXNG_PORT=8080

EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl -fsS http://127.0.0.1:${BEAMXNG_PORT}/health || exit 1

CMD ["/app/beamxng"]
