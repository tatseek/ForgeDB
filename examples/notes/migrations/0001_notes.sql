-- A shared notes service for several people.
--
-- The only thing that makes it multi-user rather than a free-for-all is the
-- policy at the bottom. Without it, every caller could read and write every
-- row: row-level security is opt in, per table.

CREATE TABLE notes (
    id        UUID PRIMARY KEY,
    owner     UUID NOT NULL,
    title     TEXT NOT NULL,
    body      TEXT,
    pinned    BOOLEAN NOT NULL DEFAULT 0,
    tags      JSONB,
    -- Not CURRENT_TIMESTAMP. ForgeDB stores timestamps fixed-width so that a
    -- text comparison is a chronological one, and refuses to start on a
    -- default that would write some other spelling. See docs/DECISIONS.md
    -- ADR-0022.
    created   TIMESTAMPTZ NOT NULL
              DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000+00:00','now'))
);

CREATE INDEX notes_by_owner ON notes (owner);
CREATE INDEX notes_by_created ON notes (created);

-- Turn row-level security on for this table...
INSERT INTO _forgedb_rls (table_name) VALUES ('notes');

-- ...and say what a caller may do. `using` decides which existing rows a
-- caller can see or target; `check` decides which rows a write may leave
-- behind, so neither reading nor writing someone else's note is possible.
INSERT INTO _forgedb_policies
    (table_name, name, command, using_expression, check_expression)
VALUES
    ('notes', 'owner_only', 'all', 'owner = auth.uid()', 'owner = auth.uid()');
