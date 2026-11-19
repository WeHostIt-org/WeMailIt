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
it and set `WEMAILIT_PUBLIC_URL` and `WEMAILIT_TRUSTED_PROXIES` (see
[Behind a Reverse Proxy](sign-in.md#behind-a-reverse-proxy)), or change the `ports`
entry in `compose.yaml`.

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
| `WEMAILIT_TRUSTED_PROXIES` | unset | Reverse proxy addresses whose `X-Forwarded-For` is believed |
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
