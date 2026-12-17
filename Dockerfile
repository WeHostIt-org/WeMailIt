# syntax=docker/dockerfile:1.7
#
# WeMailIt web client: wemailit-server (Rust) serving the built web UI.
#   docker build -t wemailit-web .
#   docker compose up -d

# ---- 1. Build the web UI ---------------------------------------------------
FROM node:24-trixie-slim AS web
WORKDIR /src/web
ENV COREPACK_ENABLE_DOWNLOAD_PROMPT=0
RUN corepack enable
COPY web/package.json web/pnpm-lock.yaml ./
RUN --mount=type=cache,target=/root/.local/share/pnpm/store \
    pnpm install --frozen-lockfile
COPY web/ ./
RUN pnpm build

# ---- 2. Build the server ---------------------------------------------------
FROM rust:1-trixie AS server
WORKDIR /src
# rust-toolchain.toml pins the channel; rustup installs it on first cargo call.
COPY rust-toolchain.toml Cargo.toml Cargo.lock clippy.toml ./
COPY crates ./crates
# The desktop app is a workspace member, so its manifest must be present even
# though it is not built here.
COPY apps/desktop/src-tauri ./apps/desktop/src-tauri
# The version the server reports. Empty (a plain `docker build`) keeps the
# version in Cargo.toml; the release pipeline passes the released version.
ARG VERSION=""
COPY scripts/set-version.sh ./scripts/set-version.sh
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    sh scripts/set-version.sh "$VERSION" \
 && cargo build --release --locked -p wemailit-server \
 && install -D target/release/wemailit-server /out/wemailit-server

# ---- 3. Runtime ------------------------------------------------------------
FROM debian:trixie-slim AS runtime
# ca-certificates: needed for outbound TLS to mail servers.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 wemailit \
 && useradd --system --uid 10001 --gid wemailit --home-dir /nonexistent --shell /usr/sbin/nologin wemailit \
 && install -d -o 10001 -g 10001 -m 0700 /var/lib/wemailit

COPY --from=server /out/wemailit-server /usr/local/bin/wemailit-server
COPY --from=web /src/web/dist /usr/share/wemailit/web

ENV WEMAILIT_BIND=0.0.0.0:8080 \
    WEMAILIT_WEB_DIR=/usr/share/wemailit/web \
    WEMAILIT_DATA_DIR=/var/lib/wemailit \
    WEMAILIT_LOG=info \
    WEMAILIT_LOG_FORMAT=json

# The server keeps its own data and the mail store in PostgreSQL
# (WEMAILIT_DATABASE_URL, schemas server and mail; the password file named by
# WEMAILIT_DATABASE_PASSWORD_FILE must be readable by UID 10001). This volume
# holds, unless WEMAILIT_SECRET_KEY[_FILE] is set, the generated master key
# (secret.key), which must be backed up with the database; and old SQLite
# files (server.db, mail.db) from an earlier version, which are never opened
# until their import and then renamed to *.imported-<time>, never deleted by
# the server. The rest of the filesystem can stay read-only.
VOLUME ["/var/lib/wemailit"]
USER 10001:10001
EXPOSE 8080
# The first start after an upgrade imports the old SQLite files before the
# server listens, which can take minutes for a large mail.db: health check
# failures during the start period do not count.
HEALTHCHECK --interval=30s --timeout=5s --start-period=300s --retries=3 \
  CMD ["wemailit-server", "--healthcheck"]
ENTRYPOINT ["wemailit-server"]
