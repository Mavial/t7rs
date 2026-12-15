# T7 server image. Builds only the server crate; the GUI client is not included.
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p t7-server

FROM gcr.io/distroless/cc-debian12
COPY --from=build /src/target/release/t7-server /usr/local/bin/t7-server
# This volume holds the config, channel tree, roles, bans, TLS certificate,
# chat history (chat.sqlite3) and shared files (files/). Back it up.
# A default t7-server.toml and a new certificate are made on first start.
VOLUME /data
WORKDIR /data
EXPOSE 9988/tcp
EXPOSE 9988/udp
ENTRYPOINT ["/usr/local/bin/t7-server", "--config", "/data/t7-server.toml", "--bind", "0.0.0.0:9988"]
