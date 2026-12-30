CREATE TABLE accounts (
    uid TEXT NOT NULL,
    platform TEXT NOT NULL,
    name TEXT NOT NULL,
    avatar TEXT NOT NULL,
    csrf TEXT NOT NULL,
    cookies TEXT NOT NULL,
    created_at TEXT NOT NULL,
    credentials_encrypted INTEGER NOT NULL,
    PRIMARY KEY (uid, platform)
);

CREATE TABLE bilibili_user_profiles (
    user_id TEXT PRIMARY KEY NOT NULL,
    user_name TEXT NOT NULL,
    user_avatar TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE videos (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    file TEXT NOT NULL,
    external_path TEXT NOT NULL DEFAULT '',
    cover TEXT NOT NULL DEFAULT '',
    note TEXT NOT NULL DEFAULT '',
    duration REAL NOT NULL,
    size INTEGER NOT NULL,
    status INTEGER NOT NULL,
    bvid TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX idx_videos_created_at ON videos(created_at);
CREATE UNIQUE INDEX videos_external_path ON videos(external_path) WHERE external_path <> '';
CREATE UNIQUE INDEX videos_external_key ON videos(file) WHERE external_path <> '';

CREATE TABLE projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    timeline TEXT NOT NULL,
    status INTEGER NOT NULL,
    bvid TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE uploads (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source TEXT NOT NULL,
    source_id INTEGER NOT NULL,
    file TEXT NOT NULL,
    uid TEXT NOT NULL,
    cover TEXT NOT NULL,
    cover43 TEXT NOT NULL,
    cover_project TEXT NOT NULL,
    profile TEXT NOT NULL,
    status TEXT NOT NULL,
    message TEXT NOT NULL,
    bvid TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX uploads_source ON uploads(source, source_id, file, uid);
CREATE INDEX uploads_updated_at ON uploads(updated_at);

CREATE TABLE tasks (
    id TEXT PRIMARY KEY NOT NULL,
    type TEXT NOT NULL,
    status TEXT NOT NULL,
    message TEXT NOT NULL,
    metadata TEXT NOT NULL,
    created_at TEXT NOT NULL
);
