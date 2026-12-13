-- docs+ Phase 1, migration 2 (user_version 1 -> 2): the star table (OPEN_DECISIONS #18).
-- Runs after db_schema.sql, for both new databases and existing ones at user_version = 1.
-- Never edit db_schema.sql to add tables: a database already at user_version = 1 would not get them.

BEGIN IMMEDIATE;

-- Stars the user put on documents. Only the user's own stars are kept, so there is no user column.
-- Unlike the rest of the state, stars cannot be rebuilt from Git (SPEC principle 5's exception).
-- IF NOT EXISTS: two docs+ processes may both read user_version = 1 and run this one after the other.
CREATE TABLE IF NOT EXISTS star (
    path TEXT PRIMARY KEY CHECK (length(path) > 0),
    starred_at_ms INTEGER NOT NULL CHECK (starred_at_ms >= 0)
) STRICT;

PRAGMA user_version = 2;

COMMIT;
