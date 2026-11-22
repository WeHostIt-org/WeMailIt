#!/bin/sh
# Smoke-tests a built server image: the version it reports, and a real start
# with the settings compose.yaml uses (read-only filesystem, no capabilities,
# no-new-privileges, the data volume) until its health check passes.
#   scripts/smoke-image.sh IMAGE [EXPECTED_VERSION]
set -eu
image=$1
want=${2:-}

got=$(docker run --rm "$image" --version)
echo "$got"
if [ -n "$want" ] && [ "$got" != "wemailit-server $want" ]; then
  echo "expected version $want" >&2
  exit 1
fi

name=wemailit-smoke-$$
cleanup() {
  docker rm -f -v "$name" > /dev/null 2>&1 || true
}
trap cleanup EXIT
docker run -d --name "$name" --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  --memory 2g -v /var/lib/wemailit "$image" > /dev/null

# The image's HEALTHCHECK runs `wemailit-server --healthcheck` every 30 s;
# run it directly instead of waiting for Docker's schedule.
for i in $(seq 60); do
  if [ "$(docker inspect --format '{{.State.Running}}' "$name")" != true ]; then
    echo "the server stopped:" >&2
    docker logs "$name" >&2
    exit 1
  fi
  if docker exec "$name" wemailit-server --healthcheck > /dev/null 2>&1; then
    echo "the server is healthy after about $i s"
    # The web UI is in the image where the server looks for it.
    docker exec "$name" wemailit-server --help > /dev/null
    docker run --rm --entrypoint /bin/sh "$image" -c 'test -f "$WEMAILIT_WEB_DIR/index.html"' || {
      echo "the image has no web UI" >&2
      exit 1
    }
    echo "web UI ok"
    exit 0
  fi
  sleep 1
done
echo "the server did not become healthy within 60 s:" >&2
docker logs "$name" >&2
exit 1
