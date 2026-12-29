-- The first migration of a new ForgeDB project.
--
-- Migrations are applied in version order at startup, recorded in
-- `_forgedb_migrations`, and checksummed: editing a migration that has already
-- run is an error, not a silent divergence. Add a new file instead.
--
-- Delete this one before you write your own, or keep it and follow the shape.

CREATE TABLE notes (
    id       UUID PRIMARY KEY,
    owner    UUID NOT NULL,
    title    TEXT NOT NULL,
    body     TEXT,
    -- Not CURRENT_TIMESTAMP: SQLite writes `YYYY-MM-DD HH:MM:SS`, and ForgeDB
    -- stores timestamps fixed-width so that ordering and range filters are a
    -- text comparison. ForgeDB refuses to start on the wrong spelling rather
    -- than answer queries incorrectly. See docs/DECISIONS.md ADR-0022.
    created  TIMESTAMPTZ NOT NULL
             DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000+00:00','now'))
);

CREATE INDEX notes_by_owner ON notes (owner);

-- Row-level security is opt in, per table. Until a table is enabled here, any
-- caller can read and write it — which is why ForgeDB binds loopback.
--
-- These two statements say: this table is protected, and a signed-in caller
-- may act only on rows they own.

INSERT INTO _forgedb_rls (table_name) VALUES ('notes');

INSERT INTO _forgedb_policies
    (table_name, name, command, using_expression, check_expression)
VALUES
    ('notes', 'notes_are_private', 'all', 'owner = auth.uid()', 'owner = auth.uid()');
