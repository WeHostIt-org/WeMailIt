# Releases

GitLab CI makes a release from every merge to the default branch that changes the
program. A release has:

| Part | Where |
|---|---|
| Release notes and changelog | The release's page (**Deploy → Releases**), and `CHANGELOG.md` under Assets |
| Windows desktop app | `WeMailIt-<version>-windows-x64.zip` under Assets |
| Web client image | `$CI_REGISTRY_IMAGE/server` in the project's container registry (**Deploy → Container Registry**) |
| Source code | The archives GitLab adds to every release under Assets |
| Checksums | `SHA256SUMS` under Assets |
| Tag | `v<version>`, created with the release |

The image is tagged with the full version, such as `1.4.2`, and also `1.4`, `1` and
`latest`. `latest` always points at the newest release. The per-platform tag
(`1.4.2-amd64`) is what the other tags are built from.

Not made yet: a Windows installer, a code signature (Windows asks before the first start
of the downloaded program), a Linux desktop app, and an `arm64` image (see
`IMAGE_PLATFORMS` below).

## When A Release Happens

Every pipeline on the default branch runs **release:plan** first
(`scripts/release-plan.sh`):

1. It finds the highest `v*` tag in the commit's history and lists the commits since
   then (merge commits are skipped; their branches' commits count).
2. Only commits that change shipped files count: `crates/`, `apps/`, `web/`, `Cargo.toml`,
   `Cargo.lock`, `rust-toolchain.toml`, `Dockerfile`, `.dockerignore` and
   `scripts/set-version.sh`. When a merge only changes documentation, mockups or CI,
   nothing is released.
3. It decides the next version:
   - The first release is the version in `Cargo.toml` (`0.1.0`).
   - **Major** when a commit is marked as breaking: `BREAKING CHANGE` in its message, a
     Conventional Commits `!` (`feat!: …`), a subject starting with `Breaking:`, or
     `[major]`.
   - **Minor** when a commit adds a feature: a subject starting with Add, Implement,
     Introduce, Support, Enable or Allow, a `feat:` prefix, or `[minor]`.
   - **Patch** for any other change.
   - The largest bump among the commits wins.
4. It writes the release notes (what to download, how to upgrade, and the changes
   grouped into breaking changes, features, fixes and improvements, and documentation,
   tests and tooling, with links to the commits) and the full changelog.

The build and test jobs then run. **desktop:windows** builds the desktop app with the
planned version. After every test has passed, the **release** job:

1. builds the server image with that version and starts it the way `compose.yaml` does
   (`scripts/smoke-image.sh`): read-only filesystem, no capabilities, the data volume,
   and a `postgres:18-alpine` database beside it on an internal network, set up by
   `scripts/postgres-init/10-wemailit.sh` with random passwords in files. It must report
   the version, pass its health check and create its schema in the database as an
   ordinary (not superuser) role;
2. pushes the image to the container registry and tags it;
3. pulls every tag back from the registry and checks the version it reports, so a
   registry that accepted the push but cannot serve it fails the release;
4. uploads the desktop app, checksums and changelog to the project's package registry
   (generic package `wemailit`) and creates the GitLab release `WeMailIt <version>`
   with links to them, which also creates the `v<version>` tag at that commit
   (`scripts/release-publish.sh`).

It runs one at a time. If a newer pipeline has already made the same version, the older
one releases nothing.

To decide the bump yourself, run a pipeline on the default branch with the CI/CD
variable `RELEASE_BUMP` set to `patch`, `minor` or `major`. To write commits that
release cleanly, start their subjects with a verb such as Add or Fix, and mark
incompatible changes explicitly, because nothing else makes a major release.

## The Version

The released server (`wemailit-server --version`, the health route), the desktop app and
the image all report the release's version. `scripts/set-version.sh` writes it into
`Cargo.toml`, `Cargo.lock` and the desktop app's `tauri.conf.json` in the build's own
checkout; it is never committed, so the files in the repository keep `0.1.0`. Builds of
other branches report `0.0.0-git.<commit>`.

## Pipeline

- **Every branch:** the Rust and web checks, the Linux desktop check, and the Windows
  desktop build (cross-compiled with MinGW-w64; the zip is a job artifact for a week).
  The **images** job builds the server image and starts it; it runs by itself on
  protected branches and by hand on others. Nothing is pushed.
- **Default branch:** the release described above, then container scanning of
  `server:latest`.
- SAST, secret detection and dependency scanning run on every branch. They are included
  one by one; the Auto DevOps template they used to come from also brought build, test
  and deploy jobs that do not fit this project.
- Merge request pipelines and tag pipelines are switched off: branches are tested by
  their branch pipeline, and the release job creates the tags.

## Runner And Token Requirements

- The image jobs use Docker-in-Docker (`docker:28-dind`), so the runner must allow
  privileged containers.
- The container registry and the package registry must be switched on for the project
  (**Settings → General → Visibility, project features, permissions**).
- The release job publishes with the job token. If your GitLab version or project
  settings do not let the job token create releases and tags, add a masked and
  protected CI/CD variable `RELEASE_TOKEN`: a project access token with the `api` scope
  and the Maintainer role. Protected tags matching `v*` also need that token.
- The default branch must be protected: the release job only runs there.
- `IMAGE_PLATFORMS` (default `linux/amd64`) sets the image's platforms. With
  `linux/amd64,linux/arm64` the arm64 image is compiled under emulation, which takes a
  long time.

## Using A Release

Web client: use the released image instead of building it. In `compose.yaml`, replace
`build: .` and the `image:` line with the image's address, shown on the project's
Container Registry page:

```yaml
    image: <registry address>/server:latest
```

```sh
docker compose pull && docker compose up -d
```

If the project is private, run `docker login <registry address>` first, with a personal
access or deploy token that has `read_registry`. To stay on a version, use its tag
(`:1.4.2`, or `:1` for the newest 1.x). Keep the `db` service and the two password files
(see [Install](install.md#web-client-docker)). Upgrading is pulling a newer tag and
recreating the container; the server updates its database when it starts. Back up the
database and the data volume first (see
[Install: Data And Backups](install.md#data-and-backups)). Coming from a version
without PostgreSQL, follow
[Upgrading A Docker Install To PostgreSQL](install.md#upgrading-a-docker-install-to-postgresql).

Desktop app: download the zip from the release, unzip it anywhere and run
`wemailit-desktop.exe`. Keep `WebView2Loader.dll` beside it. To upgrade, close the app
and replace both files; your accounts and mail stay where they are.
