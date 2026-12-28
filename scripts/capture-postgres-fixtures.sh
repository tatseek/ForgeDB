#!/usr/bin/env bash
# Captures PostgreSQL's own JSON rendering for the types ForgeDB maps.
#
# The output is the reference that `crates/forgedb-sql/tests/postgres_parity.rs`
# compares against. Re-run it when the type mapping changes; the PostgreSQL
# version is recorded in the fixture so a claim can be traced to a build.
#
#   ./scripts/capture-postgres-fixtures.sh [image]
#
# Requires Docker. Writes nothing unless PostgreSQL starts and answers.
set -euo pipefail

IMAGE="${1:-postgres:17-alpine}"
CONTAINER="forgedb-fixture-capture"
OUT="$(dirname "$0")/../crates/forgedb-sql/tests/fixtures/postgres_types.json"

cleanup() { docker rm -f "$CONTAINER" >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

echo "starting $IMAGE ..."
docker run -d --name "$CONTAINER" -e POSTGRES_PASSWORD=fixture "$IMAGE" >/dev/null

for _ in $(seq 1 60); do
  if docker exec "$CONTAINER" pg_isready -U postgres >/dev/null 2>&1; then break; fi
  sleep 1
done
docker exec "$CONTAINER" pg_isready -U postgres >/dev/null

# The session timezone decides how timestamptz renders, so pin it.
docker exec "$CONTAINER" psql -U postgres -c "ALTER SYSTEM SET timezone TO 'UTC'" >/dev/null
docker exec "$CONTAINER" psql -U postgres -c "SELECT pg_reload_conf()" >/dev/null
VERSION=$(docker exec "$CONTAINER" psql -U postgres -At -c "SHOW server_version")
echo "postgres $VERSION ready"

# Every case renders through to_json(), which is what PostgREST returns to a
# client -- not ::text, which uses PostgreSQL's display format instead.
read -r -d '' SQL <<'SQL' || true
SELECT json_agg(t ORDER BY kind, input)::text FROM (
  SELECT 'uuid' AS kind, u AS input, to_json(u::uuid)::text AS output
    FROM unnest(ARRAY[
      '550e8400-e29b-41d4-a716-446655440000',
      '550E8400-E29B-41D4-A716-446655440000',
      '550e8400e29b41d4a716446655440000',
      '{550e8400-e29b-41d4-a716-446655440000}'
    ]) AS u
  UNION ALL
  SELECT 'boolean', b, to_json(b::boolean)::text
    FROM unnest(ARRAY['true','false','t','f','1','0']) AS b
  UNION ALL
  SELECT 'timestamptz', ts, to_json(ts::timestamptz)::text
    FROM unnest(ARRAY[
      '2026-12-28T17:24:09Z',
      '2026-12-28 17:24:09+00',
      '2026-12-28T12:24:09-05:00',
      '2026-12-28T22:54:09+05:30',
      '2026-12-28T23:30:00-01:00',
      '2026-01-01T00:30:00+01:00',
      '2026-12-28T17:24:09.123456Z',
      '2026-12-28T17:24:09.5Z'
    ]) AS ts
  UNION ALL
  SELECT 'date', d, to_json(d::date)::text
    FROM unnest(ARRAY['2026-12-28','2024-02-29','2000-02-29']) AS d
  UNION ALL
  SELECT 'bytea', x, to_json(x::bytea)::text
    FROM unnest(ARRAY['\xdeadbeef','\x','\x00ff']) AS x
  UNION ALL
  SELECT 'bigint', n, to_json(n::bigint)::text
    FROM unnest(ARRAY['42','-9223372036854775808','9223372036854775807']) AS n
  UNION ALL
  SELECT 'jsonb', j, to_json(j::jsonb)::text
    FROM unnest(ARRAY['{"b":[1,2],"a":"x"}','{"z":1,"aa":2,"b":3}']) AS j
  UNION ALL
  SELECT 'json', j, to_json(j::json)::text
    FROM unnest(ARRAY['{"b":[1,2],"a":"x"}']) AS j
  UNION ALL
  SELECT 'row_key_order', 'z,a,m', (SELECT to_json(r)::text FROM (SELECT 1 AS z, 2 AS a, 3 AS m) r)
) t
SQL

# Through a file, not a shell variable: the bytea cases contain backslashes.
RAW=$(mktemp)
docker exec "$CONTAINER" psql -U postgres -At -c "$SQL" > "$RAW"

mkdir -p "$(dirname "$OUT")"
python - "$OUT" "$VERSION" "$IMAGE" "$RAW" <<'PYEOF'
import json, sys

out, version, image, raw = sys.argv[1:5]
with open(raw, encoding="utf-8") as handle:
    cases = json.load(handle)
with open(out, "w", encoding="utf-8") as handle:
    json.dump(
        {
            "_comment": "Captured from a real PostgreSQL instance. Do not edit by hand.",
            "_command": f"./scripts/capture-postgres-fixtures.sh {image}",
            "postgres_version": version,
            "image": image,
            "cases": cases,
        },
        handle,
        indent=2,
    )
print(f"wrote {out} with {len(cases)} cases")
PYEOF
rm -f "$RAW"
