# syntax=docker/dockerfile:1
FROM rust:1.100-alpine AS builder
RUN apk add --no-cache build-base ca-certificates cmake
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p reflector-prober

FROM scratch
LABEL org.opencontainers.image.source=https://github.com/Lochnair/reflector-tools
COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY --from=builder /build/target/release/reflector-prober /
ENTRYPOINT ["/reflector-prober"]
CMD ["run"]
