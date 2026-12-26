# syntax=docker/dockerfile:1

# Pinned: an unnoticed toolchain change once broke the caching below
FROM rust:1.100-alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /src

# Cache dependency compilation separately from source changes
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release

COPY src/ src/
# COPY keeps file times, so without touch cargo can consider the dummy main.rs
# above still up to date and ship an empty program
RUN touch src/main.rs && cargo build --release

FROM scratch
COPY --from=builder /src/target/release/paste /paste
EXPOSE 3000
ENTRYPOINT ["/paste"]
