#!/bin/sh
# Creates the GitLab release for the planned version, which also creates the
# v<version> tag at this commit. Run by the release job after the image is in
# the registry. Needs curl and jq.
#   scripts/release-publish.sh RELEASE_DIR DOWNLOADS_DIR
# RELEASE_DIR holds RELEASE_NOTES.md (scripts/release-plan.sh); every file in
# DOWNLOADS_DIR is uploaded to the project's package registry (generic
# package "wemailit", this version) and linked from the release.
#
# Reads: VERSION, SERVER_IMAGE, CI_API_V4_URL, CI_PROJECT_ID, CI_PROJECT_URL,
# CI_COMMIT_SHA, CI_JOB_TOKEN, and RELEASE_TOKEN (optional project access
# token for when the job token may not create releases and tags).
set -eu
dir=$1
downloads=$2
: "${VERSION:?}" "${CI_API_V4_URL:?}" "${CI_PROJECT_ID:?}" "${CI_COMMIT_SHA:?}"
api="$CI_API_V4_URL/projects/$CI_PROJECT_ID"

# The token goes to curl in a file, so it is not in a command line.
auth=$(mktemp)
trap 'rm -f "$auth"' EXIT
if [ -n "${RELEASE_TOKEN:-}" ]; then
  printf 'header = "PRIVATE-TOKEN: %s"\n' "$RELEASE_TOKEN" > "$auth"
else
  printf 'header = "JOB-TOKEN: %s"\n' "$CI_JOB_TOKEN" > "$auth"
fi

links='[]'
for file in "$downloads"/*; do
  [ -f "$file" ] || continue
  name=$(basename "$file")
  url="$api/packages/generic/wemailit/$VERSION/$name"
  echo "Uploading $name"
  curl --fail --silent --show-error --config "$auth" --upload-file "$file" "$url" > /dev/null
  links=$(echo "$links" | jq --arg name "$name" --arg url "$url" \
    '. + [{name: $name, url: $url, link_type: "package", direct_asset_path: ("/" + $name)}]')
done
if [ "$links" = '[]' ]; then
  echo "no downloads in $downloads" >&2
  exit 1
fi
if [ -n "${SERVER_IMAGE:-}" ]; then
  links=$(echo "$links" | jq --arg name "Container image: $SERVER_IMAGE:$VERSION" --arg url "$CI_PROJECT_URL/container_registry" \
    '. + [{name: $name, url: $url, link_type: "image"}]')
fi

jq -n --arg name "WeMailIt $VERSION" --arg tag "v$VERSION" --arg ref "$CI_COMMIT_SHA" \
  --rawfile description "$dir/RELEASE_NOTES.md" --argjson links "$links" \
  '{name: $name, tag_name: $tag, ref: $ref, description: $description, assets: {links: $links}}' \
  > "$dir/release.json"

status=$(curl --silent --show-error --config "$auth" --output "$dir/release-response.json" --write-out '%{http_code}' \
  --header 'Content-Type: application/json' --data "@$dir/release.json" "$api/releases")
if [ "$status" != 201 ]; then
  echo "GitLab answered $status when creating the release:" >&2
  jq -r '.message // .' "$dir/release-response.json" >&2 || cat "$dir/release-response.json" >&2
  echo "If the job token may not create releases or the v* tags are protected, set RELEASE_TOKEN (docs/releases.md)." >&2
  exit 1
fi
echo "Released WeMailIt $VERSION: $CI_PROJECT_URL/-/releases/v$VERSION"
