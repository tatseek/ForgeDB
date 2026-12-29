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
#
# The server is given a self-signed certificate so the TLS tests have something
# real to verify against. It still accepts cleartext connections, so the other
# tests are unaffected; the certificate is written to the repository root as
# `.postgres-test-ca.pem` and named by FORGEDB_TEST_POSTGRES_TLS_ROOT.
set -euo pipefail

NAME=forgedb-migrate-test
PORT=${FORGEDB_TEST_POSTGRES_PORT:-55433}
IMAGE=postgres:17-alpine
PASSWORD=forgedb-test
ROOT_DIR=$(cd "$(dirname "$0")/.." && pwd)
CA_FILE="$ROOT_DIR/.postgres-test-ca.pem"

if [ "${1:-start}" = "stop" ]; then
    docker rm -f "$NAME" >/dev/null 2>&1 || true
    rm -f "$CA_FILE"
    echo "unset FORGEDB_TEST_POSTGRES_URL FORGEDB_TEST_POSTGRES_TLS_ROOT"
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
wait_ready() {
    for _ in $(seq 1 60); do
        if docker exec "$NAME" pg_isready -U postgres >/dev/null 2>&1; then
            return 0
        fi
        sleep 1
    done
    return 1
}

if ! wait_ready; then
    echo "# $NAME did not become ready; try: docker logs $NAME" >&2
    exit 1
fi

# Give the server a certificate, once. `localhost` is the name the TLS tests
# connect to, so that is what the certificate has to be valid for. It is
# generated here rather than in the container, which has no openssl.
# MSYS_NO_PATHCONV keeps Git Bash on Windows from rewriting a path meant for
# the inside of the container. It is an unused variable everywhere else.
#
# Give the server a certificate, once: a small certificate authority, and a
# server certificate signed by it. Two levels rather than one self-signed
# certificate, because that is what a real private CA looks like and because an
# end-entity certificate has to carry `serverAuth` and not be a CA itself —
# rustls refuses one that confuses the two, as it should.
if ! MSYS_NO_PATHCONV=1 docker exec "$NAME" \
    test -f /var/lib/postgresql/server.crt 2>/dev/null; then
    TMP=$(mktemp -d)
    trap 'rm -rf "$TMP"' EXIT

    # MSYS2_ARG_CONV_EXCL stops Git Bash on Windows from rewriting the
    # `/CN=...` subject into a filesystem path.
    export MSYS2_ARG_CONV_EXCL="/CN="

    openssl req -x509 -newkey rsa:2048 -nodes -days 365 \
        -subj "/CN=ForgeDB test CA" \
        -addext "basicConstraints=critical,CA:TRUE" \
        -keyout "$TMP/ca.key" -out "$TMP/ca.crt" >&2

    openssl req -new -newkey rsa:2048 -nodes \
        -subj "/CN=localhost" \
        -keyout "$TMP/server.key" -out "$TMP/server.csr" >&2

    cat > "$TMP/server.ext" <<EXT
subjectAltName = DNS:localhost, IP:127.0.0.1
extendedKeyUsage = serverAuth
basicConstraints = critical, CA:FALSE
EXT

    openssl x509 -req -in "$TMP/server.csr" -days 365 \
        -CA "$TMP/ca.crt" -CAkey "$TMP/ca.key" -CAcreateserial \
        -extfile "$TMP/server.ext" \
        -out "$TMP/server.crt" >&2

    docker cp "$TMP/server.crt" "$NAME:/var/lib/postgresql/server.crt" >/dev/null
    docker cp "$TMP/server.key" "$NAME:/var/lib/postgresql/server.key" >/dev/null
    cp "$TMP/ca.crt" "$CA_FILE"

    # PostgreSQL refuses to start with a key any other user can read.
    docker exec -u root "$NAME" sh -c '
        chown postgres:postgres /var/lib/postgresql/server.key /var/lib/postgresql/server.crt
        chmod 600 /var/lib/postgresql/server.key
        chmod 644 /var/lib/postgresql/server.crt
    ' >&2

    docker exec -u postgres "$NAME" psql -U postgres -q \
        -c "ALTER SYSTEM SET ssl = on" \
        -c "ALTER SYSTEM SET ssl_cert_file = '/var/lib/postgresql/server.crt'" \
        -c "ALTER SYSTEM SET ssl_key_file = '/var/lib/postgresql/server.key'" >&2
    docker restart "$NAME" >/dev/null
    if ! wait_ready; then
        echo "# $NAME did not come back after enabling TLS; try: docker logs $NAME" >&2
        exit 1
    fi
fi

# `$CA_FILE` holds the authority's certificate, written above. It is what the
# tests verify the server against; nothing here turns verification off.
if [ ! -f "$CA_FILE" ]; then
    echo "# $CA_FILE is missing; run: $0 stop && $0" >&2
    exit 1
fi

echo "export FORGEDB_TEST_POSTGRES_URL=postgres://postgres:$PASSWORD@127.0.0.1:$PORT/postgres"
echo "export FORGEDB_TEST_POSTGRES_TLS_URL=postgres://postgres:$PASSWORD@localhost:$PORT/postgres"
echo "export FORGEDB_TEST_POSTGRES_TLS_ROOT=$CA_FILE"
exit 0
