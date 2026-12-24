#!/bin/sh
# One PostgreSQL server for many tests, and a private database for each of them.
#
# The shared level, once per set of inputs:
#   server <image> [server settings...]  start a server in Docker, export DATABASE_URL
#   each [NAME=text...] <command...>     run a command once for each schema, with its DATABASE_URL
#   seal                                 keep the database those steps filled as the template
#   release                              remove the server
# The copy level, for each test:
#   copy [NAME=text...]                  clone the template, export DATABASE_URL and each NAME
#   drop                                 drop the clone
#   ready                                check a kept server before it is used again
# For a command around the clone, such as one that fills a bucket:
#   clone, open [NAME=text...]           the two halves of `copy`: after `clone` the schemas still
#                                        have the template's names, and `open` renames them
#   with [NAME=text...] <command...>     run a command with the clone's DATABASE_URL, in `start` or
#                                        in `stop`; it does nothing when no clone was made
#   settle                               end transactions the test left prepared, before a `with`
#                                        in `stop` that writes to the clone
# For a runner with its own workers:
#   workers <NAME> [OTHER...]            the first copy's URL in DATABASE_URL, the others in NAME, and
#                                        each OTHER as `copy` gave it to the first copy
#
# In a resource with no `prepare` every copy has a server of its own: run `server`, `each`, `seal`
# and `copy` in `start`, and `release` in `stop`. `server` then exports nothing.
#
# Settings, as variables of the step:
#   SCHEMAS      schemas of the template, separated by spaces. Each clone gets them under new names.
#                Without it a clone keeps every schema as it is.
#   CONNECTIONS  the most connections one clone may hold (default 16, or all but one where each
#                copy has a server of its own)
#   CREATEDB     1 lets the clone's login create databases, and `workers` that of every copy but the
#                first, which is the runner's. Only where each copy has a server of its own.
#   CASES        for `with`: the test names it runs for, as patterns separated by spaces. It is an
#                error when FASTGATE_CASE does not name the test.
#   EACH         for `with`: 1 runs the command once for each schema, with that schema first
#   INITDB       arguments for the image's initdb
#   MEMORY       the server's memory limit (default 3g), only where the resource file sets no `memory`.
#                Set `memory` there instead: the server then gets what is reserved.
#   DATA         the size of its data folder, which is in memory (default 2g)
#   IDLE         seconds the server lives on with no clone (default 1800). Its container then stays,
#                stopped, until `release`.
#
# Install the PostgreSQL client for speed: with a `psql` on PATH a copy and its drop took 80 ms on an
# 8-core server, without one 164 ms. The fallback is `docker exec` and the container's own client.
#
# {url}, {url:N}, {urls}, {base-url}, {schema}, {schema:N}, {database}, {container}, {root},
# {owner-pid} and {owner-birth} are filled in a NAME's text and in a command's arguments. Double the
# braces in the resource file.
set -eu
umask 077

fail() { echo "postgres.sh: $*" >&2; exit 1; }

# How many processes of container $1 the kernel killed for memory so far, in $kills, and nothing when
# that is unknown. The container's first process is $2 here. The kernel's count is there at once, and
# Docker's own answer only a moment later. The count is read on this machine when Docker runs on it,
# which the container's ID in the path proves, or in the container.
kernel_kills() {
  at=
  { read -r at < "/proc/$2/cgroup"; } 2> /dev/null || :
  events=
  case $at in
    0::*"$1"*)
      below=${at##*"$1"}; at=${at#0::}; at=${at%"$below"}${below%%/*}
      events=$(cat "/sys/fs/cgroup$at/memory.events" 2> /dev/null) || :
      ;;
  esac
  [ -n "$events" ] || events=$(docker exec "$1" cat /sys/fs/cgroup/memory.events 2> /dev/null) || :
  kills=
  case $events in *"oom_kill "*) kills=${events##*"oom_kill "}; kills=${kills%%[!0-9]*} ;; esac
}

# The same count, asked of the server itself in a session that is open anyway.
kills_sql() {
  cat <<'SQL'
SELECT substring(pg_read_file('/sys/fs/cgroup/memory.events', 0, 4096, true) FROM 'oom_kill (\d+)');
SQL
}

# A kept server counts on for all its life, so each copy notes in its own folder what stood there when
# it was made. Beside the server stands the count that a copy saw last. Only a later kill has to do
# with a step. The count from which one is later comes into $seen.
seen_before() {
  seen=
  for file in "${FASTGATE_DIR:-}/kills" "${state%/*}/kills"; do
    [ -n "$seen" ] || { read -r seen < "$file"; } 2> /dev/null || :
  done
  seen=${seen:-0}
}

# note <file...>: keeps $kills there, when the server knew it
note() {
  case $kills in ''|*[!0-9]*) return 0 ;; esac
  for file in "$@"; do printf '%s\n' "$kills" > "$file"; done
}

# Whether one of these containers had a process killed for memory since then. Docker keeps the answer
# for one that no longer runs, and there the end by a kill tells a new one from an old one.
any_killed() {
  seen_before
  states=$(docker inspect --format '{{.State.OOMKilled}} {{.State.Pid}} {{.Id}} {{.State.ExitCode}}' "$@" 2> /dev/null) || :
  while read -r known pid id ended; do
    kills=
    [ "${pid:-0}" = 0 ] || kernel_kills "$id" "$pid"
    if [ -n "$kills" ]; then
      [ "$kills" -le "$seen" ] || return 0
    elif [ "$known" = true ]; then
      [ "$seen" != 0 ] && [ "$ended" != 137 ] || return 0
    fi
  done <<STATES
$states
STATES
  return 1
}

# Says so when one of these containers was killed for memory. fastgate looks for these words, and
# then names the resource and its `memory` key.
say_killed() {
  ! any_killed "$@" || echo "postgres.sh: the server was killed for memory"
}

# A name that goes into SQL and into a URL is checked, never escaped.
plain() {
  case $1 in ''|*[!A-Za-z0-9_.-]*) fail "\`$1\` is no plain name" ;; esac
}

# randoms <count>: that many random names of 32 digits, one a line, from one read
randoms() {
  digits=$(od -An -v -tx1 -N $((16 * $1)) /dev/urandom | tr -d ' \t\n')
  [ ${#digits} -eq $((32 * $1)) ] || fail "the system gave too few random bytes"
  while [ -n "$digits" ]; do
    rest=${digits#????????????????????????????????}
    printf '%s\n' "${digits%"$rest"}"
    digits=$rest
  done
}

# fresh_schemas [NAME...]: a new name for each template schema, in $renamed, from the random NAMEs
fresh_schemas() {
  renamed=
  for s in $SCHEMAS; do renamed="$renamed${renamed:+ }test_$1"; shift; done
}

# The server's private file: container, port, password, schemas. It belongs to the shared level, or
# to the copy where nothing is shared.
state=${FASTGATE_PREPARED:-${FASTGATE_DIR:?run by fastgate}}/server
load() {
  [ -f "$state" ] || return 1
  { read -r container; read -r port; read -r password; read -r SCHEMAS; } < "$state"
}

# The `psql` on PATH, in $client. Debian and Ubuntu put a script in /usr/bin that looks for the newest
# version at every start, which takes longer than the SQL of a drop. So behind that script the newest
# version's own program is taken, where these systems keep it.
find_client() {
  client=$(command -v psql) || return 1
  case $client in /usr/bin/psql|/bin/psql) ;; *) return 0 ;; esac
  head=
  { read -r head < "$client"; } 2> /dev/null || :
  case $head in '#!'*) ;; *) return 0 ;; esac
  newest=0
  for own in /usr/lib/postgresql/*/bin/psql; do
    major=${own#/usr/lib/postgresql/}; major=${major%%[!0-9]*}
    if [ -n "$major" ] && [ -x "$own" ] && [ "$major" -gt "$newest" ]; then newest=$major client=$own; fi
  done
}

# SQL from standard input, as the server's superuser. A `psql` on this machine starts in a fraction of
# the time a `docker exec` takes, which every copy and every drop would pay.
sql() {
  if find_client; then
    env -u PGSERVICE -u PGOPTIONS -u PGHOSTADDR -u PGSSLMODE PGPASSWORD="$password" \
      PGAPPNAME="${session:-fastgate}" \
      "$client" -XAtq -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$port" -U postgres -d postgres "$@"
    return
  fi
  docker exec -i -e "PGAPPNAME=${session:-fastgate}" "$container" psql -XAtq -v ON_ERROR_STOP=1 -U postgres -d postgres "$@"
}

# Whether Docker answered that the server does not run. Its data was in memory, so its clones ended
# with it. No answer is no proof.
gone() {
  left=$(docker ps -q --no-trunc --filter "id=$container") && [ -z "$left" ]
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
  [ -z "${FASTGATE_MEMORY:-}" ] || [ -z "${MEMORY:-}" ] ||
    fail "the resource file sets \`memory\` and this step sets MEMORY. Remove MEMORY"
  limit=${FASTGATE_MEMORY:-${MEMORY:-3g}}
  plain "$FASTGATE_ID"
  for s in ${SCHEMAS:-}; do
    # Every new database has these already.
    case $s in
      public|information_schema|pg_*) fail "\`$s\` is a schema PostgreSQL keeps for itself" ;;
      *[!A-Za-z0-9_]*) fail "\`$s\` is no plain schema name" ;;
    esac
  done
  password=$(randoms 1)
  # Create and start apart: a create whose answer was lost leaves a container that never runs, and
  # release finds it by its label. Without `--rm`, so that a killed server can still be asked why.
  container=$(POSTGRES_PASSWORD=$password docker create --pull never \
    --name "fg-$FASTGATE_ID" --label "fastgate.resource=$FASTGATE_ID" \
    --memory "$limit" --memory-swap "$limit" --shm-size 256m \
    --tmpfs "/fastgate-data:rw,size=${DATA:-2g}" -e PGDATA=/fastgate-data/pg \
    -e POSTGRES_PASSWORD -e "POSTGRES_INITDB_ARGS=${INITDB:-}" -p 127.0.0.1::5432 "$image" \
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
-- The password is random, so many hashing rounds protect nothing, and every copy and drop would wait
-- for them. A login that a project's client uses keeps the default, because some clients refuse less.
SELECT 'SET scram_iterations = 1' FROM pg_settings WHERE name = 'scram_iterations' \\gexec
ALTER ROLE postgres PASSWORD '$password';
SELECT 'RESET scram_iterations' FROM pg_settings WHERE name = 'scram_iterations' \\gexec
CREATE ROLE tests NOLOGIN;
CREATE ROLE builder LOGIN SUPERUSER PASSWORD '$password';
GRANT SET ON PARAMETER session_replication_role, deadlock_timeout, track_functions TO tests;
REVOKE CONNECT, TEMPORARY ON DATABASE postgres, template1 FROM PUBLIC;
CREATE SEQUENCE used;
CREATE TABLE dropped (name text PRIMARY KEY);
CREATE DATABASE build TEMPLATE template1;
REVOKE ALL ON DATABASE build FROM PUBLIC;
\\connect build
SQL
    for s in ${SCHEMAS:-}; do printf 'CREATE SCHEMA "%s" AUTHORIZATION tests;\n' "$s"; done
  } | sql
  # The server stops by itself after IDLE seconds with no clone and no use, so it goes even if the
  # folder that knows it was deleted. Most clones live too short to be seen, so each use counts one
  # on `used`. A migration that is still connected keeps the server too.
  idle=${IDLE:-1800}
  docker exec -d "$container" sh -c 'left=$1; last=; while [ "$left" -gt 0 ]; do sleep "$2"; left=$((left-$2))
    now=$(psql -XAtqU postgres -c "SELECT last_value, (SELECT count(*) FROM pg_database WHERE datname LIKE '\''copy\_%'\'') + (SELECT count(*) FROM pg_stat_activity WHERE datname = '\''build'\'') FROM used")
    [ "$now" = "$last" ] && [ "${now#*|}" = 0 ] || left=$1
    last=$now; done; kill -INT 1' watch "$idle" $(((idle + 9) / 10))
  [ -n "${FASTGATE_PREPARED:-}" ] || return 0
  first=${SCHEMAS:-}; first=${first%% *}
  printf 'DATABASE_URL=%s\n' "$(url builder "$password" build "$first")" > "$FASTGATE_ENV"
}

# Runs a project's own command once for each schema, on the database the template is made from.
each() {
  load || fail "no server"
  user=builder name=build secret=$password
  for s in $SCHEMAS; do
    fresh=$s; values
    (run_filled "$@")
  done
  [ -n "$SCHEMAS" ] || { fresh=; values; (run_filled "$@"); }
}

seal_sql() {
  cat <<'SQL'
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
}

seal() {
  load || fail "no server"
  kills=$({ seal_sql; kills_sql; } | sql)
  # A step can pass although the server lost a process. No copy is made of what it left.
  [ "${kills:-0}" = 0 ] || fail "a process of the server was killed for memory"
  [ -n "$SCHEMAS" ] || return 0
  # A clone's schemas have new names. Text that holds an old name, such as a function's body or a
  # row, would point at nothing there.
  set -- $SCHEMAS
  # shellcheck disable=SC2046 # the names are meant to split
  fresh_schemas $(randoms $#)
  { printf 'CREATE DATABASE trial TEMPLATE seed STRATEGY FILE_COPY;\nALTER DATABASE trial ALLOW_CONNECTIONS true;\n\\connect trial\n'
    rename_sql $renamed; } | sql
  dump=${state%/*}/dump
  docker exec "$container" pg_dump -U postgres trial > "$dump"
  for s in $SCHEMAS; do
    left=$(grep -n -i -w -F -m 5 -e "$s" "$dump") &&
      fail "the template names its schema $s as text, which a clone's new schema would not match:
$left"
  done
  rm -f "$dump"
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

# The clone's private file: login and password, its schemas, and whether the login creates databases.
# `made` stands beside it once the clone exists.
clone_file=${FASTGATE_DIR:-}/clone
of_clone() {
  load && [ -f "$clone_file" ] || return 1
  { read -r name; read -r secret; read -r fresh; read -r creates; } < "$clone_file"
  user=$name; values
}

# The addresses of $name for $user, with the schemas $fresh.
values() {
  base=$(url "$user" "$secret" "$name")
  first=${fresh%% *}
  main=$(url "$user" "$secret" "$name" "$first")
}

new_clone() {
  load || fail "no server"
  plain "$FASTGATE_ID"
  set -- $SCHEMAS
  # shellcheck disable=SC2046 # the names are meant to split
  set -- $(randoms $(($# + 1)))
  new_secret=$1; shift
  fresh_schemas "$@"
  new_creates=${CREATEDB:-}
  [ "$new_creates" != workers ] || [ "${FASTGATE_COPY:?a copy of a batch}" -gt 0 ] || new_creates=
  printf '%s\n' "copy_$FASTGATE_ID" "$new_secret" "$renamed" "$new_creates" > "$clone_file"
  of_clone
}

clone_sql() {
  # A login that creates databases must own them alone, so it shares no role.
  # Where the template has no schemas of its own, tests use `public`, which only the database's
  # owner may create in.
  owner=; [ -n "$SCHEMAS" ] || owner="OWNER \"$name\""
  rights='IN ROLE tests'; [ -z "$creates" ] || rights=CREATEDB
  cat <<SQL
SELECT nextval('used') \\g /dev/null
DO \$late\$ BEGIN
  IF EXISTS (SELECT FROM dropped WHERE name = '$name') THEN RAISE '$name was dropped already'; END IF;
END \$late\$;
CREATE ROLE "$name" LOGIN PASSWORD '$secret' CONNECTION LIMIT ${CONNECTIONS:-16} $rights;
CREATE DATABASE "$name" $owner TEMPLATE seed STRATEGY FILE_COPY ALLOW_CONNECTIONS false;
REVOKE ALL ON DATABASE "$name" FROM PUBLIC;
GRANT ALL ON DATABASE "$name" TO "$name";
ALTER DATABASE "$name" ALLOW_CONNECTIONS true;
SQL
  # Nobody else uses such a server, so its one clone gets the room, less one for this script.
  [ -n "${CONNECTIONS:-}${FASTGATE_PREPARED:-}" ] || cat <<SQL
SELECT format('ALTER ROLE %I CONNECTION LIMIT %s', '$name', current_setting('max_connections')::int
  - current_setting('superuser_reserved_connections')::int
  - coalesce(current_setting('reserved_connections', true)::int, 0) - 1) \\gexec
SQL
  [ -z "$creates" ] || cat <<SQL
GRANT SET ON PARAMETER session_replication_role, deadlock_timeout, track_functions TO "$name";
-- PostgreSQL's own cleanup may work in a database this login made, and DROP DATABASE WITH (FORCE)
-- must end it. From version 16 on the login cannot give its databases to the shared role.
SELECT 'GRANT pg_signal_backend TO "$name"' || CASE WHEN current_setting('server_version_num')::int >= 160000
  THEN ' WITH INHERIT TRUE, SET FALSE' ELSE '' END \\gexec
\\connect "$name"
REASSIGN OWNED BY tests TO "$name";
SQL
}

open_sql() {
  [ -z "$fresh" ] || { printf '\\connect "%s"\n' "$name"; rename_sql $fresh; }
}

# fill <text>: the text with the clone's values
fill() {
  text=$(replace "$1" '{url}' "$main")
  text=$(replace "$text" '{base-url}' "$base")
  text=$(replace "$text" '{schema}' "$first")
  text=$(replace "$text" '{database}' "$name")
  text=$(replace "$text" '{container}' "$container")
  text=$(replace "$text" '{root}' "$PWD")
  text=$(replace "$text" '{owner-pid}' "${FASTGATE_OWNER_PID:-}")
  text=$(replace "$text" '{owner-birth}' "${FASTGATE_OWNER_BIRTH:-}")
  n=0; urls=
  for s in $fresh; do
    of_s=$(url "$user" "$secret" "$name" "$s")
    text=$(replace "$text" "{url:$n}" "$of_s")
    text=$(replace "$text" "{schema:$n}" "$s")
    urls="$urls${urls:+ }$of_s"; n=$((n+1))
  done
  replace "$text" '{urls}' "${urls:-$main}"
}

export_clone() {
  own=' '
  for pair in "$@"; do own="$own${pair%%=*} "; done
  {
    unless_own DATABASE_URL "$main"
    unless_own PGHOST 127.0.0.1
    unless_own PGPORT "$port"
    # Bun connects to PGDATABASE even when its URL names another database, so a test that creates
    # databases of its own would write to this one. libpq then takes the login's name, the same text.
    [ -n "$creates" ] || unless_own PGDATABASE "$name"
    unless_own PGUSER "$name"
    unless_own PGPASSWORD "$secret"
    [ -z "$first" ] || unless_own PGOPTIONS "-c search_path=$first"
    for pair in "$@"; do printf '%s=%s\n' "${pair%%=*}" "$(fill "${pair#*=}")"; done
  } > "$FASTGATE_ENV"
}

# A name the project gives itself is written once, with the project's text.
unless_own() {
  case $own in *" $1 "*) ;; *) printf '%s=%s\n' "$1" "$2" ;; esac
}

copy() {
  new_clone
  kills=$({ kills_sql; clone_sql; open_sql; } | session=$name sql)
  : > "$FASTGATE_DIR/made"
  note "$FASTGATE_DIR/kills" "${state%/*}/kills"
  export_clone "$@"
}

clone() {
  new_clone
  kills=$({ kills_sql; clone_sql; } | session=$name sql)
  : > "$FASTGATE_DIR/made"
  note "$FASTGATE_DIR/kills" "${state%/*}/kills"
}

open() {
  of_clone || fail "no clone"
  open_sql | session=$name sql
  export_clone "$@"
}

with() {
  [ -f "$FASTGATE_DIR/made" ] && of_clone || return 0
  if [ -n "${CASES:-}" ]; then
    [ -n "${FASTGATE_CASE:-}" ] || fail "CASES names tests, and FASTGATE_CASE does not say which test this copy is for"
    wanted=
    set -f
    for pattern in $CASES; do
      # shellcheck disable=SC2254 # the pattern is meant to match
      case ${FASTGATE_CASE:-} in $pattern) wanted=1 ;; esac
    done
    set +f
    [ -n "$wanted" ] || return 0
  fi
  (run_filled "$@")
  [ -n "${EACH:-}" ] || return 0
  # Each other schema changes places with the first.
  all=$fresh
  for s in ${all#"${all%% *}"}; do
    fresh=$s
    for other in ${all#* }; do
      [ "$other" != "$s" ] || other=${all%% *}
      fresh="$fresh $other"
    done
    values
    (run_filled "$@")
  done
}

# Runs a command with the current database's variables. Leading NAME=text words become variables,
# so no address stands in a process list.
run_filled() {
  export DATABASE_URL="$main" PGHOST=127.0.0.1 PGPORT="$port" PGDATABASE="$name" PGUSER="$user" \
    PGPASSWORD="$secret" PGOPTIONS="${first:+-c search_path=$first}"
  # The names a command written for a `[database.<name>]` table reads.
  FASTGATE_DB_URLS=$(fill '{urls}')
  export FASTGATE_DB_URLS FASTGATE_DB_URL="$main" FASTGATE_DB_BASE_URL="$base" FASTGATE_DB_NAME="$name" \
    FASTGATE_DB_SCHEMAS="$fresh" FASTGATE_DB_CASE="${FASTGATE_CASE:-}" \
    FASTGATE_DB_WRAPPER_PID="${FASTGATE_OWNER_PID:-}" FASTGATE_DB_WRAPPER_BIRTH="${FASTGATE_OWNER_BIRTH:-}"
  while :; do
    case ${1:?a command} in
      [A-Za-z_]*=*) value=$(fill "${1#*=}"); export "${1%%=*}=$value"; shift ;;
      *) break ;;
    esac
  done
  # Fill each argument, and keep it one argument.
  count=$#
  while [ "$count" -gt 0 ]; do
    filled=$(fill "$1"); shift
    set -- "$@" "$filled"
    count=$((count-1))
  done
  "$@"
}

# A transaction the test left prepared holds its locks until it is rolled back. Not even a forced
# drop ends it.
settle_sql() {
  cat <<'SQL'
SET client_min_messages = warning;
SELECT EXISTS (SELECT FROM pg_prepared_xacts WHERE database = :'name') AS prepared \gset
\if :prepared
\connect :"name"
SELECT format('ROLLBACK PREPARED %L', gid) FROM pg_prepared_xacts WHERE database = current_database() \gexec
\connect postgres
SET client_min_messages = warning;
\endif
SQL
}

# Runs SQL that cleans up. A server that is gone took its clones with it. One that lost a process
# while this copy lived can be up again, and then only its count shows it.
clean() {
  if kills=$({ cat; kills_sql; } | sql -v "name=copy_$FASTGATE_ID"); then
    seen_before
    [ "${kills:-0}" -le "$seen" ] || echo "postgres.sh: a process of the server was killed for memory"
    note "${state%/*}/kills"
    return 0
  fi
  gone || fail "could not clean up copy_$FASTGATE_ID"
  say_killed "$container"
}

settle() {
  # No server file, no server: nothing could have been made.
  load || return 0
  settle_sql | clean
}

# The SQL of a killed `copy` runs on inside the server. So the drop first notes the name, which a copy
# that connects later reads before it makes anything, and then ends the sessions that came before.
stop_copy_sql() {
  cat <<'SQL'
INSERT INTO dropped VALUES (:'name') ON CONFLICT DO NOTHING;
SELECT coalesce(bool_and(pg_terminate_backend(pid, 5000)), true) AS stopped FROM pg_stat_activity
  WHERE application_name = :'name' AND pid <> pg_backend_pid() \gset
\if :stopped
\else
DO $$ BEGIN RAISE 'the copy this drop ends still runs'; END $$;
\endif
SQL
}

drop() {
  load || return 0
  plain "$FASTGATE_ID"
  { stop_copy_sql
    settle_sql
    printf 'DROP DATABASE IF EXISTS :"name" WITH (FORCE);\nDROP ROLE IF EXISTS :"name";\n'
  } | clean
}

workers() {
  # Only the last copy sees every copy's values. The kept server's check has no copy at all.
  [ -n "${FASTGATE_COPY:-}" ] && [ "$FASTGATE_COPY" -eq $((FASTGATE_COPIES - 1)) ] || return 0
  urls=$(told DATABASE_URL)
  [ -n "$urls" ] || fail "the copies exported no DATABASE_URL"
  rest=$(printf '%s\n' "$urls" | sed 1d | tr '\n' ' ')
  worker=$1; shift
  {
    printf 'DATABASE_URL=%s\n%s=%s\n' "$(printf '%s\n' "$urls" | sed -n 1p)" "$worker" "${rest% }"
    for other in "$@"; do
      printf '%s=%s\n' "$other" "$(told "$other" | sed -n 1p)"
    done
  } > "$FASTGATE_ENV"
}

# told <NAME>: the value each copy exported under it, one per line in the copies' order
told() {
  plain "$1"
  found=$(grep -E -o "\"$1\" *: *\"([^\"\\\\]|\\\\.)*\"" "$FASTGATE_MANIFEST" | sed 's/^"[^"]*" *: *"\(.*\)"$/\1/')
  case $found in *\\*) fail "the value of $1 needs escaping in JSON, which this script does not read" ;; esac
  printf '%s\n' "$found"
}

release() {
  plain "$FASTGATE_ID"
  tries=0
  while :; do
    # Every container of this server, one that no longer runs included.
    found=$(docker ps -aq --no-trunc --filter "label=fastgate.resource=$FASTGATE_ID")
    # Already gone, by itself or by an earlier release: nothing is left to do.
    [ -n "$found" ] || return 0
    [ "$tries" -lt 20 ] || fail "Docker did not remove $found"
    # shellcheck disable=SC2086 # each ID is a word
    [ "$tries" -gt 0 ] || say_killed $found
    docker rm -f -v $found > /dev/null && return 0
    # Docker refuses while it removes the container by itself, which ends within moments.
    tries=$((tries+1)); sleep 0.1
  done
}

# A step that failed because the server died says why.
container=
trap 'code=$?; [ $code = 0 ] || [ -z "$container" ] || say_killed "$container" >&2; exit $code' EXIT

verb=${1:?a verb}; shift
case $verb in
  server|each|seal|ready|copy|clone|open|with|settle|drop|workers|release) "$verb" "$@" ;;
  *) fail "unknown verb $verb" ;;
esac
