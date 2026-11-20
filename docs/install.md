# Install

> WeMailIt is an early scaffold. There are no release downloads yet; both options below
> build from source.

## Web Client (Docker)

Requirements: Docker with Compose v2 (BuildKit is on by default).

```sh
git clone https://git.wehostit.org/wehostit_public/wemailit.git
cd wemailit
docker compose up -d --build
```

Open <http://localhost:8080>. A new server shows the setup wizard (see
[First Start](#first-start)). You can check that the server is healthy from the command
line:

```sh
curl http://localhost:8080/api/v1/health
# {"status":"ok","name":"WeMailIt","version":"0.1.0"}
```

By default the container only listens on `127.0.0.1`. To reach it from other machines,
put a reverse proxy with TLS (for example the one in front of your Mailcow) in front of
it and set `WEMAILIT_PUBLIC_URL` (see
[Behind a Reverse Proxy](sign-in.md#behind-a-reverse-proxy)). `compose.yaml` already
sets `WEMAILIT_TRUSTED_PROXIES` to loopback and private ranges, which suits a proxy on
the same machine or in another container. The server refuses to start with an
`https://` public URL and no trusted proxies.

**Exposing WeMailIt directly to the internet or a LAN is not supported.** Always put a
reverse proxy in front of it. The proxy handles TLS, HTTP/2, and slow or abusive
clients. The server's own protections are a backstop, not a replacement:

- A client must send a complete request head within 10 seconds, also between requests
  on a kept-alive connection; otherwise the connection is closed.
- Reading the body and answering must finish within 30 seconds, or the answer is
  `408 Request Timeout`.
- At most 1024 connections are open at once; further connections wait until one
  closes.
- Request bodies are limited to 64 KiB.

If you change `ports` to listen on all interfaces anyway, also narrow
`WEMAILIT_TRUSTED_PROXIES` to your proxy's address. Otherwise anyone on your network
could fake their client address.

### First Start

On first start the server prints a setup code to its log:

```sh
docker compose logs wemailit | grep "Setup Code"
```

Open the server in a browser and enter it in the setup wizard: see
[First Time Setup](first-time-setup.md). Setup creates the first administrator and signs
you in; after that, people sign in on the sign-in page (see [Signing In](signing-in.md)).

Chromium-based browsers (Chrome, Edge) and Firefox accept the server's `Secure` sign-in
cookies on `http://localhost` and `http://127.0.0.1`; Safari does not, and no browser
does on another host name over plain `http://`. For anything but a quick local try, use
a reverse proxy with TLS.

### Configuration

Set these environment variables in `compose.yaml`:

| Variable | Default in the image | Meaning |
|---|---|---|
| `WEMAILIT_BIND` | `0.0.0.0:8080` | Address and port inside the container |
| `WEMAILIT_WEB_DIR` | `/usr/share/wemailit/web` | Location of the built web UI |
| `WEMAILIT_DATA_DIR` | `/var/lib/wemailit` | Server database and generated master key (a volume) |
| `WEMAILIT_SECRET_KEY`, `WEMAILIT_SECRET_KEY_FILE` | unset (a key is generated in the data directory) | Master key for stored secrets |
| `WEMAILIT_PUBLIC_URL` | unset | Public address, e.g. `https://webmail.example.com` |
| `WEMAILIT_TRUSTED_PROXIES` | unset; `compose.yaml` sets loopback and private ranges | Reverse proxy addresses whose `X-Forwarded-For` is believed. Required with an `https://` public URL. |
| `WEMAILIT_AUDIT_MAX_ROWS`, `WEMAILIT_AUDIT_RETENTION_DAYS` | `100000`, `365` | Audit log size and age limits |
| `WEMAILIT_LOG` | `info` | Log level filter, e.g. `debug` or `wemailit_server=debug,info` |
| `WEMAILIT_LOG_FORMAT` | `json` | `json` or `text` |

All sign-in and key variables, including key changes, are described in
[Sign-In: Configuration](sign-in.md#configuration).

The container runs as an unprivileged user (UID 10001) with a read-only filesystem and
has a built-in health check (`wemailit-server --healthcheck`). Its only writable
location is the data volume (`wemailit-data` in `compose.yaml`, mounted at
`/var/lib/wemailit`). Back it up: see [Data and Backups](sign-in.md#data-and-backups).

## Desktop App

There are no installers yet. To build and run the desktop app from source, follow
[Development](development.md#desktop-app). Planned installer formats: NSIS (`.exe`) on
Windows, `.deb` and AppImage on Linux.
