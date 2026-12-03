# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS build
WORKDIR /src
# dependency layer: build with stub sources first so code changes do not rebuild the crates
COPY Cargo.toml Cargo.lock ./
RUN mkdir src web && echo '' > src/lib.rs && echo 'fn main() {}' > src/main.rs && echo '' > web/index.html \
 && cargo build --release --locked && rm -rf src web target/release/savesync-server* target/release/deps/savesync*
COPY src ./src
COPY web ./web
RUN find src web -type f -exec touch {} + && cargo build --release --locked && strip target/release/savesync-server

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends tzdata ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd -u 1000 -U -M -d /nonexistent -s /usr/sbin/nologin savesync \
 && mkdir /data && chown 1000:1000 /data
COPY --from=build /src/target/release/savesync-server /usr/local/bin/savesync-server
ENV SAVESYNC_LISTEN=:8080 SAVESYNC_DATA=/data
USER 1000:1000
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 CMD ["savesync-server", "--healthcheck"]
ENTRYPOINT ["savesync-server"]
