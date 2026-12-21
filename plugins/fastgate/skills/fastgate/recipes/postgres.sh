#!/bin/sh
# One PostgreSQL server for many tests, and a private database for each of them.
#
# The shared level, once per set of inputs:
#   server <image> [server settings...]  start a server in Docker, export DATABASE_URL
#   seal                                 keep the database the steps before it filled as the template
#   release                              remove the server
# The copy level, for each test:
#   copy [NAME=text...]                  clone the template, export DATABASE_URL and each NAME
#   drop                                 drop the clone
#   ready                                check a kept server before it is used again
#
# Settings, as variables of the step:
#   SCHEMAS      schemas of the template, separated by spaces. Each clone gets them under new names.
#                Without it a clone keeps every schema as it is.
#   CONNECTIONS  the most connections one clone may hold (default 16)
#   MEMORY       the server's memory limit (default 3g)
#   DATA         the size of its data folder, which is in memory (default 2g)
#   IDLE         seconds the server lives on with no clone (default 1800)
#
# {url}, {url:N}, {urls}, {base-url}, {schema}, {schema:N} and {database} are filled in a NAME's text.
set -eu
umask 077

fail() { echo "postgres.sh: $*" >&2; exit 1; }

# A name that goes into SQL and into a URL is checked, never escaped.
plain() {
  case $1 in ''|*[!A-Za-z0-9_.-]*) fail "\`$1\` is no plain name" ;; esac
}

random() { od -An -N16 -tx1 /dev/urandom | tr -d ' \n'; }

# The server's private file: container, port, password, schemas.
state=${FASTGATE_PREPARED:?run by fastgate}/server
load() {
  [ -f "$state" ] || return 1
  { read -r container; read -r port; read -r password; read -r SCHEMAS; } < "$state"
}

# SQL from standard input, as the server's superuser, inside the container.
sql() {
  docker exec -i "$container" psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d postgres "$@"
}

gone() {
  [ -z "$(docker ps -aq --no-trunc --filter "id=$container")" ]
}

# url <user> <password> <database> [schema]
url() {
  printf 'postgresql://%s:%s@127.0.0.1:%s/%s' "$1" "$2" "$port" "$3"
  [ -z "${4:-}" ] || printf '?options=-c%%20search_path%%3D%s' "$4"
}

# Lines that rename each template schema, and point every function's own search_path at the new name.
rename_sql() {
  pairs=
  for old in $SCHEMAS; do
    new=$1; shift
    printf 'ALTER SCHEMA "%s" RENAME TO "%s";\n' "$old" "$new"
    pairs="$pairs${pairs:+, }'$old', '$new'"
  done
  cat <<SQL
DO \$rename\$
DECLARE r record; m jsonb := jsonb_build_object($pairs); e text; n text; new text[]; changed boolean;
BEGIN
  FOR r IN SELECT p.oid::regprocedure AS f, substr(c, 13) AS v FROM pg_proc p, unnest(p.proconfig) c
    WHERE starts_with(c, 'search_path=') LOOP
    new := ARRAY[]::text[]; changed := false;
    FOR e IN SELECT btrim(x) FROM regexp_split_to_table(r.v, ',(?=(?:[^"]*"[^"]*")*[^"]*\$)') AS x LOOP
      CONTINUE WHEN e = '';
      n := CASE WHEN left(e, 1) = '"' THEN replace(substr(e, 2, length(e) - 2), '""', '"') ELSE lower(e) END;
      IF m ? n THEN n := m ->> n; changed := true; END IF;
      new := new || quote_ident(n);
    END LOOP;
    IF changed THEN
      EXECUTE format('ALTER ROUTINE %s SET search_path TO %s', r.f, array_to_string(new, ', '));
    END IF;
  END LOOP;
END \$rename\$;
SQL
}

server() {
  image=$1; shift
  plain "$FASTGATE_ID"
  for s in ${SCHEMAS:-}; do plain "$s"; done
  password=$(random)
  # Create and start apart: a create whose answer was lost leaves a container that never runs, and
  # release finds it by its label.
  container=$(POSTGRES_PASSWORD=$password docker create --rm --pull never \
    --name "fg-$FASTGATE_ID" --label "fastgate.resource=$FASTGATE_ID" \
    --memory "${MEMORY:-3g}" --memory-swap "${MEMORY:-3g}" --shm-size 256m \
    --tmpfs "/fastgate-data:rw,size=${DATA:-2g}" -e PGDATA=/fastgate-data/pg \
    -e POSTGRES_PASSWORD -p 127.0.0.1::5432 "$image" \
    -c lc_messages=C "$@" -c fsync=off -c synchronous_commit=off -c full_page_writes=off)
  printf '%s\n0\n%s\n%s\n' "$container" "$password" "${SCHEMAS:-}" > "$state"
  docker start "$container" > /dev/null
  port=$(docker port "$container" 5432/tcp); port=${port##*:}
  printf '%s\n%s\n%s\n%s\n' "$container" "$port" "$password" "${SCHEMAS:-}" > "$state"
  # The image's own setup runs a server without TCP first, so only TCP says the real one is up.
  docker exec "$container" sh -c \
    'i=0; until pg_isready -q -h 127.0.0.1; do i=$((i+1)); [ $i -lt 600 ] || exit 1; sleep 0.1; done' ||
    fail "the server did not start: $(docker logs --tail 20 "$container" 2>&1)"
  {
    # The builder is a superuser, so a migration may create an extension. What it makes passes to
    # `tests`, the role every clone's own role belongs to.
    cat <<SQL
CREATE ROLE tests NOLOGIN;
CREATE ROLE builder LOGIN SUPERUSER PASSWORD '$password';
GRANT SET ON PARAMETER session_replication_role, deadlock_timeout, track_functions TO tests;
REVOKE CONNECT, TEMPORARY ON DATABASE postgres, template1 FROM PUBLIC;
CREATE SEQUENCE used;
CREATE DATABASE build TEMPLATE template1;
REVOKE ALL ON DATABASE build FROM PUBLIC;
\\connect build
SQL
    for s in ${SCHEMAS:-}; do printf 'CREATE SCHEMA "%s" AUTHORIZATION tests;\n' "$s"; done
  } | sql
  # The server stops by itself after IDLE seconds with no clone and no use, so it goes even if the
  # folder that knows it was deleted. Most clones live too short to be seen, so each use counts one
  # on `used`.
  idle=${IDLE:-1800}
  docker exec -d "$container" sh -c 'left=$1; last=; while [ "$left" -gt 0 ]; do sleep "$2"; left=$((left-$2))
    now=$(psql -XAtqU postgres -c "SELECT last_value, (SELECT count(*) FROM pg_database WHERE datname LIKE '\''copy\_%'\'') FROM used")
    [ "$now" = "$last" ] && [ "${now#*|}" = 0 ] || left=$1
    last=$now; done; kill -INT 1' watch "$idle" $(((idle + 9) / 10))
  first=${SCHEMAS:-}; first=${first%% *}
  printf 'DATABASE_URL=%s\n' "$(url builder "$password" build "$first")" > "$FASTGATE_ENV"
}

# Runs a project's own command once for each schema, with that schema's DATABASE_URL.
each() {
  load || fail "no server"
  for s in $SCHEMAS; do
    DATABASE_URL=$(url builder "$password" build "$s") "$@"
  done
}

seal() {
  load || fail "no server"
  sql <<'SQL'
\connect build
DO $owners$ DECLARE r record; BEGIN
  FOR r IN SELECT evtname FROM pg_event_trigger WHERE evtowner = 'builder'::regrole LOOP
    EXECUTE format('ALTER EVENT TRIGGER %I OWNER TO CURRENT_USER', r.evtname);
  END LOOP;
  FOR r IN SELECT fdwname FROM pg_foreign_data_wrapper WHERE fdwowner = 'builder'::regrole LOOP
    EXECUTE format('ALTER FOREIGN DATA WRAPPER %I OWNER TO CURRENT_USER', r.fdwname);
  END LOOP;
END $owners$;
REASSIGN OWNED BY builder TO tests;
\connect postgres
ALTER ROLE builder NOLOGIN;
ALTER DATABASE build ALLOW_CONNECTIONS false;
SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity WHERE datname = 'build' \g /dev/null
ALTER DATABASE build RENAME TO seed;
SQL
  [ -n "$SCHEMAS" ] || return 0
  # A clone's schemas have new names. Text that holds an old name, such as a function's body or a
  # row, would point at nothing there.
  trial=
  for s in $SCHEMAS; do trial="$trial test_$(random)"; done
  { printf 'CREATE DATABASE trial TEMPLATE seed;\nALTER DATABASE trial ALLOW_CONNECTIONS true;\n\\connect trial\n'
    rename_sql $trial; } | sql
  for s in $SCHEMAS; do
    left=$(docker exec "$container" pg_dump -U postgres trial | grep -n -i -w -m 5 -e "$s") &&
      fail "the template names its schema $s as text, which a clone's new schema would not match:
$left"
  done
  echo 'DROP DATABASE trial WITH (FORCE);' | sql
}

ready() {
  # A clone is ready once `copy` ended. Without a copy number this asks about the kept server.
  [ -z "${FASTGATE_COPY:-}" ] || return 0
  load || fail "no server"
  [ "$(echo "SELECT count(*) FROM pg_database WHERE datname = 'seed' AND nextval('used') > 0" | sql)" = 1 ] ||
    fail "the server has no template"
}

# replace <text> <from> <to>, without starting a program
replace() {
  rest=$1; out=
  while :; do
    case $rest in
      *"$2"*) out=$out${rest%%"$2"*}$3; rest=${rest#*"$2"} ;;
      *) break ;;
    esac
  done
  printf '%s' "$out$rest"
}

copy() {
  load || fail "no server"
  plain "$FASTGATE_ID"
  name=copy_$FASTGATE_ID
  secret=$(random)
  fresh=
  for s in $SCHEMAS; do fresh="$fresh${fresh:+ }test_$(random)"; done
  {
    cat <<SQL
SELECT nextval('used') \\g /dev/null
CREATE ROLE "$name" NOLOGIN PASSWORD '$secret' CONNECTION LIMIT ${CONNECTIONS:-16} IN ROLE tests;
CREATE DATABASE "$name" TEMPLATE seed;
REVOKE ALL ON DATABASE "$name" FROM PUBLIC;
GRANT ALL ON DATABASE "$name" TO "$name";
ALTER DATABASE "$name" ALLOW_CONNECTIONS true;
SQL
    if [ -n "$SCHEMAS" ]; then printf '\\connect "%s"\n' "$name"; rename_sql $fresh; fi
    # No one signs in before the clone is complete.
    printf 'ALTER ROLE "%s" LOGIN;\n' "$name"
  } | sql
  base=$(url "$name" "$secret" "$name")
  first=${fresh%% *}
  main=$(url "$name" "$secret" "$name" "$first")
  {
    printf 'DATABASE_URL=%s\nPGHOST=127.0.0.1\nPGPORT=%s\nPGDATABASE=%s\nPGUSER=%s\nPGPASSWORD=%s\n' \
      "$main" "$port" "$name" "$name" "$secret"
    [ -z "$first" ] || printf 'PGOPTIONS=-c search_path=%s\n' "$first"
    for pair in "$@"; do
      text=${pair#*=}
      text=$(replace "$text" '{url}' "$main")
      text=$(replace "$text" '{base-url}' "$base")
      text=$(replace "$text" '{schema}' "$first")
      text=$(replace "$text" '{database}' "$name")
      n=0; urls=
      for s in $fresh; do
        each=$(url "$name" "$secret" "$name" "$s")
        text=$(replace "$text" "{url:$n}" "$each")
        text=$(replace "$text" "{schema:$n}" "$s")
        urls="$urls${urls:+ }$each"; n=$((n+1))
      done
      printf '%s=%s\n' "${pair%%=*}" "$(replace "$text" '{urls}' "$urls")"
    done
  } > "$FASTGATE_ENV"
}

drop() {
  # No server file, no server: `copy` could not have made anything.
  load || return 0
  plain "$FASTGATE_ID"
  name=copy_$FASTGATE_ID
  # A transaction the test left prepared holds locks that not even a forced drop ends.
  sql -v "name=$name" <<'SQL' || { gone && return 0; fail "could not drop $name"; }
SET client_min_messages = warning;
SELECT EXISTS (SELECT FROM pg_prepared_xacts WHERE database = :'name') AS prepared \gset
\if :prepared
\connect :"name"
SELECT format('ROLLBACK PREPARED %L', gid) FROM pg_prepared_xacts WHERE database = current_database() \gexec
\connect postgres
SET client_min_messages = warning;
\endif
DROP DATABASE IF EXISTS :"name" WITH (FORCE);
DROP ROLE IF EXISTS :"name";
SQL
}

release() {
  plain "$FASTGATE_ID"
  found=$(docker ps -aq --no-trunc --filter "label=fastgate.resource=$FASTGATE_ID")
  # Already gone, by itself or by an earlier release: nothing is left to do.
  [ -n "$found" ] || return 0
  docker rm -f -v $found > /dev/null || { container=$found; gone; }
}

verb=${1:?a verb}; shift
case $verb in
  server|each|seal|ready|copy|drop|release) "$verb" "$@" ;;
  *) fail "unknown verb $verb" ;;
esac
