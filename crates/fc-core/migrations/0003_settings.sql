-- App-level settings (contract v3), migration 0003.
-- Global key/value store; boolean values are stored as the strings
-- 'true'/'false'. An empty table is valid: readers fall back to
-- AppSettings::default() (ast_index=false, auto_refresh=true).

CREATE TABLE IF NOT EXISTS app_settings (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TEXT NOT NULL DEFAULT (datetime('now'))
);
