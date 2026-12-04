FROM rust:1-bookworm AS builder
WORKDIR /app
RUN apt-get update && apt-get install -y pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main(){}' > src/main.rs && touch src/lib.rs \
    && cargo build --release \
    && rm -rf src target/release/.fingerprint/dataharvest-* target/release/deps/dataharvest* target/release/deps/libdataharvest*
COPY src ./src
COPY migrations ./migrations
RUN cargo build --release

FROM debian:bookworm-slim
WORKDIR /app
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates chromium fonts-liberation \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --create-home --home-dir /home/dataharvest dataharvest
COPY --from=builder /app/target/release/dataharvest /usr/local/bin/dataharvest
ENV CHROME_PATH=/usr/bin/chromium \
    DATAHARVEST_NO_SANDBOX=1 \
    DATAHARVEST_HOME=/home/dataharvest/.dataharvest
USER dataharvest
EXPOSE 4000
ENTRYPOINT ["dataharvest"]
CMD ["serve"]
