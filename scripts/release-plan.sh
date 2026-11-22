#!/bin/sh
# Decides whether the current commit is released and as which version, and
# writes the release notes. Needs git with the full history and the tags.
#   scripts/release-plan.sh [OUTDIR]     (default: release)
# Writes OUTDIR/release.env (dotenv: RELEASE=true|false and, when true,
# VERSION, VERSION_MINOR, VERSION_MAJOR, PREVIOUS_VERSION, BUMP),
# OUTDIR/RELEASE_NOTES.md and OUTDIR/CHANGELOG.md. See docs/releases.md.
#
# Reads: RELEASE_BUMP (patch, minor or major: force the bump), SERVER_IMAGE,
# CI_PROJECT_URL.
set -eu
out=${1:-release}
mkdir -p "$out"

# Only commits that change these paths make a release.
shipped="crates apps web Cargo.toml Cargo.lock rust-toolchain.toml Dockerfile .dockerignore scripts/set-version.sh"
project_url=${CI_PROJECT_URL:-}
image=${SERVER_IMAGE:-}

no_release() {
  echo "Nothing is released: $1"
  echo "RELEASE=false" > "$out/release.env"
  exit 0
}

last=$(git tag --merged HEAD --list 'v[0-9]*' --sort=-v:refname | head -n 1)
if [ -n "$last" ]; then
  range="$last..HEAD"
  if [ "$(git rev-parse "$last^{commit}")" = "$(git rev-parse HEAD)" ]; then
    no_release "this commit is already $last."
  fi
else
  range=HEAD
fi

# shellcheck disable=SC2086
git log --no-merges --format='%H' "$range" -- $shipped > "$out/shipped.txt"
git log --no-merges --format='%H' "$range" > "$out/all.txt"
if [ ! -s "$out/shipped.txt" ] && [ -z "${RELEASE_BUMP:-}" ]; then
  rm -f "$out/shipped.txt" "$out/all.txt"
  no_release "no shipped file changed since ${last:-the first commit}."
fi

# Sort each commit into a group and find the largest bump.
: > "$out/breaking.md"
: > "$out/features.md"
: > "$out/fixes.md"
: > "$out/other.md"
bump=patch
line() {
  # $1 = commit, $2 = subject
  short=$(echo "$1" | cut -c1-8)
  if [ -n "$project_url" ]; then
    echo "- $2 ([$short]($project_url/-/commit/$1))"
  else
    echo "- $2 ($short)"
  fi
}
while read -r sha; do
  subject=$(git show -s --format=%s "$sha")
  if grep -qx "$sha" "$out/shipped.txt"; then
    kind=fix
    case $subject in
      Add\ * | Implement\ * | Introduce\ * | Support\ * | Enable\ * | Allow\ * | feat:* | feat\(* | *\[minor\]*) kind=feature ;;
    esac
    case $subject in
      Breaking:* | *\[major\]* | [a-z]*!:*) kind=breaking ;;
    esac
    if git show -s --format=%B "$sha" | grep -q 'BREAKING CHANGE'; then kind=breaking; fi
    case $kind in
      breaking)
        bump=major
        line "$sha" "$subject" >> "$out/breaking.md"
        ;;
      feature)
        if [ "$bump" = patch ]; then bump=minor; fi
        line "$sha" "$subject" >> "$out/features.md"
        ;;
      *) line "$sha" "$subject" >> "$out/fixes.md" ;;
    esac
  else
    line "$sha" "$subject" >> "$out/other.md"
  fi
done < "$out/all.txt"

case ${RELEASE_BUMP:-} in
  "") ;;
  patch | minor | major) bump=$RELEASE_BUMP ;;
  *)
    echo "RELEASE_BUMP must be patch, minor or major" >&2
    exit 1
    ;;
esac

if [ -n "$last" ]; then
  previous=${last#v}
  major=${previous%%.*}
  rest=${previous#*.}
  minor=${rest%%.*}
  patch=${rest#*.}
  case "$major$minor$patch" in
    *[!0-9]*)
      echo "cannot read the version of tag $last" >&2
      exit 1
      ;;
  esac
  case $bump in
    major) major=$((major + 1)) minor=0 patch=0 ;;
    minor) minor=$((minor + 1)) patch=0 ;;
    *) patch=$((patch + 1)) ;;
  esac
  version=$major.$minor.$patch
else
  # The first release is the version in Cargo.toml.
  previous=
  bump=first
  version=$(sed -n '/^\[workspace\.package\]/,/^\[/ s/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
  case $version in
    [0-9]*.[0-9]*.[0-9]*) ;;
    *)
      echo "cannot read the workspace version in Cargo.toml" >&2
      exit 1
      ;;
  esac
  major=${version%%.*}
  rest=${version#*.}
  minor=${rest%%.*}
fi

{
  echo "RELEASE=true"
  echo "VERSION=$version"
  echo "VERSION_MINOR=$major.$minor"
  echo "VERSION_MAJOR=$major"
  echo "PREVIOUS_VERSION=$previous"
  echo "BUMP=$bump"
} > "$out/release.env"

section() {
  # $1 = title, $2 = file
  if [ -s "$2" ]; then
    echo "### $1"
    echo
    cat "$2"
    echo
  fi
}
changes() {
  section "Breaking Changes" "$out/breaking.md"
  section "Features" "$out/features.md"
  section "Fixes And Improvements" "$out/fixes.md"
  section "Documentation, Tests And Tooling" "$out/other.md"
}

{
  echo "## WeMailIt $version"
  echo
  case $bump in
    first) echo "The first release." ;;
    major) echo "A major release: it has breaking changes. Back up the server data before upgrading from $previous." ;;
    minor) echo "A feature release after $previous." ;;
    *) echo "A maintenance release after $previous." ;;
  esac
  echo
  echo "### Downloads"
  echo
  echo "- **Windows desktop app:** \`WeMailIt-$version-windows-x64.zip\` under Assets. Unzip it and run \`wemailit-desktop.exe\`; keep \`WebView2Loader.dll\` beside it. The program is not code-signed, so Windows asks before the first start."
  if [ -n "$image" ]; then
    echo "- **Web client (Docker):** \`$image:$version\`, also tagged \`$major.$minor\`, \`$major\` and \`latest\`."
  fi
  echo "- **Source code:** the archives under Assets."
  echo "- \`SHA256SUMS\` under Assets lists the checksum of each download."
  echo
  echo "### Upgrading"
  echo
  echo "Web client: pull the new image and recreate the container; the server updates its database when it starts. Back up the data volume first. Desktop app: close it and replace both files."
  echo
  echo "## Changes"
  echo
  changes
} > "$out/RELEASE_NOTES.md"

# The full changelog: this release, then every earlier one from the tags.
{
  echo "# Changelog"
  echo
  echo "## $version"
  echo
  changes
  for tag in $(git tag --merged HEAD --list 'v[0-9]*' --sort=-v:refname); do
    older=$(git tag --merged "$tag^" --list 'v[0-9]*' --sort=-v:refname 2> /dev/null | head -n 1 || true)
    echo "## ${tag#v}"
    echo
    if [ -n "$older" ]; then
      git log --no-merges --format='- %s' "$older..$tag"
    else
      git log --no-merges --format='- %s' "$tag"
    fi
    echo
  done
} > "$out/CHANGELOG.md"

rm -f "$out/shipped.txt" "$out/all.txt" "$out/breaking.md" "$out/features.md" "$out/fixes.md" "$out/other.md"
echo "Releasing $version ($bump${previous:+ after $previous})."
