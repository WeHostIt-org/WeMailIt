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

Open <http://localhost:8080>. The page shows the engine version when the server is
healthy. You can also check from the command line:

```sh
curl http://localhost:8080/api/v1/health
# {"status":"ok","name":"WeMailIt","version":"0.1.0"}
```

By default the container only listens on `127.0.0.1`. To reach it from other machines,
put a reverse proxy with TLS (for example the one in front of your Mailcow) in front of
it, or change the `ports` entry in `compose.yaml`.

### Configuration

Set these environment variables in `compose.yaml`:

| Variable | Default in the image | Meaning |
|---|---|---|
| `WEMAILIT_BIND` | `0.0.0.0:8080` | Address and port inside the container |
| `WEMAILIT_WEB_DIR` | `/usr/share/wemailit/web` | Location of the built web UI |
| `WEMAILIT_LOG` | `info` | Log level filter, e.g. `debug` or `wemailit_server=debug,info` |
| `WEMAILIT_LOG_FORMAT` | `json` | `json` or `text` |

The container runs as an unprivileged user (UID 10001) with a read-only filesystem and
has a built-in health check (`wemailit-server --healthcheck`). It stores no data yet,
so no volume is needed.

## Desktop App

There are no installers yet. To build and run the desktop app from source, follow
[Development](development.md#desktop-app). Planned installer formats: NSIS (`.exe`) on
Windows, `.deb` and AppImage on Linux.
