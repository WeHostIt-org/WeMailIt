#!/usr/bin/env bash
# Creates WeMailIt's database role and database in the postgres:18 image.
#
# The official image runs the files in /docker-entrypoint-initdb.d once, as
# the postgres user, while it creates a new database cluster: only when the
# data volume is empty. compose.yaml mounts this directory there read-only.
# On a volume that already holds a database this file is never run.
#
# What it does, connected as the superuser over the local socket:
# - CREATE ROLE wemailit: may log in, is not a superuser, cannot create
#   roles or databases, cannot replicate or bypass row security. Its password
#   is the content of the Compose secret wemailit_db_password (the same file
#   the server reads), stored as a SCRAM-SHA-256 hash.
# - CREATE DATABASE wemailit OWNER wemailit (UTF-8, built-in C.UTF-8 locale).
#   As its owner the role may connect and create schemas in it: the server
#   creates "server" (and the mail engine later "mail") there and owns
#   everything in them. Advisory locks and session settings need nothing more.
# - REVOKE ALL ON DATABASE wemailit FROM PUBLIC: no other role may connect to
#   it or make temporary tables there (the superuser still can).
#
# Neither the password nor the statement that carries it is printed or
# logged: psql reads the file itself, and the session turns statement logging
# off first.
#
# The image either executes this file (when it is executable) or sources it
# into its own bash; both work: nothing here changes shell options or exits.

wemailit_init_database() {
  local password_file=/run/secrets/wemailit_db_password
  if [ ! -r "$password_file" ] \
    || [ "$(tr -d '\r\n' < "$password_file" | wc -c)" -lt 16 ]; then
    echo "10-wemailit.sh: $password_file is missing, unreadable or shorter than 16 characters; make secrets/db_password (docs/install.md), remove the new, still empty database volume and start again" >&2
    return 1
  fi
  # \set with backquotes runs the command inside psql; line endings are
  # removed (the server ignores a trailing CR/LF in the file too). The
  # quoted heredoc keeps bash from touching any of it.
  psql -X -q -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname postgres <<'SQL' || return 1
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
SET log_min_duration_statement = -1;
SET password_encryption = 'scram-sha-256';
\set wemailit_password `tr -d '\r\n' < /run/secrets/wemailit_db_password`
CREATE ROLE wemailit LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
  PASSWORD :'wemailit_password';
\unset wemailit_password
CREATE DATABASE wemailit OWNER wemailit ENCODING 'UTF8'
  LOCALE_PROVIDER builtin BUILTIN_LOCALE 'C.UTF-8' TEMPLATE template0;
REVOKE ALL ON DATABASE wemailit FROM PUBLIC;
SQL
  echo "10-wemailit.sh: created the role wemailit (not a superuser) and its database wemailit"
}

wemailit_init_database
