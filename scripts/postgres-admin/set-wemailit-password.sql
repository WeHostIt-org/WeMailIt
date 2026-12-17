-- Changes the password of the database role wemailit to the content of
-- /tmp/wemailit-new-password inside the db container, without the password
-- appearing in a log, a process list or the shell history. Run as the
-- superuser; see "Changing The Database Password" in docs/install.md.
-- psql reads the file itself (backquotes); line endings are removed, as the
-- server ignores a trailing CR/LF in its password file.
SET log_statement = 'none';
SET log_min_error_statement = 'panic';
SET log_min_duration_statement = -1;
SET password_encryption = 'scram-sha-256';
\set wemailit_password `tr -d '\r\n' < /tmp/wemailit-new-password`
SELECT length(:'wemailit_password') >= 16 AS wemailit_password_ok \gset
\if :wemailit_password_ok
ALTER ROLE wemailit PASSWORD :'wemailit_password';
\unset wemailit_password
\echo 'Changed the password of the role wemailit.'
\else
\unset wemailit_password
DO $$ BEGIN RAISE EXCEPTION 'the new password file is missing or shorter than 16 characters: nothing changed'; END $$;
\endif
