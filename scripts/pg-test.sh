#!/bin/sh
# A local PostgreSQL 18 for WeMailIt's tests (Linux; scripts/pg-test.ps1 is
# the Windows twin). See docs/development.md, "Testing With PostgreSQL".
#
#   scripts/pg-test.sh start    create the cluster on first use (scram-sha-256,
#                               a generated password that is never printed) and
#                               start it on 127.0.0.1 only, fsync off (test data)
#   eval "$(scripts/pg-test.sh env)"   point the tests at it (the port is read
#                               from the running server's postmaster.pid)
#   scripts/pg-test.sh status | stop | reset   (reset drops all test schemas)
#
# Variables: WEMAILIT_PG_BIN (default /usr/lib/postgresql/18/bin),
# WEMAILIT_PG_DATA (default ${XDG_RUNTIME_DIR:-$HOME/.cache}/wemailit-pg18-test,
# never a world-writable directory such as /tmp), WEMAILIT_PG_PORT (default
# 55432, for start).
set -eu

BIN=${WEMAILIT_PG_BIN:-/usr/lib/postgresql/18/bin}
DATA=${WEMAILIT_PG_DATA:-${XDG_RUNTIME_DIR:-$HOME/.cache}/wemailit-pg18-test}
PORT=${WEMAILIT_PG_PORT:-55432}
PASSWORD_FILE="$DATA.password"

# The tools, checked here and not inside $(...), where `exit` would only
# leave the subshell.
for t in pg_ctl initdb psql; do
    if [ ! -x "$BIN/$t" ]; then
        echo "$BIN/$t not found; set WEMAILIT_PG_BIN to PostgreSQL 18's bin directory" >&2
        exit 1
    fi
done
PG_CTL="$BIN/pg_ctl"
INITDB="$BIN/initdb"
PSQL="$BIN/psql"

running() {
    [ -f "$DATA/PG_VERSION" ] && "$PG_CTL" -D "$DATA" status >/dev/null 2>&1
}

# The port of the server running from THIS data directory (line 4 of
# postmaster.pid); fails when it does not run, so env and reset never point
# at another server that owns the port.
running_port() {
    if ! running; then
        echo "the test server in $DATA is not running; run scripts/pg-test.sh start" >&2
        exit 1
    fi
    p=$(sed -n 4p "$DATA/postmaster.pid")
    case "$p" in
    '' | *[!0-9]*)
        echo "cannot read the port from $DATA/postmaster.pid" >&2
        exit 1
        ;;
    esac
    printf '%s' "$p"
}

# Single quotes for eval: ' becomes '\''.
quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

init_cluster() {
    [ -f "$DATA/PG_VERSION" ] && return 0
    if [ -d "$DATA" ] && [ -n "$(ls -A "$DATA")" ]; then
        echo "$DATA exists but is not a PostgreSQL data directory" >&2
        exit 1
    fi
    parent=$(dirname "$DATA")
    mkdir -p "$parent"
    mkdir -p -m 700 "$DATA"
    if [ ! -O "$DATA" ]; then
        echo "$DATA belongs to another user" >&2
        exit 1
    fi
    chmod 700 "$DATA"
    # Never write into a file someone else may have created first: remove
    # it, create it new (noclobber fails if it reappeared), and check it is
    # ours. URL-safe, no line break (initdb's --pwfile reads the first line).
    rm -f "$PASSWORD_FILE"
    (
        umask 077
        set -C
        head -c 32 /dev/urandom | base64 | tr -d '=\n' | tr '+/' '-_' >"$PASSWORD_FILE"
    )
    if [ ! -O "$PASSWORD_FILE" ] || [ -L "$PASSWORD_FILE" ]; then
        echo "$PASSWORD_FILE is not a file of this user; refusing to continue" >&2
        exit 1
    fi
    echo "Creating the test cluster in $DATA"
    "$INITDB" -D "$DATA" -U postgres -A scram-sha-256 --pwfile="$PASSWORD_FILE" \
        --encoding=UTF8 --locale-provider=builtin --builtin-locale=C.UTF-8 --no-instructions
}

case "${1:-start}" in
start)
    init_cluster
    if running; then
        echo "Already running on 127.0.0.1:$(running_port)"
    else
        "$PG_CTL" -D "$DATA" -l "$DATA/server.log" -w \
            -o "-p $PORT -h 127.0.0.1 -k '' -c fsync=off -c synchronous_commit=off -c full_page_writes=off -c max_connections=200 -c max_locks_per_transaction=512 -c shared_buffers=64MB" \
            start
        echo "Running on 127.0.0.1:$(running_port)"
    fi
    echo 'Point the tests at it with:  eval "$(scripts/pg-test.sh env)"'
    ;;
env)
    port=$(running_port)
    echo "export WEMAILIT_TEST_DATABASE_URL=$(quote "postgres://postgres@127.0.0.1:$port/postgres?sslmode=disable")"
    echo "export WEMAILIT_TEST_DATABASE_PASSWORD_FILE=$(quote "$PASSWORD_FILE")"
    ;;
status)
    if [ ! -f "$DATA/PG_VERSION" ]; then
        echo "No test cluster in $DATA yet; run start"
        exit 3
    fi
    "$PG_CTL" -D "$DATA" status
    ;;
stop)
    if running; then
        "$PG_CTL" -D "$DATA" stop -m fast -w
    else
        echo "Not running"
    fi
    ;;
reset)
    port=$(running_port)
    [ -f "$PASSWORD_FILE" ] || { echo "$PASSWORD_FILE is missing; run start first" >&2; exit 1; }
    # PGPASSWORD for this one command only, never exported to the shell.
    PGPASSWORD=$(cat "$PASSWORD_FILE") "$PSQL" -h 127.0.0.1 -p "$port" -U postgres -d postgres \
        -v ON_ERROR_STOP=1 -q -c "DO \$\$ DECLARE s text; BEGIN FOR s IN SELECT nspname FROM pg_namespace WHERE nspname ~ '^t[0-9]+_[0-9]+_[0-9]+_' LOOP EXECUTE format('DROP SCHEMA %I CASCADE', s); END LOOP; END \$\$"
    echo "Dropped all test schemas"
    ;;
*)
    echo "usage: $0 start|env|status|stop|reset" >&2
    exit 2
    ;;
esac
