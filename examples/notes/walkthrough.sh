#!/usr/bin/env bash
# A complete tour of what ForgeDB does, against a real server.
#
#   ./walkthrough.sh
#
# Starts a server in this directory, runs every step below against it, and
# stops it again. Needs `curl`, and `forgedb` either on PATH or built in this
# repository (cargo build --release).
#
# Every step prints the request and the server's answer, so the output is the
# documentation. Steps that are *supposed* to fail are marked, because the
# refusals are the point: a backend that cannot say no is not multi-user.
set -uo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
BASE=http://127.0.0.1:8099
FORGEDB=${FORGEDB:-}

if [ -z "$FORGEDB" ]; then
    for candidate in \
        "$(command -v forgedb || true)" \
        "$HERE/../../target/release/forgedb" \
        "$HERE/../../target/release/forgedb.exe" \
        "$HERE/../../target/debug/forgedb" \
        "$HERE/../../target/debug/forgedb.exe"
    do
        if [ -n "$candidate" ] && [ -x "$candidate" ]; then FORGEDB=$candidate; break; fi
    done
fi
if [ -z "$FORGEDB" ]; then
    echo "forgedb not found. Build it with: cargo build --release" >&2
    exit 1
fi

cd "$HERE"
rm -f notes.db notes.db-wal notes.db-shm

# Secrets come from the environment, never from the config file. Generated per
# run so the example never ships a key anybody could use.
export FORGEDB_JWT_SECRET=${FORGEDB_JWT_SECRET:-$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')}
export FORGEDB_SERVICE_ROLE_KEY=${FORGEDB_SERVICE_ROLE_KEY:-$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')}

step()  { printf '\n\033[1m── %s\033[0m\n' "$*"; }
note()  { printf '   %s\n' "$*"; }
show()  { printf '   $ %s\n' "$*"; }

# Runs curl, printing the status and body.
call() {
    local method=$1 path=$2 body=${3:-} token=${4:-}
    local args=(-s -w '\n%{http_code}' -X "$method" "$BASE$path")
    [ -n "$token" ] && args+=(-H "Authorization: Bearer $token")
    [ -n "$body" ] && args+=(-H 'Content-Type: application/json' --data "$body")
    local out status payload
    out=$(curl "${args[@]}")
    status=${out##*$'\n'}
    payload=${out%$'\n'*}
    printf '   → %s  %s\n' "$status" "$payload"
    LAST_STATUS=$status
    LAST_BODY=$payload
}

field() { printf '%s' "$1" | sed -n "s/.*\"$2\":\"\([^\"]*\)\".*/\1/p"; }

"$FORGEDB" start > walkthrough.log 2>&1 &
SERVER=$!
trap 'kill $SERVER 2>/dev/null; wait $SERVER 2>/dev/null' EXIT

for _ in $(seq 1 100); do
    curl -sf "$BASE/health" >/dev/null 2>&1 && break
    sleep 0.1
done
if ! curl -sf "$BASE/health" >/dev/null 2>&1; then
    echo "the server never came up; see walkthrough.log" >&2
    tail -20 walkthrough.log >&2
    exit 1
fi

step "1. Health"
note "The one endpoint that needs no credentials."
call GET /health

step "2. Two people sign up"
note "Passwords are hashed with Argon2id. The response carries a short-lived"
note "access token and a refresh token that is single use."
call POST /auth/v1/signup '{"email":"ada@example.com","password":"correct horse battery staple"}'
ADA_TOKEN=$(field "$LAST_BODY" access_token)
ADA_REFRESH=$(field "$LAST_BODY" refresh_token)
ADA_ID=$(printf '%s' "$LAST_BODY" | sed -n 's/.*"user":{"id":"\([^"]*\)".*/\1/p')

call POST /auth/v1/signup '{"email":"grace@example.com","password":"a quite different passphrase"}'
GRACE_TOKEN=$(field "$LAST_BODY" access_token)
GRACE_ID=$(printf '%s' "$LAST_BODY" | sed -n 's/.*"user":{"id":"\([^"]*\)".*/\1/p')

step "3. Ada writes a note"
note "The policy's WITH CHECK clause requires owner = auth.uid(), so she can"
note "only create rows she will own."
call POST "/rest/v1/notes" \
    "{\"id\":\"11111111-1111-4111-8111-111111111111\",\"owner\":\"$ADA_ID\",\"title\":\"Analytical Engine\",\"body\":\"Note G.\",\"pinned\":true,\"tags\":[\"maths\",\"engines\"]}" \
    "$ADA_TOKEN"

step "4. Ada tries to write a note owned by Grace   (MUST FAIL)"
note "This is the WITH CHECK clause refusing. Without it, 'owner' would be"
note "just another column a client could set to anything."
call POST "/rest/v1/notes" \
    "{\"id\":\"22222222-2222-4222-8222-222222222222\",\"owner\":\"$GRACE_ID\",\"title\":\"forged\"}" \
    "$ADA_TOKEN"
[ "$LAST_STATUS" = "403" ] || { echo "EXPECTED 403, got $LAST_STATUS" >&2; exit 1; }

step "5. Grace writes her own"
call POST "/rest/v1/notes" \
    "{\"id\":\"33333333-3333-4333-8333-333333333333\",\"owner\":\"$GRACE_ID\",\"title\":\"COBOL\",\"tags\":[\"compilers\"]}" \
    "$GRACE_TOKEN"

step "6. Each of them lists notes"
note "Same request, same table, different answers. The policy is ANDed into"
note "the query, so a caller sees nothing they do not own — not an error,"
note "simply nothing."
show "GET /rest/v1/notes?select=title,pinned"
printf '   Ada:   '; call GET "/rest/v1/notes?select=title,pinned&order=created.asc" "" "$ADA_TOKEN"
printf '   Grace: '; call GET "/rest/v1/notes?select=title,pinned&order=created.asc" "" "$GRACE_TOKEN"

step "7. Anonymous asks for the same thing   (MUST FAIL)"
call GET "/rest/v1/notes" ""
[ "$LAST_STATUS" = "403" ] || { echo "EXPECTED 403, got $LAST_STATUS" >&2; exit 1; }

step "8. Filtering and ordering"
note "A PostgREST-shaped grammar. Every value is bound as a SQL parameter;"
note "nothing is ever spliced into the statement as text."
show "GET /rest/v1/notes?title=like.*Engine*&pinned=is.true"
call GET "/rest/v1/notes?select=title&title=like.*Engine*&pinned=is.true" "" "$ADA_TOKEN"

step "9. Composing filters, and the line a group cannot cross"
note "and=, or= and not. build conditions beyond a flat AND. The caller's"
note "group is bracketed before the policy is ANDed onto it, so a disjunction"
note "widens the search within Ada's own rows and never past them."
show "GET /rest/v1/notes?or=(pinned.is.true,title.like.*COBOL*)"
call GET "/rest/v1/notes?select=title&or=(pinned.is.true,title.like.*COBOL*)" "" "$ADA_TOKEN"
case "$LAST_BODY" in
    *"Analytical Engine"*) ;;
    *) echo "EXPECTED Ada's pinned note in the union, got $LAST_BODY" >&2; exit 1 ;;
esac
case "$LAST_BODY" in
    *COBOL*) echo "EXPECTED the or-group not to reach Grace's row, got $LAST_BODY" >&2; exit 1 ;;
esac

step "10. A filter operand of the wrong type   (MUST FAIL)"
note "SQLite would happily compare a string to a number. ForgeDB checks the"
note "operand against the column's declared type first."
call GET "/rest/v1/notes?pinned=eq.banana" "" "$ADA_TOKEN"
[ "$LAST_STATUS" = "400" ] || { echo "EXPECTED 400, got $LAST_STATUS" >&2; exit 1; }

step "11. Updating, and trying to update someone else's"
call PATCH "/rest/v1/notes?id=eq.11111111-1111-4111-8111-111111111111" \
    '{"body":"Note G, revised."}' "$ADA_TOKEN"
note "Grace targets Ada's note. The policy makes it match no rows: 204, and"
note "nothing changed. Telling her it exists would itself leak something."
call PATCH "/rest/v1/notes?id=eq.11111111-1111-4111-8111-111111111111" \
    '{"body":"not yours"}' "$GRACE_TOKEN"
printf '   Ada re-reads: '; call GET \
    "/rest/v1/notes?select=body&id=eq.11111111-1111-4111-8111-111111111111" "" "$ADA_TOKEN"

step "12. An unfiltered DELETE   (MUST FAIL)"
note "A missing WHERE clause is the difference between deleting a row and"
note "emptying a table, so ForgeDB requires a filter."
call DELETE "/rest/v1/notes" "" "$ADA_TOKEN"
[ "$LAST_STATUS" = "400" ] || { echo "EXPECTED 400, got $LAST_STATUS" >&2; exit 1; }

step "13. Refreshing a session"
note "Refresh tokens rotate: using one returns a new pair and retires the old."
call POST "/auth/v1/token?grant_type=refresh_token" "{\"refresh_token\":\"$ADA_REFRESH\"}"
ADA_TOKEN=$(field "$LAST_BODY" access_token)

step "14. Replaying the spent refresh token   (MUST FAIL)"
note "A token presented twice means one of the two holders is a thief, and"
note "the server cannot tell which. It revokes the whole family."
call POST "/auth/v1/token?grant_type=refresh_token" "{\"refresh_token\":\"$ADA_REFRESH\"}"
[ "$LAST_STATUS" = "401" ] || { echo "EXPECTED 401, got $LAST_STATUS" >&2; exit 1; }

step "15. The service role bypasses policy"
note "A separate opaque key, not a claim inside a JWT. It is for an operator's"
note "own tooling and must never reach a browser or a mobile app."
call GET "/rest/v1/notes?select=title,owner&order=created.asc" "" ""
printf '   with apikey: '
curl -s -w '\n%{http_code}' -H "apikey: $FORGEDB_SERVICE_ROLE_KEY" \
    "$BASE/rest/v1/notes?select=title&order=created.asc" | tr '\n' ' '
printf '\n'

step "16. A browser on another origin"
note "forgedb.toml lists http://localhost:5173, so a page served there may read"
note "responses. The preflight a browser sends first is answered:"
printf '   preflight: '
curl -s -o /dev/null -D - -X OPTIONS \
    -H "Origin: http://localhost:5173" \
    -H "Access-Control-Request-Method: POST" \
    "$BASE/rest/v1/notes" | tr -d '\r' \
    | grep -i '^access-control-allow-origin' | sed 's/^/   /' || true
ALLOWED=$(curl -s -o /dev/null -D - -X OPTIONS \
    -H "Origin: http://localhost:5173" -H "Access-Control-Request-Method: POST" \
    "$BASE/rest/v1/notes" | tr -d '\r' | grep -ci '^access-control-allow-origin' || true)
[ "$ALLOWED" = "1" ] || { echo "EXPECTED the listed origin to be allowed" >&2; exit 1; }

note "Any other origin gets nothing — no reflection, and no wildcard subdomains:"
DENIED=$(curl -s -o /dev/null -D - -X OPTIONS \
    -H "Origin: https://not-listed.example" -H "Access-Control-Request-Method: POST" \
    "$BASE/rest/v1/notes" | tr -d '\r' | grep -ci '^access-control-allow-origin' || true)
[ "$DENIED" = "0" ] || { echo "EXPECTED an unlisted origin to be refused" >&2; exit 1; }
note "   https://not-listed.example: no access-control-allow-origin header"

note "And being listed grants nothing: without a token the policy still refuses."
call GET "/rest/v1/notes" "" ""
[ "$LAST_STATUS" = "403" ] || { echo "EXPECTED 403, got $LAST_STATUS" >&2; exit 1; }

step "17. What the operator sees"
show "forgedb status"
"$FORGEDB" status | sed 's/^/   /'
show "forgedb inspect --counts"
"$FORGEDB" inspect --counts | sed 's/^/   /'

step "Done"
note "The database is examples/notes/notes.db. Try:"
note "    forgedb migrate postgres --dry-run"
note "    forgedb reset"
note "The server stops when this script exits."
