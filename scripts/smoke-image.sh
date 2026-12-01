#!/bin/sh
# Smoke-tests a built server image: the version it reports, and a real start
# with the settings compose.yaml uses (read-only filesystem, no capabilities,
# no-new-privileges, the data volume, a PostgreSQL 18 database on a network of
# its own with the password in a file) until its health check passes, and that
# the server then made its schema in the database.
#   scripts/smoke-image.sh IMAGE [EXPECTED_VERSION]
# SMOKE_POSTGRES_IMAGE overrides the database image (default postgres:18-alpine,
# as in compose.yaml).
#
# Works against a remote Docker daemon (the CI's Docker-in-Docker service): the
# password file is written into a Docker volume, not bind-mounted from this
# machine's filesystem. The password is random, made here, never printed, and
# removed with everything else at the end.
set -eu
image=$1
want=${2:-}
pg_image=${SMOKE_POSTGRES_IMAGE:-postgres:18-alpine}

got=$(docker run --rm "$image" --version)
echo "$got"
if [ -n "$want" ] && [ "$got" != "wemailit-server $want" ]; then
  echo "expected version $want" >&2
  exit 1
fi

name=wemailit-smoke-$$
db=$name-db
net=$name-net
secrets=$name-secrets
cleanup() {
  docker rm -f -v "$name" "$db" > /dev/null 2>&1 || true
  docker network rm "$net" > /dev/null 2>&1 || true
  docker volume rm "$secrets" > /dev/null 2>&1 || true
}
trap cleanup EXIT

# The database password, as the owner's secrets/db_password: 32 random bytes
# in hex, in a file readable by PostgreSQL (UID 70) and the server (UID 10001).
docker volume create "$secrets" > /dev/null
head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' \
  | docker run --rm -i --entrypoint /bin/sh -v "$secrets:/secrets" "$pg_image" \
      -c 'umask 022 && cat > /secrets/db_password && test -s /secrets/db_password'

# --internal, like the wemailit-db network in compose.yaml; the alias "db"
# makes the URL the same as there (a single-label host, so sslmode=disable is
# not warned about).
docker network create --internal "$net" > /dev/null
docker run -d --name "$db" --network "$net" --network-alias db \
  --security-opt no-new-privileges:true --shm-size 256m --memory 1g \
  -e POSTGRES_USER=wemailit -e POSTGRES_DB=wemailit \
  -e POSTGRES_PASSWORD_FILE=/run/secrets/db_password \
  -e POSTGRES_INITDB_ARGS="--encoding=UTF8 --locale-provider=builtin --builtin-locale=C.UTF-8" \
  -v "$secrets:/run/secrets:ro" "$pg_image" > /dev/null

# Over TCP, as compose.yaml's health check: while it initialises, PostgreSQL
# runs a temporary server on its socket only.
ready=
for i in $(seq 90); do
  if [ "$(docker inspect --format '{{.State.Running}}' "$db")" != true ]; then
    echo "the database stopped:" >&2
    docker logs "$db" >&2
    exit 1
  fi
  if docker exec "$db" pg_isready -q -h 127.0.0.1 -p 5432 -U wemailit -d wemailit; then
    echo "the database is ready after about $i s"
    ready=1
    break
  fi
  sleep 1
done
if [ -z "$ready" ]; then
  echo "the database did not become ready within 90 s:" >&2
  docker logs "$db" >&2
  exit 1
fi

docker run -d --name "$name" --network "$net" --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true --memory 2g -v /var/lib/wemailit \
  -v "$secrets:/run/secrets:ro" \
  -e WEMAILIT_DATABASE_URL="postgres://wemailit@db:5432/wemailit?sslmode=disable" \
  -e WEMAILIT_DATABASE_PASSWORD_FILE=/run/secrets/db_password \
  "$image" > /dev/null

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
    # The server made its schema, owned by its role (psql over the socket
    # inside the database container, where local connections need no password).
    owner=$(docker exec "$db" psql -X -q -t -A -U wemailit -d wemailit \
      -c "SELECT pg_get_userbyid(nspowner) FROM pg_namespace WHERE nspname = 'server'") || owner=
    if [ "$owner" != wemailit ]; then
      echo "the server is healthy but its schema \"server\" is missing from the database (owner: '$owner')" >&2
      docker logs "$name" >&2
      exit 1
    fi
    echo "database schema ok"
    # No warning about the database settings (the password is in a file and
    # the host is a Compose-style service name).
    if docker logs "$name" 2>&1 | grep -q 'WEMAILIT_DATABASE'; then
      echo "the server warned about its database settings:" >&2
      docker logs "$name" 2>&1 | grep 'WEMAILIT_DATABASE' >&2
      exit 1
    fi
    exit 0
  fi
  sleep 1
done
echo "the server did not become healthy within 60 s:" >&2
docker logs "$name" >&2
exit 1
