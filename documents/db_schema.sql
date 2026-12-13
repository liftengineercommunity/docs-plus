-- docs+ Phase 1. Run for a new database (user_version = 0) with SQLite 3.37+.
-- Every connection must enable foreign_keys and configure its own busy timeout.
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;

BEGIN IMMEDIATE;

CREATE TABLE fetch_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    finished_at_ms INTEGER NOT NULL CHECK (finished_at_ms >= 0),
    outcome TEXT NOT NULL CHECK (outcome IN ('ok', 'failed')),
    error_code TEXT,
    last_success_at_ms INTEGER CHECK (last_success_at_ms >= 0),
    last_origin_head_oid TEXT CHECK (
        length(last_origin_head_oid) IN (40, 64)
        AND last_origin_head_oid NOT GLOB '*[^0-9a-f]*'
    ),
    CHECK ((last_success_at_ms IS NULL) = (last_origin_head_oid IS NULL)),
    CHECK (
        (outcome = 'ok' AND error_code IS NULL AND last_success_at_ms IS NOT NULL
            AND finished_at_ms = last_success_at_ms)
        OR (outcome = 'failed' AND error_code IS NOT NULL AND length(error_code) > 0)
    )
) STRICT;

-- The inbox (change_set, change_file, inbox_entry, owned_revision and their
-- views) was dropped: fetch results are reported on the spot by `status`, and
-- each branch's stage is derived from Git on every call (OPEN_DECISIONS #21).
-- The star table is added by db_migration_2.sql (OPEN_DECISIONS #18).
-- Do not add tables here: later tables go to their own migration files.

PRAGMA user_version = 1;

COMMIT;
