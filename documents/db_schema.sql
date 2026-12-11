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

-- The base is a Git commit ID, or 'empty' for a branch with no common history.
CREATE TABLE change_set (
    base_key TEXT NOT NULL,
    head_oid TEXT NOT NULL CHECK (
        length(head_oid) IN (40, 64) AND head_oid NOT GLOB '*[^0-9a-f]*'
    ),
    commit_count INTEGER NOT NULL CHECK (commit_count >= 0),
    matching_origin_oid TEXT CHECK (
        length(matching_origin_oid) = length(head_oid)
        AND matching_origin_oid NOT GLOB '*[^0-9a-f]*'
    ),
    PRIMARY KEY (base_key, head_oid),
    CHECK (base_key = 'empty' OR (
        length(base_key) = length(head_oid) AND base_key NOT GLOB '*[^0-9a-f]*'
    ))
) STRICT, WITHOUT ROWID;

CREATE TABLE change_file (
    base_key TEXT NOT NULL,
    head_oid TEXT NOT NULL,
    path TEXT NOT NULL CHECK (length(path) > 0 AND substr(path, 1, 1) <> '/'),
    old_oid TEXT CHECK (
        length(old_oid) = length(head_oid) AND old_oid NOT GLOB '*[^0-9a-f]*'
    ),
    new_oid TEXT CHECK (
        length(new_oid) = length(head_oid) AND new_oid NOT GLOB '*[^0-9a-f]*'
    ),
    old_mode TEXT CHECK (old_mode IN ('100644', '100755', '120000', '160000')),
    new_mode TEXT CHECK (new_mode IN ('100644', '100755', '120000', '160000')),
    added_lines INTEGER CHECK (added_lines >= 0),
    deleted_lines INTEGER CHECK (deleted_lines >= 0),
    PRIMARY KEY (base_key, head_oid, path),
    FOREIGN KEY (base_key, head_oid) REFERENCES change_set (base_key, head_oid)
        ON DELETE CASCADE,
    CHECK ((old_oid IS NULL) = (old_mode IS NULL)),
    CHECK ((new_oid IS NULL) = (new_mode IS NULL)),
    CHECK (old_oid IS NOT new_oid OR old_mode IS NOT new_mode),
    CHECK ((added_lines IS NULL) = (deleted_lines IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TABLE inbox_entry (
    branch_ref TEXT NOT NULL CHECK (branch_ref GLOB 'refs/heads/?*'),
    head_oid TEXT NOT NULL,
    base_key TEXT NOT NULL,
    first_seen_at_ms INTEGER NOT NULL CHECK (first_seen_at_ms >= 0),
    review_state TEXT NOT NULL DEFAULT 'new' CHECK (review_state IN ('new', 'seen', 'ignored')),
    retired_at_ms INTEGER CHECK (retired_at_ms >= 0),
    retired_reason TEXT CHECK (retired_reason IN ('superseded', 'pruned')),
    PRIMARY KEY (branch_ref, head_oid),
    FOREIGN KEY (base_key, head_oid) REFERENCES change_set (base_key, head_oid),
    CHECK ((retired_at_ms IS NULL) = (retired_reason IS NULL))
) STRICT, WITHOUT ROWID;

CREATE UNIQUE INDEX inbox_one_current_head
    ON inbox_entry (branch_ref) WHERE retired_at_ms IS NULL;

CREATE INDEX inbox_by_change_set ON inbox_entry (base_key, head_oid);

-- Git's local branch proves the commit. This table records the diff used for
-- reconciliation and the time at which a push of this exact revision was confirmed.
CREATE TABLE owned_revision (
    branch_ref TEXT NOT NULL CHECK (branch_ref GLOB 'refs/heads/docs+/?*'),
    head_oid TEXT NOT NULL,
    base_key TEXT NOT NULL,
    push_confirmed_at_ms INTEGER CHECK (push_confirmed_at_ms >= 0),
    PRIMARY KEY (branch_ref, head_oid),
    FOREIGN KEY (base_key, head_oid) REFERENCES change_set (base_key, head_oid)
) STRICT, WITHOUT ROWID;

CREATE INDEX owned_by_change_set ON owned_revision (base_key, head_oid);

-- Git modes keep symlinks and gitlinks out of the document set. An absent
-- document is NULL. Mode-only changes with identical Markdown bytes are omitted.
CREATE VIEW changed_document AS
SELECT base_key, head_oid, path, old_blob_oid, new_blob_oid
FROM (
    SELECT base_key, head_oid, path,
           CASE WHEN old_mode IN ('100644', '100755') THEN old_oid END AS old_blob_oid,
           CASE WHEN new_mode IN ('100644', '100755') THEN new_oid END AS new_blob_oid
    FROM change_file
    WHERE substr(path, -3) = '.md'
)
WHERE old_blob_oid IS NOT new_blob_oid;

CREATE VIEW inbox_summary AS
SELECT entry.branch_ref, entry.head_oid, entry.base_key, entry.first_seen_at_ms,
       entry.review_state, entry.retired_at_ms, entry.retired_reason,
       CASE WHEN changes.matching_origin_oid IS NOT NULL THEN 'merged'
            ELSE entry.review_state END AS state,
       changes.matching_origin_oid, changes.commit_count,
       coalesce(totals.file_count, 0) AS file_count,
       coalesce(totals.known_added_lines, 0) AS known_added_lines,
       coalesce(totals.known_deleted_lines, 0) AS known_deleted_lines,
       coalesce(totals.unknown_line_count_files, 0) AS unknown_line_count_files
FROM inbox_entry AS entry
JOIN change_set AS changes USING (base_key, head_oid)
LEFT JOIN (
    SELECT base_key, head_oid, count(*) AS file_count,
           sum(added_lines) AS known_added_lines,
           sum(deleted_lines) AS known_deleted_lines,
           count(*) - count(added_lines) AS unknown_line_count_files
    FROM change_file
    GROUP BY base_key, head_oid
) AS totals USING (base_key, head_oid);

PRAGMA user_version = 1;

COMMIT;
