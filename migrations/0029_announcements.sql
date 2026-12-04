-- Plan 097: what the owner was already told about the project itself, each
-- once: release notes (`release-notes/<version>`) and developer notices
-- (`notice/<id>`).
CREATE TABLE announcements (
    id TEXT PRIMARY KEY NOT NULL,
    announced_at_ms INTEGER NOT NULL
);
