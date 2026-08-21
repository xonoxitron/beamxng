# Multi-stage build for minimal image size
FROM rust:1.75-slim as builder

WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src

# Build release binary
RUN cargo build --release

# Runtime stage
FROM debian:bookworm-slim

# Install CA certificates for HTTPS
RUN apt-get update && \
    apt-get install -y ca-certificates && \
    rm -rf /var/lib/apt/lists/*

# Create non-root user
RUN useradd -m -u 1000 beamxng

WORKDIR /app
COPY --from=builder /build/target/release/beamxng /app/beamxng

# Change ownership
RUN chown -R beamxng:beamxng /app

USER beamxng

EXPOSE 8080

CMD ["/app/beamxng"]
