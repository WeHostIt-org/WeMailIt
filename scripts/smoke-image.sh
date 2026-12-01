#!/bin/sh
# Smoke-tests a built server image: the version it reports, and a real start
# with the settings compose.yaml uses (read-only filesystem, no capabilities,
# no-new-privileges, the data volume, a PostgreSQL 18 database on a network of
# its own, made by scripts/postgres-init/10-wemailit.sh, with the passwords in
# files) until its health check passes, and that the server then made its
# schema in the database as the ordinary role wemailit.
#   scripts/smoke-image.sh IMAGE [EXPECTED_VERSION]
# SMOKE_POSTGRES_IMAGE overrides the database image (default postgres:18-alpine,
# as in compose.yaml; pulled by tag, not pinned by digest).
#
# Works against a remote Docker daemon (the CI's Docker-in-Docker service): the
# password files and the init script are written into Docker volumes, not
# bind-mounted from this machine's filesystem. The passwords are random, made
# here, never printed, and removed with everything else at the end.
# Under Git Bash on Windows, run it with MSYS_NO_PATHCONV=1 (paths such as
# /bin/sh would otherwise be rewritten into Windows paths).
set -eu
image=$1
want=${2:-}
pg_image=${SMOKE_POSTGRES_IMAGE:-postgres:18-alpine}
init_script=$(dirname "$0")/postgres-init/10-wemailit.sh
test -f "$init_script" || { echo "cannot find $init_script" >&2; exit 1; }

got=$(docker run --rm "$image" --version)
echo "$got"
if [ -n "$want" ] && [ "$got" != "wemailit-server $want" ]; then
  echo "expected version $want" >&2
  exit 1
fi

name=wemailit-smoke-$$
db=$name-db
net=$name-net
# Both passwords, for the db container; the application password alone, for
# the server (as in compose.yaml, the server never gets the superuser's).
db_secrets=$name-db-secrets
app_secrets=$name-app-secrets
init=$name-init
cleanup() {
  docker rm -f -v "$name" "$db" > /dev/null 2>&1 || true
  docker network rm "$net" > /dev/null 2>&1 || true
  docker volume rm "$db_secrets" "$app_secrets" "$init" > /dev/null 2>&1 || true
}
trap cleanup EXIT
# An interrupted run (Ctrl-C, a stopped job) cleans up too: a plain sh runs
# the EXIT trap only on exit, not when killed by a signal.
trap 'exit 130' INT
trap 'exit 143' TERM HUP

# put VOLUME FILE MODE: stdin into FILE in VOLUME (a throwaway container of the
# database image, which is pulled anyway).
put() {
  docker run --rm -i --entrypoint /bin/sh -v "$1:/v" "$pg_image" \
    -c "umask 022 && cat > /v/$2 && chmod $3 /v/$2 && test -s /v/$2"
}
random_hex() {
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n'
}
docker volume create "$db_secrets" > /dev/null
docker volume create "$app_secrets" > /dev/null
docker volume create "$init" > /dev/null
app_password=$(random_hex)
printf '%s' "$app_password" | put "$db_secrets" wemailit_db_password 644
printf '%s' "$app_password" | put "$app_secrets" wemailit_db_password 644
random_hex | put "$db_secrets" wemailit_pg_admin_password 644
put "$init" 10-wemailit.sh 755 < "$init_script"

# --internal, like the wemailit-db network in compose.yaml; the alias "db"
# makes the URL the same as there (a single-label host, so sslmode=disable is
# not warned about).
docker network create --internal "$net" > /dev/null
docker run -d --name "$db" --network "$net" --network-alias db \
  --security-opt no-new-privileges:true --shm-size 256m --memory 1g \
  -e POSTGRES_USER=postgres \
  -e POSTGRES_PASSWORD_FILE=/run/secrets/wemailit_pg_admin_password \
  -e POSTGRES_INITDB_ARGS="--encoding=UTF8 --locale-provider=builtin --builtin-locale=C.UTF-8" \
  -v "$db_secrets:/run/secrets:ro" -v "$init:/docker-entrypoint-initdb.d:ro" \
  "$pg_image" > /dev/null

# Over TCP, as compose.yaml's health check: while it initialises (and runs the
# init script), PostgreSQL runs a temporary server on its socket only.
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

# psql as the superuser over the socket inside the database container, where
# local connections need no password.
sql() {
  docker exec "$db" psql -X -q -t -A -U postgres -d wemailit -c "$1"
}
role=$(sql "SELECT rolsuper::text || ' ' || rolcreatedb::text || ' ' || rolcreaterole::text
              FROM pg_roles WHERE rolname = 'wemailit'") || role=
db_owner=$(sql "SELECT pg_get_userbyid(datdba) FROM pg_database WHERE datname = 'wemailit'") || db_owner=
if [ "$role" != "false false false" ] || [ "$db_owner" != wemailit ]; then
  echo "the init script did not make an ordinary role wemailit owning the database wemailit (role: '$role', owner: '$db_owner'):" >&2
  docker logs "$db" >&2
  exit 1
fi
# The init script must not have logged the password (not shown if it did).
if docker logs "$db" 2>&1 | grep -q -F -e "$app_password"; then
  echo "the database log contains the wemailit password" >&2
  exit 1
fi
app_password=
echo "database role ok"

docker run -d --name "$name" --network "$net" --read-only --cap-drop ALL \
  --security-opt no-new-privileges:true --memory 2g -v /var/lib/wemailit \
  -v "$app_secrets:/run/secrets:ro" \
  -e WEMAILIT_DATABASE_URL="postgres://wemailit@db:5432/wemailit?sslmode=disable" \
  -e WEMAILIT_DATABASE_PASSWORD_FILE=/run/secrets/wemailit_db_password \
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
    # The server made its schema, owned by its own role.
    owner=$(sql "SELECT pg_get_userbyid(nspowner) FROM pg_namespace WHERE nspname = 'server'") || owner=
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
