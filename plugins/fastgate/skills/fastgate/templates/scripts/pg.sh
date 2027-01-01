#!/bin/sh
# One PostgreSQL in Docker for tests, with a copy of its data for each test that asks for one.
# It needs Docker and an image of PostgreSQL 15 or newer.
#
#   start [setting...]          start the server. A setting is PostgreSQL's own: work_mem=64MB
#   migrate <folder> [schema]   run each .sql file of the folder, in the order of the names
#   schema <schema>             make the schema, for a tool of your own that fills it
#   seed [file...]              run these .sql files, then keep the data for the copies
#   ready                       does this server still answer?
#   copy                        make a new database with that data, or $FASTGATE_COPIES of them. Its
#                               login is `tests`, which owns the copy and may make no other database
#   drop                        end the copy that DATABASE_URL names
#   remove                      end the server. It may be gone already
#
# The service sets these:
#   DB_NAME        a name that nobody else uses, for the container
#   DATABASE_URL   postgres://<user>:<password>@127.0.0.1:<free port>/<database>. The user may do
#                  everything, such as make extensions and databases
# And these, if it wants:
#   PG_IMAGE       the image. Not an -alpine one: PostgreSQL needs more processor time there
#   PG_DATA_SIZE   a limit for the data alone, such as 4g. Normal: none. The data lies in memory, so
#                  the server's memory holds it in any case
#   PG_MEMORY      the server's memory, when fastgate gives no $FASTGATE_MEMORY
#   PG_COPY_CONNECTIONS    the most connections to one copy. Normal: as many as the server has
#   POSTGRES_INITDB_ARGS   such as --locale=C.UTF-8
set -eu
export LC_ALL=C
image=${PG_IMAGE:-postgres:19.0}
memory=${FASTGATE_MEMORY:-${PG_MEMORY:-1g}}

fail() { echo "pg.sh: $*" >&2; exit 1; }

# DATABASE_URL in parts. `remove` works without it.
DATABASE_URL=${DATABASE_URL:-}
login=${DATABASE_URL#*://}; login=${login%%@*}
user=${login%%:*} password=${login#*:}
port=${DATABASE_URL##*@*:}; port=${port%%/*}
database=${DATABASE_URL##*/}

# SQL from standard input, in the database that the first word names, as the second word or as the
# server's first user. PostgreSQL never lets go of what its first user owns, so that is not `$user`.
# The `psql` of this computer starts faster than one in the container. Debian's is a script that looks
# for the newest one first, so it is passed by.
first=pgsh
[ "$(command -v psql)" != /usr/bin/psql ] ||
  for own in /usr/lib/postgresql/??/bin; do [ ! -x "$own/psql" ] || PATH=$own:$PATH; done
sql() {
  if command -v psql > /dev/null; then
    PGPASSWORD=$password psql -XAtq -v ON_ERROR_STOP=1 -h 127.0.0.1 -p "$port" -U "${2:-$first}" -d "$1"
  else
    docker exec -i "$DB_NAME" psql -XAtq -v ON_ERROR_STOP=1 -U "${2:-$first}" -d "$1"
  fi
}

# Whether the container can use this computer's own network. Then nothing stands between a test and
# the server; Docker's proxy would carry each byte twice. Rootless Docker, Docker Desktop and Docker
# on another computer have a network of their own.
shares_network() {
  engine=$(docker info --format '{{.Name}} {{.SecurityOptions}}') || return 1
  case $engine in *rootless*) return 1 ;; "$(uname -n) "*) return 0 ;; *) return 1 ;; esac
}

# Waits until the server answers. While the image sets itself up, it does so on no address, only on a
# socket. After Linux ended one of its processes, it starts anew.
answers() {
  docker exec "$DB_NAME" sh -c \
    'n=0; until pg_isready -q -h 127.0.0.1; do n=$((n+1)); [ $n -lt 1200 ] || exit 1; sleep 0.05; done'
}

start() {
  count=$#
  for setting in "$@"; do set -- "$@" -c "$setting"; done
  shift "$count"
  if shares_network; then
    set -- --network host --env "PGPORT=$port" "$image" -c "port=$port" -c listen_addresses=127.0.0.1 "$@"
  else
    set -- --publish "127.0.0.1:$port:5432" "$image" "$@"
  fi
  # The data lies in memory and is thrown away, so nothing waits for a disk.
  # Without --rm, so that a server that died can still be asked why.
  POSTGRES_PASSWORD=$password docker run --detach --name "$DB_NAME" \
    --memory "$memory" --memory-swap "$memory" --shm-size 256m \
    --tmpfs "/data${PG_DATA_SIZE:+:size=$PG_DATA_SIZE}" --env PGDATA=/data/pg \
    --env "POSTGRES_USER=$first" --env POSTGRES_PASSWORD --env "POSTGRES_DB=$database" \
    --env POSTGRES_INITDB_ARGS "$@" \
    -c fsync=off -c synchronous_commit=off -c full_page_writes=off > /dev/null
  answers || fail "the server did not start: $(docker logs --tail 20 "$DB_NAME" 2>&1)"
  # The three settings are ones that tests change, and that PostgreSQL keeps for superusers.
  sql postgres <<SQL
create role "$user" superuser login password '$password';
create role tests login password '$password';
grant set on parameter session_replication_role, deadlock_timeout, track_functions to tests;
create table killed (seen int);
insert into killed values (0);
create table full_data (seen int);
insert into full_data values (0);
SQL
  # It stops by itself after half an hour or more in which nobody used it, for a project that is gone.
  docker exec --detach "$DB_NAME" sh -c 'last=; while sleep 1800; do
    now=$(psql -XAtU "$POSTGRES_USER" -d postgres -c "select pg_snapshot_xmax(pg_current_snapshot()),
      case when count(*) > 1 then now() end from pg_stat_activity where client_addr is not null or datname is not null")
    [ "$now" != "$last" ] || kill -INT 1; last=$now; done'
}

schema() {
  case ${1:-} in ''|*[!A-Za-z0-9_]*) fail "\`${1:-}\` is no plain name for a schema" ;; esac
  echo "create schema if not exists \"$1\";" | sql "$database" "$user"
}

migrate() {
  folder=${1:?a folder}
  [ -z "${2:-}" ] || schema "$2"
  for file in "$folder"/*.sql; do
    [ -f "$file" ] || fail "no .sql file in $folder"
    case $file in *.down.sql) continue ;; esac
    { [ -z "${2:-}" ] || echo "set search_path to \"$2\";"; cat "$file"; } | sql "$database" "$user" || fail "$file failed"
  done
}

seed() {
  for file in "$@"; do sql "$database" "$user" < "$file" || fail "$file failed"; done
  # Everything passes to the login of the copies, but for two kinds that only a superuser may own.
  sql "$database" <<SQL
do \$\$ declare own text; begin
  for own in
    select format('event trigger %I', evtname) from pg_event_trigger where evtowner = '"$user"'::regrole
    union all
    select format('foreign data wrapper %I', fdwname) from pg_foreign_data_wrapper where fdwowner = '"$user"'::regrole
  loop execute format('alter %s owner to $first', own); end loop;
end \$\$;
reassign owned by "$user" to tests;
SQL
  echo "create database start_data template \"$database\" strategy file_copy allow_connections false;" | sql postgres
}

copy() {
  count=${FASTGATE_COPIES:-1}
  names=$(od -An -v -tx1 -N $((16 * count)) /dev/urandom | tr -cd 0-9a-f | fold -w 32)
  n=0
  for name in $names; do
    n=$((n + 1)) file=$FASTGATE_ENV
    # Several copies in one call: one file for each.
    [ -z "${FASTGATE_COPIES:-}" ] || file=$FASTGATE_ENV.$n
    echo "DATABASE_URL=postgres://tests:$password@127.0.0.1:$port/copy_$name" >> "$file"
  done
  # Named first, so that `drop` can end a copy whose making was killed.
  for name in $names; do
    echo "create database copy_$name template start_data strategy file_copy
      owner tests connection limit ${PG_COPY_CONNECTIONS:--1};"
  done | sql postgres
}

# Linux can end one process of the server for memory, and the server goes on. Then the test that ran
# is red for no fault of its own, and this says why, once. fastgate knows these words.
kill_told="update killed set seen = now.n from (select coalesce(substring(
  pg_read_file('/sys/fs/cgroup/memory.events', 0, 4096, true) from 'oom_kill (\d+)')::int, 0) as n) now
  where seen < now.n returning 'pg.sh: the server was killed for memory';"

drop() {
  case $database in copy_*) ;; *) fail "DATABASE_URL names no copy: $database" ;; esac
  end_copy || { answers && end_copy; } || { gone && killed; }
}

# A transaction that the test prepared and left would keep its database.
end_copy() {
  sql postgres <<SQL
select from pg_stat_activity where query like 'create database $database %' and pg_terminate_backend(pid, 5000);
select count(*) > 0 as prepared from pg_prepared_xacts where database = '$database' \gset
\if :prepared
\c "$database"
select format('rollback prepared %L', gid) from pg_prepared_xacts where database = current_database() \gexec
\c postgres
\endif
drop database if exists "$database" with (force);
$kill_told
SQL
}

ready() { docker exec "$DB_NAME" pg_isready -q -h 127.0.0.1; }

remove() {
  found=$(docker ps --all --quiet --filter "name=^/$DB_NAME\$")
  [ -z "$found" ] || docker rm --force --volumes "$found" > /dev/null
}

# A server that is gone took its copies along.
gone() { there=$(docker ps --quiet --filter "name=^/$DB_NAME\$") && [ -z "$there" ]; }

# Says it when the server has no memory left, or had none. A kill that was told already is not told
# again, and a server that stopped by itself was not killed.
killed() {
  case $(docker inspect --format '{{.State.Running}} {{.State.ExitCode}} {{.State.OOMKilled}}' "$DB_NAME" 2> /dev/null) in
    true*) answers && echo "$kill_told" | sql postgres ;;
    'false 0 '*) ;;
    false*true) echo "pg.sh: the server was killed for memory" ;;
  esac
}

# Says it when the data folder has no space left, or had none. A fill that was told already is not
# told again, and a server that stopped by itself was not stopped for space.
full() {
  n=$(docker logs "$DB_NAME" 2>&1 | sed -n '/No space left on device/p' | sed -n '$=')
  n=${n:-0}
  say="pg.sh: the data folder /data${PG_DATA_SIZE:+ ($PG_DATA_SIZE)} is full; leave out PG_DATA_SIZE, so that only the server's memory limits it, or lower at-once"
  case $(docker inspect --format '{{.State.Running}} {{.State.ExitCode}}' "$DB_NAME" 2> /dev/null) in
    true*)
      left=$(docker exec "$DB_NAME" sh -c 'set -- $(df -Pk /data | sed -n 2p); printf %s "${4:-1}"' 2> /dev/null || echo 1)
      if [ "${left:-1}" -eq 0 ]; then
        echo "$say"
        [ "$n" -eq 0 ] || echo "update full_data set seen = $n where seen < $n;" | sql postgres > /dev/null 2>&1 || true
      elif [ "$n" -gt 0 ]; then
        answers && {
          hit=$(echo "update full_data set seen = $n where seen < $n returning 1;" | sql postgres 2> /dev/null) || hit=1
          [ -z "$hit" ] || echo "$say"
        }
      fi
      ;;
    'false 0') ;;
    false*) [ "$n" -eq 0 ] || echo "$say" ;;
  esac
}

# A command that failed says so too when that is why.
trap 'code=$?; if [ "$code" != 0 ]; then killed >&2 || true; full >&2 || true; fi; exit "$code"' EXIT

# Each word stands here by its name, so that fastgate can see what this script starts.
word=${1:-}; [ $# = 0 ] || shift
case $word in
  start) start "$@" ;;
  schema) schema "$@" ;;
  migrate) migrate "$@" ;;
  seed) seed "$@" ;;
  ready) ready ;;
  copy) copy ;;
  drop) drop ;;
  remove) remove ;;
  *) fail "unknown word \`$word\`" ;;
esac
