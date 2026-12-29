#!/usr/bin/env bash
# Starts a disposable PostgreSQL for the migration tests, and prints the
# connection string to export.
#
#   eval "$(scripts/postgres-test.sh)"
#   cargo test -p forgedb-migrate
#   scripts/postgres-test.sh stop
#
# The container holds nothing worth keeping: it is created empty, each test
# makes its own database inside it, and `stop` removes it.
set -euo pipefail

NAME=forgedb-migrate-test
PORT=${FORGEDB_TEST_POSTGRES_PORT:-55433}
IMAGE=postgres:17-alpine
PASSWORD=forgedb-test

if [ "${1:-start}" = "stop" ]; then
    docker rm -f "$NAME" >/dev/null 2>&1 || true
    echo "unset FORGEDB_TEST_POSTGRES_URL"
    exit 0
fi

if ! docker inspect "$NAME" >/dev/null 2>&1; then
    docker run -d --name "$NAME" \
        -e POSTGRES_PASSWORD="$PASSWORD" \
        -p "$PORT:5432" \
        "$IMAGE" >/dev/null
elif [ "$(docker inspect -f '{{.State.Running}}' "$NAME")" != "true" ]; then
    docker start "$NAME" >/dev/null
fi

# Wait for the server rather than guessing at a sleep.
for _ in $(seq 1 60); do
    if docker exec "$NAME" pg_isready -U postgres >/dev/null 2>&1; then
        echo "export FORGEDB_TEST_POSTGRES_URL=postgres://postgres:$PASSWORD@127.0.0.1:$PORT/postgres"
        exit 0
    fi
    sleep 1
done

echo "# $NAME did not become ready; try: docker logs $NAME" >&2
exit 1
