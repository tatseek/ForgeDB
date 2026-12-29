-- The schema the load generator measures against.
--
-- Two tables on purpose: `items` is reachable by anyone, `notes` is behind a
-- row-level security policy, so the difference between the two cases is the
-- cost of authenticating a caller and filtering by policy.

CREATE TABLE items (
    id   INTEGER PRIMARY KEY,
    body TEXT
);

CREATE TABLE notes (
    id    INTEGER PRIMARY KEY,
    owner UUID NOT NULL,
    body  TEXT
);

CREATE INDEX notes_by_owner ON notes (owner);

INSERT INTO _forgedb_rls (table_name) VALUES ('notes');
INSERT INTO _forgedb_policies (table_name, name, command, using_expression, check_expression)
VALUES ('notes', 'own', 'all', 'owner = auth.uid()', 'owner = auth.uid()');
