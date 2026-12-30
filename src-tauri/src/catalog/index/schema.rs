pub const SCHEMA_VERSION: i64 = 2;

pub const PRAGMAS: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;
PRAGMA cache_size = -65536;
PRAGMA busy_timeout = 5000;
";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS roots (
  root_id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  name TEXT NOT NULL,
  mount_path TEXT NOT NULL,
  network INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS dirs (
  dir_id INTEGER PRIMARY KEY,
  root_id TEXT NOT NULL,
  rel_path TEXT NOT NULL,
  parent_id INTEGER,
  photo_count INTEGER NOT NULL DEFAULT 0,
  edited_count INTEGER NOT NULL DEFAULT 0,
  listed_key TEXT,
  touched INTEGER NOT NULL DEFAULT 0,
  last_seen INTEGER,
  UNIQUE (root_id, rel_path)
);
CREATE INDEX IF NOT EXISTS dirs_parent ON dirs (parent_id);

CREATE TABLE IF NOT EXISTS files (
  file_id INTEGER PRIMARY KEY,
  dir_id INTEGER NOT NULL,
  name TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime INTEGER NOT NULL,
  kind TEXT NOT NULL,
  owner_file INTEGER,
  cloud INTEGER NOT NULL DEFAULT 0,
  fp TEXT,
  fp_weak INTEGER NOT NULL DEFAULT 0,
  exif TEXT,
  exif_state INTEGER NOT NULL DEFAULT 0,
  UNIQUE (dir_id, name)
);
CREATE INDEX IF NOT EXISTS files_fp ON files (fp);
CREATE INDEX IF NOT EXISTS files_owner ON files (owner_file);
CREATE INDEX IF NOT EXISTS files_unread ON files (dir_id) WHERE exif_state = 0 OR fp IS NULL;

CREATE TABLE IF NOT EXISTS images (
  rowid INTEGER PRIMARY KEY,
  file_id INTEGER NOT NULL,
  copy_tag TEXT NOT NULL DEFAULT '',
  capture_key TEXT,
  kind TEXT NOT NULL,
  is_raw INTEGER NOT NULL DEFAULT 0,
  ext TEXT NOT NULL DEFAULT '',
  capture_time TEXT,
  make TEXT,
  model TEXT,
  lens TEXT,
  lens_text TEXT,
  focal REAL,
  aperture REAL,
  shutter REAL,
  iso INTEGER,
  width INTEGER,
  height INTEGER,
  rating INTEGER NOT NULL DEFAULT 0,
  flag TEXT,
  label TEXT,
  title TEXT,
  caption TEXT,
  keywords TEXT,
  from_ai TEXT,
  edited INTEGER NOT NULL DEFAULT 0,
  ai_adjustments TEXT,
  pending INTEGER NOT NULL DEFAULT 0,
  duration REAL,
  fps REAL,
  codec TEXT,
  bit_depth INTEGER,
  log_profile TEXT,
  audio_channels INTEGER,
  city TEXT,
  country TEXT,
  added_at INTEGER NOT NULL,
  edited_at TEXT,
  sidecar_size INTEGER,
  sidecar_mtime INTEGER,
  thumb_key TEXT,
  UNIQUE (file_id, copy_tag)
);
CREATE INDEX IF NOT EXISTS images_capture ON images (capture_time);
CREATE INDEX IF NOT EXISTS images_rating ON images (rating);
CREATE INDEX IF NOT EXISTS images_capture_key ON images (capture_key);
CREATE INDEX IF NOT EXISTS images_filter ON images (rating, flag, label, iso, aperture, shutter, focal,
  kind, is_raw, ext, edited, capture_time, added_at, edited_at, duration, fps, file_id, copy_tag);

CREATE VIRTUAL TABLE IF NOT EXISTS images_fts USING fts5 (
  name,
  folder,
  title,
  caption,
  keywords,
  camera,
  lens,
  place,
  content = '',
  contentless_delete = 1,
  tokenize = 'trigram'
);

CREATE TABLE IF NOT EXISTS xmp_state (
  path TEXT PRIMARY KEY,
  hash TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime INTEGER NOT NULL,
  base TEXT NOT NULL
);

CREATE TRIGGER IF NOT EXISTS images_fts_insert AFTER INSERT ON images BEGIN
  INSERT INTO images_fts (rowid, name, folder, title, caption, keywords, camera, lens, place)
  SELECT new.rowid, f.name,
    {folder},
    new.title, new.caption,
    CASE WHEN new.keywords IS NULL THEN NULL
      ELSE char(31) || replace(new.keywords, char(10), char(31) || char(10) || char(31)) || char(31) END,
    coalesce(new.make, '') || ' ' || coalesce(new.model, ''), new.lens_text,
    trim(coalesce(new.city, '') || ' ' || coalesce(new.country, ''))
  FROM files f LEFT JOIN dirs d ON d.dir_id = f.dir_id LEFT JOIN roots r ON r.root_id = d.root_id
  WHERE f.file_id = new.file_id;
END;

CREATE TRIGGER IF NOT EXISTS images_fts_update
AFTER UPDATE OF file_id, title, caption, keywords, make, model, lens_text, city, country ON images BEGIN
  DELETE FROM images_fts WHERE rowid = old.rowid;
  INSERT INTO images_fts (rowid, name, folder, title, caption, keywords, camera, lens, place)
  SELECT new.rowid, f.name,
    {folder},
    new.title, new.caption,
    CASE WHEN new.keywords IS NULL THEN NULL
      ELSE char(31) || replace(new.keywords, char(10), char(31) || char(10) || char(31)) || char(31) END,
    coalesce(new.make, '') || ' ' || coalesce(new.model, ''), new.lens_text,
    trim(coalesce(new.city, '') || ' ' || coalesce(new.country, ''))
  FROM files f LEFT JOIN dirs d ON d.dir_id = f.dir_id LEFT JOIN roots r ON r.root_id = d.root_id
  WHERE f.file_id = new.file_id;
END;

CREATE TRIGGER IF NOT EXISTS images_fts_delete AFTER DELETE ON images BEGIN
  DELETE FROM images_fts WHERE rowid = old.rowid;
END;

CREATE TRIGGER IF NOT EXISTS files_fts_rename AFTER UPDATE OF name, dir_id ON files BEGIN
  UPDATE images SET file_id = file_id WHERE file_id = new.file_id;
END;

CREATE TRIGGER IF NOT EXISTS dirs_fts_move AFTER UPDATE OF root_id, rel_path ON dirs BEGIN
  UPDATE images SET file_id = file_id
  WHERE file_id IN (SELECT file_id FROM files WHERE dir_id = new.dir_id);
END;
";

const FOLDER: &str = "CASE WHEN d.rel_path = '' THEN r.mount_path
      ELSE rtrim(r.mount_path, '/' || char(92)) || '{sep}' || replace(d.rel_path, '/', '{sep}') END";

fn separator() -> &'static str {
    if cfg!(windows) { "\\" } else { "/" }
}

pub fn folder_path() -> String {
    FOLDER.replace("{sep}", separator())
}

pub fn schema() -> String {
    SCHEMA
        .replace("{folder}", FOLDER)
        .replace("{sep}", separator())
}
