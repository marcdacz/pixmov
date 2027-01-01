//! Destination fingerprint index (part 1): error type, reserved state directory
//! layout, and the path/blob helpers shared by the SQLite index layers.

use std::fs;
use std::path::{Path, PathBuf};

use crate::platform_path::{path_from_bytes, path_to_bytes};
use crate::scan::FileSignature;

/// Name of the reserved per-destination state directory.
pub const STATE_DIR_NAME: &str = ".pixmov";
/// Name of the SQLite fingerprint index inside the state directory.
pub const INDEX_FILE_NAME: &str = "index.sqlite3";
/// Name of the write lock file inside the state directory.
pub const LOCK_FILE_NAME: &str = "lock";
/// Schema version written by this build of pixmov.
pub const SCHEMA_VERSION: i64 = 5;

/// Platform marker recorded in the `index_meta` table for indexes created by
/// this build. Legacy v1-v4 indexes predate the marker and were only ever
/// produced by Unix builds, so a legacy index found by a non-Unix build is
/// foreign and is refused instead of migrated.
fn current_platform() -> &'static str {
    #[cfg(windows)]
    {
        "windows"
    }
    #[cfg(not(windows))]
    {
        "unix"
    }
}

/// Errors surfaced by destination fingerprint index operations.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("Could not read destination fingerprint index.\nRetry with --rebuild-index to reconstruct it from existing media.")]
    Corrupt,
    #[error(
        "Destination fingerprint index uses unsupported schema version {0}. Refusing to modify it."
    )]
    UnsupportedSchema(i64),
    #[error(
        "Destination fingerprint index was created on {found}, but this build runs on \
         {expected}. Refusing to use or migrate it across platforms. Use a fresh destination \
         index, or run a build for the {found} platform to reuse this index."
    )]
    PlatformMismatch {
        found: String,
        expected: &'static str,
    },
    #[error("Destination fingerprint index is busy or locked by another process.")]
    Busy,
    #[error(
        "Another pixmov process is writing to this destination. Wait for it to finish and retry."
    )]
    Locked,
    #[error("Unsafe reserved state directory entry: {0}")]
    UnsafeState(String),
    #[error("Destination index I/O error: {0}")]
    Io(String),
    #[error("Destination index database error: {0}")]
    Sqlite(String),
}

impl IndexError {
    /// Stable machine-readable code for this error, used by CLI reporting.
    pub fn code(&self) -> &'static str {
        match self {
            IndexError::Corrupt => "INDEX_CORRUPT",
            IndexError::UnsupportedSchema(_) => "INDEX_SCHEMA_UNSUPPORTED",
            IndexError::PlatformMismatch { .. } => "INDEX_PLATFORM_MISMATCH",
            IndexError::Busy => "INDEX_BUSY",
            IndexError::Locked => "DESTINATION_LOCKED",
            IndexError::UnsafeState(_) => "STATE_DIR_UNSAFE",
            IndexError::Io(_) => "INDEX_IO",
            IndexError::Sqlite(_) => "INDEX_ERROR",
        }
    }

    /// Classify a rusqlite error into an [`IndexError`].
    pub fn map_sqlite(err: rusqlite::Error) -> IndexError {
        match err.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy) | Some(rusqlite::ErrorCode::DatabaseLocked) => {
                IndexError::Busy
            }
            Some(rusqlite::ErrorCode::DatabaseCorrupt)
            | Some(rusqlite::ErrorCode::NotADatabase) => IndexError::Corrupt,
            _ => IndexError::Sqlite(err.to_string()),
        }
    }
}

/// Reserved state directory for a destination root.
pub fn state_dir(dest: &Path) -> PathBuf {
    dest.join(STATE_DIR_NAME)
}

/// Path of the fingerprint index database for a destination root.
pub fn index_path(dest: &Path) -> PathBuf {
    state_dir(dest).join(INDEX_FILE_NAME)
}

/// Path of the write lock file for a destination root.
pub fn lock_path(dest: &Path) -> PathBuf {
    state_dir(dest).join(LOCK_FILE_NAME)
}

/// Serialize a relative path to its raw platform bytes for storage in the
/// index (raw OS bytes on Unix, WTF-8 on Windows).
pub fn relative_to_blob(path: &Path) -> Vec<u8> {
    path_to_bytes(path)
}

/// Reconstruct a relative path from raw platform bytes stored in the index.
pub fn relative_from_blob(bytes: Vec<u8>) -> PathBuf {
    path_from_bytes(&bytes)
}

/// One indexed media file: its relative path, scan signature, and cached digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexRow {
    pub relative_path: PathBuf,
    pub signature: FileSignature,
    pub digest: Option<[u8; 32]>,
}

/// Counters reported after a destination index refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RefreshStats {
    pub inspected: u64,
    pub inserted: u64,
    pub invalidated: u64,
    pub removed: u64,
    pub cached_digests_reused: u64,
}

fn io_error(err: std::io::Error) -> IndexError {
    IndexError::Io(err.to_string())
}

/// Whether an `fs2` lock error means another process already holds the lock
/// (as opposed to a real I/O failure). Covers the platform-specific raw
/// error codes each OS reports for lock contention.
fn is_lock_contention_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::WouldBlock {
        return true;
    }
    match err.raw_os_error() {
        // Keep the raw Unix EWOULDBLOCK/EAGAIN code (35 on macOS); std
        // usually maps it to ErrorKind::WouldBlock, but some paths expose
        // only the raw code.
        Some(35) => true,
        #[cfg(windows)]
        // Windows reports ERROR_SHARING_VIOLATION (32) or ERROR_LOCK_VIOLATION
        // (33) when another process holds a lock on the file.
        Some(32) | Some(33) => true,
        _ => false,
    }
}

/// Verify the reserved state directory only contains pixmov-managed regular
/// files plus obvious OS sidecar/junk names (e.g. `._lock`, `.DS_Store`) that
/// FAT32 and exFAT volumes create alongside managed files. A missing state
/// directory is fine (it has not been created yet).
pub fn validate_state_dir(dest: &Path) -> Result<(), IndexError> {
    let dir = state_dir(dest);
    let meta = match fs::symlink_metadata(&dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(io_error(err)),
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(IndexError::UnsafeState(dir.display().to_string()));
    }
    let entries = fs::read_dir(&dir).map_err(io_error)?;
    for entry in entries {
        let entry = entry.map_err(io_error)?;
        let file_type = entry.file_type().map_err(io_error)?;
        if file_type.is_symlink() || !file_type.is_file() {
            return Err(IndexError::UnsafeState(
                entry.file_name().to_string_lossy().into_owned(),
            ));
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // Regular files are allowed only for pixmov-managed state names and for
        // obvious OS sidecar/junk names (e.g. `._lock`, `.DS_Store`) that FAT32
        // and exFAT volumes create next to every file and directory. The
        // regular-file check above already rejected directories and symlinks, so
        // an ignored-name directory or symlink never reaches this branch.
        let allowed = name == LOCK_FILE_NAME
            || name == INDEX_FILE_NAME
            || name == "index.sqlite3-journal"
            || name.starts_with("index.sqlite3.corrupt.")
            || crate::metadata::is_ignored_sidecar_name(Path::new(&name));
        if !allowed {
            return Err(IndexError::UnsafeState(name));
        }
    }
    Ok(())
}

/// Create the reserved state directory if needed and validate its contents.
pub fn ensure_state_dir(dest: &Path) -> Result<PathBuf, IndexError> {
    let dir = state_dir(dest);
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
                return Err(IndexError::UnsafeState(dir.display().to_string()));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&dir).map_err(io_error)?;
        }
        Err(err) => return Err(io_error(err)),
    }
    validate_state_dir(dest)?;
    Ok(dir)
}

/// Holder for the destination write lock. The advisory lock is released
/// automatically when this value is dropped.
pub struct DestinationLock {
    file: std::fs::File,
    path: PathBuf,
}

impl DestinationLock {
    /// Path of the lock file held by this lock.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DestinationLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

/// Acquire the exclusive write lock for a destination, creating the reserved
/// state directory if needed. Returns [`IndexError::Locked`] if another
/// process already holds the lock.
pub fn acquire_lock(dest: &Path) -> Result<DestinationLock, IndexError> {
    ensure_state_dir(dest)?;
    let lock_path = lock_path(dest);
    match fs::symlink_metadata(&lock_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(IndexError::UnsafeState("lock".into()));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(IndexError::Io(err.to_string())),
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(io_error)?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|err| {
        if is_lock_contention_error(&err) {
            IndexError::Locked
        } else {
            IndexError::Io(err.to_string())
        }
    })?;
    Ok(DestinationLock {
        file,
        path: lock_path,
    })
}

// Part 2: schema definition, schema inspection, and index open/backup logic.

use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

/// DDL creating the fingerprint index schema (the media table, its size
/// index, and the `index_meta` platform-marker table).
pub const CREATE_SCHEMA_SQL: &str = "\
CREATE TABLE media_files (
    relative_path BLOB NOT NULL PRIMARY KEY,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    device_id TEXT NOT NULL,
    file_id TEXT NOT NULL,
    mtime_sec INTEGER NOT NULL,
    mtime_nsec INTEGER NOT NULL CHECK (mtime_nsec >= 0 AND mtime_nsec <= 999999999),
    ctime_sec INTEGER NOT NULL,
    ctime_nsec INTEGER NOT NULL CHECK (ctime_nsec >= 0 AND ctime_nsec <= 999999999),
    blake3 BLOB CHECK (blake3 IS NULL OR length(blake3) = 32),
    perceptual_hash INTEGER,
    perceptual_algo TEXT,
    quality_score REAL,
    quality_sharpness REAL,
    quality_exposure REAL,
    quality_pixels INTEGER,
    burst_id TEXT,
    relation TEXT,
    related_path BLOB,
    capture_time TEXT,
    camera_make TEXT,
    camera_model TEXT,
    camera_serial TEXT,
    anchor_hash INTEGER
);
CREATE INDEX media_files_size_hash ON media_files (size_bytes, blake3);
CREATE TABLE index_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// DDL creating only the `index_meta` table. Kept separate from
/// [`CREATE_SCHEMA_SQL`] so the v4-to-v5 migration can add the platform
/// marker to legacy indexes without touching `media_files`.
const CREATE_INDEX_META_SQL: &str = "\
CREATE TABLE index_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

/// Expected column names of `media_files` in schema v1, in order.
const V1_COLUMNS: [&str; 9] = [
    "relative_path",
    "size_bytes",
    "device_id",
    "file_id",
    "mtime_sec",
    "mtime_nsec",
    "ctime_sec",
    "ctime_nsec",
    "blake3",
];

/// Expected column names of `media_files` in schema v2, in order.
const V2_COLUMNS: [&str; 18] = [
    "relative_path",
    "size_bytes",
    "device_id",
    "file_id",
    "mtime_sec",
    "mtime_nsec",
    "ctime_sec",
    "ctime_nsec",
    "blake3",
    "perceptual_hash",
    "perceptual_algo",
    "quality_score",
    "quality_sharpness",
    "quality_exposure",
    "quality_pixels",
    "burst_id",
    "relation",
    "related_path",
];

/// Expected column names of `media_files` in schema v3, in order.
const V3_COLUMNS: [&str; 22] = [
    "relative_path",
    "size_bytes",
    "device_id",
    "file_id",
    "mtime_sec",
    "mtime_nsec",
    "ctime_sec",
    "ctime_nsec",
    "blake3",
    "perceptual_hash",
    "perceptual_algo",
    "quality_score",
    "quality_sharpness",
    "quality_exposure",
    "quality_pixels",
    "burst_id",
    "relation",
    "related_path",
    "capture_time",
    "camera_make",
    "camera_model",
    "camera_serial",
];

/// Expected column names of `media_files` in schema v4, in order.
const V4_COLUMNS: [&str; 23] = [
    "relative_path",
    "size_bytes",
    "device_id",
    "file_id",
    "mtime_sec",
    "mtime_nsec",
    "ctime_sec",
    "ctime_nsec",
    "blake3",
    "perceptual_hash",
    "perceptual_algo",
    "quality_score",
    "quality_sharpness",
    "quality_exposure",
    "quality_pixels",
    "burst_id",
    "relation",
    "related_path",
    "capture_time",
    "camera_make",
    "camera_model",
    "camera_serial",
    "anchor_hash",
];

/// Schema classification of an existing index database, as determined by
/// [`inspect_schema`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchemaState {
    /// No schema applied yet; the database is empty and needs initialization.
    Fresh,
    /// Valid schema v1 database; eligible for in-place migration through v2
    /// and v3 to the current schema.
    V1,
    /// Valid schema v2 database; eligible for in-place migration through v3
    /// to the current schema.
    V2,
    /// Valid schema v3 database; eligible for in-place migration to the
    /// current schema.
    V3,
    /// Valid schema v4 database; eligible for in-place migration to the
    /// current schema.
    V4,
    /// Valid schema v5 database, current for this build. Carries the
    /// `index_meta` platform marker that open paths verify before use.
    V5,
}

/// Open a destination fingerprint index, in memory or persistently on disk.
pub struct Index {
    conn: Connection,
    path: Option<PathBuf>,
    rebuild_pending: bool,
}

impl Index {
    /// Open a fresh in-memory index with the current schema applied.
    pub fn open_in_memory() -> Result<Index, IndexError> {
        let conn = Connection::open_in_memory().map_err(IndexError::map_sqlite)?;
        init_schema(&conn)?;
        Ok(Index {
            conn,
            path: None,
            rebuild_pending: false,
        })
    }

    /// Open (or create) the persistent index for `dest`. A legacy schema v1
    /// through v4 database is migrated in place to the current schema before
    /// use, but only on the platform that produced it: legacy indexes were
    /// Unix-only, and a non-Unix build refuses them with
    /// [`IndexError::PlatformMismatch`] before modifying anything. A v5
    /// database whose platform marker does not match this build is refused
    /// the same way. When `rebuild` is set, a corrupt existing index is moved
    /// aside and recreated; an unsupported schema version or a platform
    /// mismatch is never recovered.
    pub fn open_persistent(dest: &Path, rebuild: bool) -> Result<Index, IndexError> {
        ensure_state_dir(dest)?;
        validate_state_dir(dest)?;
        let p = index_path(dest);
        match fs::symlink_metadata(&p) {
            Ok(_) => {
                let conn = Connection::open(&p).map_err(IndexError::map_sqlite)?;
                match inspect_schema(&conn) {
                    Ok(SchemaState::Fresh) => {
                        conn.execute_batch("PRAGMA journal_mode = DELETE;")
                            .map_err(IndexError::map_sqlite)?;
                        init_schema(&conn)?;
                    }
                    Ok(
                        state @ (SchemaState::V1
                        | SchemaState::V2
                        | SchemaState::V3
                        | SchemaState::V4),
                    ) => {
                        // Legacy indexes predate the platform marker and were
                        // only ever produced by Unix builds. Refuse a foreign
                        // platform before any migration touches the file.
                        if cfg!(windows) {
                            return Err(IndexError::PlatformMismatch {
                                found: "unix".to_owned(),
                                expected: current_platform(),
                            });
                        }
                        conn.execute_batch("PRAGMA journal_mode = DELETE;")
                            .map_err(IndexError::map_sqlite)?;
                        // Migrate before any rebuild-driven row deletion so a
                        // failed migration never discards existing data.
                        if state == SchemaState::V1 {
                            migrate_v1_to_v2(&conn)?;
                        }
                        if matches!(state, SchemaState::V1 | SchemaState::V2) {
                            migrate_v2_to_v3(&conn)?;
                        }
                        if matches!(state, SchemaState::V1 | SchemaState::V2 | SchemaState::V3) {
                            migrate_v3_to_v4(&conn)?;
                        }
                        migrate_v4_to_v5(&conn)?;
                    }
                    Ok(SchemaState::V5) => {
                        // The stored marker must match the platform running
                        // this build. A foreign index is never used or
                        // migrated, even with rebuild set (rebuild only
                        // covers Corrupt indexes).
                        let found = read_index_platform(&conn)?.unwrap_or_default();
                        if found != current_platform() {
                            return Err(IndexError::PlatformMismatch {
                                found,
                                expected: current_platform(),
                            });
                        }
                        conn.execute_batch("PRAGMA journal_mode = DELETE;")
                            .map_err(IndexError::map_sqlite)?;
                    }
                    Err(IndexError::Corrupt) if rebuild => {
                        drop(conn);
                        backup_corrupt_index(dest)?;
                        let conn = Connection::open(&p).map_err(IndexError::map_sqlite)?;
                        conn.execute_batch("PRAGMA journal_mode = DELETE;")
                            .map_err(IndexError::map_sqlite)?;
                        init_schema(&conn)?;
                        return Ok(Index {
                            conn,
                            path: Some(p),
                            rebuild_pending: rebuild,
                        });
                    }
                    Err(err) => return Err(err),
                }
                Ok(Index {
                    conn,
                    path: Some(p),
                    rebuild_pending: rebuild,
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let conn = Connection::open(&p).map_err(IndexError::map_sqlite)?;
                conn.execute_batch("PRAGMA journal_mode = DELETE;")
                    .map_err(IndexError::map_sqlite)?;
                init_schema(&conn)?;
                Ok(Index {
                    conn,
                    path: Some(p),
                    rebuild_pending: rebuild,
                })
            }
            Err(err) => Err(io_error(err)),
        }
    }

    /// Whether this index lives only in memory.
    pub fn is_in_memory(&self) -> bool {
        self.path.is_none()
    }

    /// Path of the backing database file, or `None` for in-memory indexes.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Shared access to the underlying SQLite connection.
    #[cfg(test)]
    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Take and clear the pending-rebuild flag recorded at open time.
    pub(crate) fn take_rebuild_pending(&mut self) -> bool {
        std::mem::take(&mut self.rebuild_pending)
    }
}

/// Create the schema in an empty connection, record the platform marker in
/// `index_meta`, and stamp `user_version`.
fn init_schema(conn: &Connection) -> Result<(), IndexError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(IndexError::map_sqlite)?;
    tx.execute_batch(CREATE_SCHEMA_SQL)
        .map_err(IndexError::map_sqlite)?;
    tx.execute(
        "INSERT INTO index_meta (key, value) VALUES ('platform', ?1)",
        params![current_platform()],
    )
    .map_err(IndexError::map_sqlite)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(IndexError::map_sqlite)?;
    tx.commit().map_err(IndexError::map_sqlite)?;
    Ok(())
}

/// Inspect an existing database and classify it against the schemas this
/// build knows about.
fn inspect_schema(conn: &Connection) -> Result<SchemaState, IndexError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(IndexError::map_sqlite)?;
    if !(0..=SCHEMA_VERSION).contains(&version) {
        return Err(IndexError::UnsupportedSchema(version));
    }
    if version == 0 {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(IndexError::map_sqlite)?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(IndexError::map_sqlite)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(IndexError::map_sqlite)?;
        return if names.is_empty() {
            Ok(SchemaState::Fresh)
        } else {
            Err(IndexError::Corrupt)
        };
    }
    let has_table = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='media_files'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(IndexError::map_sqlite)?
        > 0;
    let has_index = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='media_files_size_hash'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(IndexError::map_sqlite)?
        > 0;
    if !has_table || !has_index {
        return Err(IndexError::Corrupt);
    }
    let mut stmt = conn
        .prepare("PRAGMA table_info(media_files)")
        .map_err(IndexError::map_sqlite)?;
    let columns = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(IndexError::map_sqlite)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(IndexError::map_sqlite)?;
    let expected: &[&str] = match version {
        1 => &V1_COLUMNS,
        2 => &V2_COLUMNS,
        3 => &V3_COLUMNS,
        _ => &V4_COLUMNS,
    };
    if columns.len() != expected.len()
        || columns.iter().zip(expected).any(|(got, want)| got != want)
    {
        return Err(IndexError::Corrupt);
    }
    if version == 5 {
        // v5 carries the platform marker; missing or invalid metadata is
        // corruption. Whether a valid marker matches this platform is
        // decided by the open paths, which return PlatformMismatch.
        let platform = read_index_platform(conn)?;
        if !matches!(platform.as_deref(), Some("unix") | Some("windows")) {
            return Err(IndexError::Corrupt);
        }
    }
    match version {
        1 => Ok(SchemaState::V1),
        2 => Ok(SchemaState::V2),
        3 => Ok(SchemaState::V3),
        4 => Ok(SchemaState::V4),
        // The version gate above rules out anything above SCHEMA_VERSION (5).
        _ => Ok(SchemaState::V5),
    }
}

/// Read the platform marker recorded in `index_meta`. Returns `Ok(None)` when
/// the table or the marker row is missing; the caller decides how to treat
/// that case.
fn read_index_platform(conn: &Connection) -> Result<Option<String>, IndexError> {
    let has_meta = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='index_meta'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map_err(IndexError::map_sqlite)?
        > 0;
    if !has_meta {
        return Ok(None);
    }
    conn.query_row(
        "SELECT value FROM index_meta WHERE key = 'platform'",
        [],
        |row| row.get(0),
    )
    .optional()
    .map_err(IndexError::map_sqlite)
}

/// Upgrade a schema v1 database in place to schema v2: add the new nullable
/// columns to `media_files` and stamp `user_version`, all in one transaction.
fn migrate_v1_to_v2(conn: &Connection) -> Result<(), IndexError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(IndexError::map_sqlite)?;
    for (name, decl) in [
        ("perceptual_hash", "INTEGER"),
        ("perceptual_algo", "TEXT"),
        ("quality_score", "REAL"),
        ("quality_sharpness", "REAL"),
        ("quality_exposure", "REAL"),
        ("quality_pixels", "INTEGER"),
        ("burst_id", "TEXT"),
        ("relation", "TEXT"),
        ("related_path", "BLOB"),
    ] {
        tx.execute(
            &format!("ALTER TABLE media_files ADD COLUMN {name} {decl}"),
            [],
        )
        .map_err(IndexError::map_sqlite)?;
    }
    tx.pragma_update(None, "user_version", 2)
        .map_err(IndexError::map_sqlite)?;
    tx.commit().map_err(IndexError::map_sqlite)?;
    Ok(())
}

/// Upgrade a schema v2 database in place to schema v3: add the anchor
/// metadata columns to `media_files` and stamp `user_version`, all in one
/// transaction.
fn migrate_v2_to_v3(conn: &Connection) -> Result<(), IndexError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(IndexError::map_sqlite)?;
    for (name, decl) in [
        ("capture_time", "TEXT"),
        ("camera_make", "TEXT"),
        ("camera_model", "TEXT"),
        ("camera_serial", "TEXT"),
    ] {
        tx.execute(
            &format!("ALTER TABLE media_files ADD COLUMN {name} {decl}"),
            [],
        )
        .map_err(IndexError::map_sqlite)?;
    }
    tx.pragma_update(None, "user_version", 3)
        .map_err(IndexError::map_sqlite)?;
    tx.commit().map_err(IndexError::map_sqlite)?;
    Ok(())
}

/// Upgrade a schema v3 database in place to schema v4: add the stored cluster
/// anchor hash column to `media_files` and stamp `user_version`, all in one
/// transaction.
fn migrate_v3_to_v4(conn: &Connection) -> Result<(), IndexError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(IndexError::map_sqlite)?;
    tx.execute("ALTER TABLE media_files ADD COLUMN anchor_hash INTEGER", [])
        .map_err(IndexError::map_sqlite)?;
    tx.pragma_update(None, "user_version", 4)
        .map_err(IndexError::map_sqlite)?;
    tx.commit().map_err(IndexError::map_sqlite)?;
    Ok(())
}

/// Upgrade a schema v4 database in place to schema v5: create the
/// `index_meta` table, record the `unix` platform marker, and stamp
/// `user_version`, all in one transaction. Legacy v1-v4 indexes were only
/// ever produced by Unix builds, so the marker records `unix` even though
/// the migration only runs on Unix (non-Unix builds refuse legacy indexes
/// before reaching this migration).
fn migrate_v4_to_v5(conn: &Connection) -> Result<(), IndexError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(IndexError::map_sqlite)?;
    tx.execute_batch(CREATE_INDEX_META_SQL)
        .map_err(IndexError::map_sqlite)?;
    tx.execute(
        "INSERT INTO index_meta (key, value) VALUES ('platform', 'unix')",
        [],
    )
    .map_err(IndexError::map_sqlite)?;
    tx.pragma_update(None, "user_version", 5)
        .map_err(IndexError::map_sqlite)?;
    tx.commit().map_err(IndexError::map_sqlite)?;
    Ok(())
}

/// Move a corrupt index (and its journal, if present) aside into the state
/// directory under a timestamped name. Returns the backup path.
pub fn backup_corrupt_index(dest: &Path) -> Result<PathBuf, IndexError> {
    let dir = state_dir(dest);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut name = format!("{}.corrupt.{secs}", INDEX_FILE_NAME);
    for n in 1u64.. {
        match fs::symlink_metadata(dir.join(&name)) {
            Ok(_) => name = format!("{name}.{n}"),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(io_error(err)),
        }
    }
    let backup = dir.join(&name);
    fs::rename(index_path(dest), &backup).map_err(io_error)?;
    let mut journal = index_path(dest);
    journal.set_file_name(format!("{INDEX_FILE_NAME}-journal"));
    match fs::symlink_metadata(&journal) {
        Ok(_) => fs::rename(&journal, dir.join(format!("{name}-journal"))).map_err(io_error)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(io_error(err)),
    }
    Ok(backup)
}

// Part 3: dry-run index opening (read-only inspection of an existing cache).

use rusqlite::{params, OpenFlags};

/// Open the destination index for a dry run without ever creating or
/// modifying destination state files or SQLite sidecars. When no usable cache
/// exists, or it cannot be read consistently, a fresh in-memory index is
/// returned instead. With `rebuild` set, a corrupt or unreadable cache
/// degrades to in-memory instead of failing; unsupported schema versions and
/// platform mismatches always fail, and rows are never copied across
/// platforms.
pub fn open_for_dry_run(dest: &Path, rebuild: bool) -> Result<Index, IndexError> {
    let state = state_dir(dest);
    match fs::symlink_metadata(&state) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Index::open_in_memory(),
        Err(err) => return Err(io_error(err)),
        Ok(_) => {}
    }
    validate_state_dir(dest)?;
    let p = index_path(dest);
    match fs::symlink_metadata(&p) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Index::open_in_memory(),
        Err(err) => return Err(io_error(err)),
        Ok(_) => {}
    }
    let journal = state.join(format!("{INDEX_FILE_NAME}-journal"));
    match fs::symlink_metadata(&journal) {
        Ok(_) => return Index::open_in_memory(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(io_error(err)),
    }
    let conn = match Connection::open_with_flags(&p, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => conn,
        Err(err) => {
            let mapped = IndexError::map_sqlite(err);
            if rebuild && matches!(mapped, IndexError::Corrupt) {
                return Index::open_in_memory();
            }
            return Err(mapped);
        }
    };
    match inspect_schema(&conn) {
        Ok(SchemaState::Fresh) => Index::open_in_memory(),
        Ok(state @ (SchemaState::V1 | SchemaState::V2 | SchemaState::V3 | SchemaState::V4)) => {
            // Legacy indexes predate the platform marker and were only ever
            // produced by Unix builds. A non-Unix build refuses them, and a
            // dry run never copies rows across platforms.
            if cfg!(windows) {
                return Err(IndexError::PlatformMismatch {
                    found: "unix".to_owned(),
                    expected: current_platform(),
                });
            }
            if rebuild {
                return Index::open_in_memory();
            }
            let mem = copy_index_rows(&conn, state)?;
            drop(conn);
            Ok(mem)
        }
        Ok(SchemaState::V5) => {
            let found = read_index_platform(&conn)?.unwrap_or_default();
            if found != current_platform() {
                return Err(IndexError::PlatformMismatch {
                    found,
                    expected: current_platform(),
                });
            }
            if rebuild {
                return Index::open_in_memory();
            }
            let mem = copy_index_rows(&conn, SchemaState::V5)?;
            drop(conn);
            Ok(mem)
        }
        Err(IndexError::Corrupt) => {
            if rebuild {
                return Index::open_in_memory();
            }
            Err(IndexError::Corrupt)
        }
        Err(err) => Err(err),
    }
}

/// SELECT statement for schema v1 sources: the nine legacy columns only.
const COPY_SELECT_V1_SQL: &str = "\
SELECT relative_path, size_bytes, device_id, file_id, mtime_sec, mtime_nsec, \
 ctime_sec, ctime_nsec, blake3 FROM media_files";

/// SELECT statement for schema v2 sources: all eighteen columns.
const COPY_SELECT_V2_SQL: &str = "\
SELECT relative_path, size_bytes, device_id, file_id, mtime_sec, mtime_nsec, \
 ctime_sec, ctime_nsec, blake3, perceptual_hash, perceptual_algo, quality_score, \
 quality_sharpness, quality_exposure, quality_pixels, burst_id, relation, related_path \
 FROM media_files";

/// SELECT statement for schema v3 sources: all twenty-two columns.
const COPY_SELECT_V3_SQL: &str = "\
SELECT relative_path, size_bytes, device_id, file_id, mtime_sec, mtime_nsec, \
 ctime_sec, ctime_nsec, blake3, perceptual_hash, perceptual_algo, quality_score, \
 quality_sharpness, quality_exposure, quality_pixels, burst_id, relation, related_path, \
 capture_time, camera_make, camera_model, camera_serial \
 FROM media_files";

/// SELECT statement for schema v4 sources: all twenty-three columns. Schema
/// v5 keeps the same `media_files` columns and reuses this statement.
const COPY_SELECT_V4_SQL: &str = "\
SELECT relative_path, size_bytes, device_id, file_id, mtime_sec, mtime_nsec, \
 ctime_sec, ctime_nsec, blake3, perceptual_hash, perceptual_algo, quality_score, \
 quality_sharpness, quality_exposure, quality_pixels, burst_id, relation, related_path, \
 capture_time, camera_make, camera_model, camera_serial, anchor_hash \
 FROM media_files";

/// One source row parsed during a dry-run snapshot copy. Feature fields are
/// `None` for schema v1 sources, which have no feature columns; the anchor
/// metadata fields are `None` for schema v1 and v2 sources, which predate
/// them; `anchor_hash` is `None` for schema v1, v2, and v3 sources, which
/// predate it.
struct CopiedRow {
    path_bytes: Vec<u8>,
    size: i64,
    device: String,
    file: String,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
    blake3: Option<Vec<u8>>,
    perceptual_hash: Option<u64>,
    perceptual_algo: Option<String>,
    quality_score: Option<f64>,
    quality_sharpness: Option<f64>,
    quality_exposure: Option<f64>,
    quality_pixels: Option<u64>,
    burst_id: Option<String>,
    relation: Option<String>,
    related_path: Option<Vec<u8>>,
    capture_time: Option<String>,
    camera_make: Option<String>,
    camera_model: Option<String>,
    camera_serial: Option<String>,
    anchor_hash: Option<u64>,
}

/// Copy every row of a readable schema v1 through v5 index into a fresh
/// in-memory index inside one transaction. Schema v4 and v5 sources carry all
/// twenty-three columns over, including the stored features, anchor
/// metadata, and stored anchor hash; schema v3 sources carry the twenty-two
/// v3 columns, with `anchor_hash` NULL in the copy; schema v2 sources carry
/// the eighteen v2 columns, with the anchor metadata NULL in the copy;
/// schema v1 sources carry the nine legacy columns only, with every feature
/// and anchor column NULL. Rows
/// whose device/file identifiers are not canonical non-negative u64 values
/// are skipped (filesystem reconciliation will re-discover them); digests
/// whose length is not 32 bytes become NULL. A stored pixel count that is
/// negative becomes NULL rather than skipping the row.
fn copy_index_rows(src: &Connection, state: SchemaState) -> Result<Index, IndexError> {
    let mut mem = Index::open_in_memory()?;
    let select_sql = match state {
        SchemaState::V1 => COPY_SELECT_V1_SQL,
        SchemaState::V2 => COPY_SELECT_V2_SQL,
        SchemaState::V3 => COPY_SELECT_V3_SQL,
        SchemaState::V4 | SchemaState::V5 => COPY_SELECT_V4_SQL,
        SchemaState::Fresh => unreachable!("fresh schemas have no rows to copy"),
    };
    let mut select = src.prepare(select_sql).map_err(IndexError::map_sqlite)?;
    let rows = select
        .query_map([], |row| {
            let mut copied = CopiedRow {
                path_bytes: row.get(0)?,
                size: row.get(1)?,
                device: row.get(2)?,
                file: row.get(3)?,
                mtime_sec: row.get(4)?,
                mtime_nsec: row.get(5)?,
                ctime_sec: row.get(6)?,
                ctime_nsec: row.get(7)?,
                blake3: row.get(8)?,
                perceptual_hash: None,
                perceptual_algo: None,
                quality_score: None,
                quality_sharpness: None,
                quality_exposure: None,
                quality_pixels: None,
                burst_id: None,
                relation: None,
                related_path: None,
                capture_time: None,
                camera_make: None,
                camera_model: None,
                camera_serial: None,
                anchor_hash: None,
            };
            if state != SchemaState::V1 {
                copied.perceptual_hash = row.get::<_, Option<i64>>(9)?.map(|h| h as u64);
                copied.perceptual_algo = row.get(10)?;
                copied.quality_score = row.get(11)?;
                copied.quality_sharpness = row.get(12)?;
                copied.quality_exposure = row.get(13)?;
                copied.quality_pixels = row
                    .get::<_, Option<i64>>(14)?
                    .and_then(|v| u64::try_from(v).ok());
                copied.burst_id = row.get(15)?;
                copied.relation = row.get(16)?;
                copied.related_path = row.get(17)?;
                if matches!(state, SchemaState::V3 | SchemaState::V4 | SchemaState::V5) {
                    copied.capture_time = row.get(18)?;
                    copied.camera_make = row.get(19)?;
                    copied.camera_model = row.get(20)?;
                    copied.camera_serial = row.get(21)?;
                }
                if matches!(state, SchemaState::V4 | SchemaState::V5) {
                    copied.anchor_hash = row.get::<_, Option<i64>>(22)?.map(|h| h as u64);
                }
            }
            Ok(copied)
        })
        .map_err(IndexError::map_sqlite)?;
    let tx = mem.conn.transaction().map_err(IndexError::map_sqlite)?;
    {
        let mut insert = tx
            .prepare(
                "INSERT OR REPLACE INTO media_files (relative_path, size_bytes, device_id, \
                 file_id, mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3, \
                 perceptual_hash, perceptual_algo, quality_score, quality_sharpness, \
                 quality_exposure, quality_pixels, burst_id, relation, related_path, \
                 capture_time, camera_make, camera_model, camera_serial, anchor_hash) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .map_err(IndexError::map_sqlite)?;
        for row in rows {
            let row = row.map_err(IndexError::map_sqlite)?;
            let Ok(device_id) = row.device.parse::<u64>() else {
                continue;
            };
            let Ok(file_id) = row.file.parse::<u64>() else {
                continue;
            };
            let digest: Option<[u8; 32]> = match row.blake3 {
                Some(bytes) if bytes.len() == 32 => {
                    let mut arr = [0u8; 32];
                    arr.copy_from_slice(&bytes);
                    Some(arr)
                }
                _ => None,
            };
            insert
                .execute(params![
                    row.path_bytes,
                    row.size,
                    device_id.to_string(),
                    file_id.to_string(),
                    row.mtime_sec,
                    row.mtime_nsec,
                    row.ctime_sec,
                    row.ctime_nsec,
                    digest.map(|d| d.to_vec()),
                    row.perceptual_hash.map(|h| h as i64),
                    row.perceptual_algo,
                    row.quality_score,
                    row.quality_sharpness,
                    row.quality_exposure,
                    row.quality_pixels.map(|p| p as i64),
                    row.burst_id,
                    row.relation,
                    row.related_path,
                    row.capture_time,
                    row.camera_make,
                    row.camera_model,
                    row.camera_serial,
                    row.anchor_hash.map(|h| h as i64),
                ])
                .map_err(IndexError::map_sqlite)?;
        }
    }
    tx.commit().map_err(IndexError::map_sqlite)?;
    Ok(mem)
}

// Part 4: inventory reconciliation — bring the index in line with the files
// that currently exist at the destination.

use rusqlite::OptionalExtension;

/// Tuple layout of an existing `media_files` row fetched during reconciliation:
/// device id, file id, size, mtime/ctime fields, and cached digest.
type ExistingRowTuple = (String, String, i64, i64, i64, i64, i64, Option<Vec<u8>>);

impl Index {
    /// Reconcile the index against `entries` inside a single transaction.
    /// When `clear_first` is set, every indexed row is discarded before the
    /// inventory is applied. Indexed rows absent from `entries` are removed;
    /// rows with an unchanged signature keep their cached digest, and rows
    /// whose signature differs have their digest and stored features
    /// invalidated.
    pub fn reconcile(
        &mut self,
        entries: &[crate::scan::DestinationEntry],
        clear_first: bool,
    ) -> Result<RefreshStats, IndexError> {
        let mut stats = RefreshStats::default();
        let tx = self.conn.transaction().map_err(IndexError::map_sqlite)?;
        if clear_first {
            tx.execute("DELETE FROM media_files", [])
                .map_err(IndexError::map_sqlite)?;
        }
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS seen_paths (relative_path BLOB PRIMARY KEY); \
             DELETE FROM seen_paths;",
        )
        .map_err(IndexError::map_sqlite)?;

        {
            let mut insert_seen = tx
                .prepare("INSERT OR IGNORE INTO seen_paths (relative_path) VALUES (?1)")
                .map_err(IndexError::map_sqlite)?;
            let mut select_existing = tx
                .prepare(
                    "SELECT device_id, file_id, size_bytes, mtime_sec, mtime_nsec, ctime_sec, \
                     ctime_nsec, blake3 FROM media_files WHERE relative_path = ?1",
                )
                .map_err(IndexError::map_sqlite)?;
            let mut insert_new = tx
                .prepare(
                    "INSERT INTO media_files (relative_path, size_bytes, device_id, file_id, \
                     mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
                )
                .map_err(IndexError::map_sqlite)?;
            let mut update_changed = tx
                .prepare(
                    "UPDATE media_files SET size_bytes = ?1, device_id = ?2, file_id = ?3, \
                     mtime_sec = ?4, mtime_nsec = ?5, ctime_sec = ?6, ctime_nsec = ?7, \
                     blake3 = NULL, perceptual_hash = NULL, perceptual_algo = NULL, \
                     quality_score = NULL, quality_sharpness = NULL, quality_exposure = NULL, \
                     quality_pixels = NULL, burst_id = NULL, relation = NULL, \
                     related_path = NULL, capture_time = NULL, camera_make = NULL, \
                     camera_model = NULL, camera_serial = NULL, anchor_hash = NULL WHERE relative_path = ?8",
                )
                .map_err(IndexError::map_sqlite)?;

            for entry in entries {
                let blob = relative_to_blob(&entry.relative_path);
                insert_seen
                    .execute(params![&blob[..]])
                    .map_err(IndexError::map_sqlite)?;
                let sig = &entry.signature;
                let existing: Option<ExistingRowTuple> = select_existing
                    .query_row(params![&blob[..]], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                        ))
                    })
                    .optional()
                    .map_err(IndexError::map_sqlite)?;
                match existing {
                    None => {
                        insert_new
                            .execute(params![
                                &blob[..],
                                sig.size_bytes as i64,
                                sig.device_id.to_string(),
                                sig.file_id.to_string(),
                                sig.mtime_sec,
                                sig.mtime_nsec,
                                sig.ctime_sec,
                                sig.ctime_nsec,
                            ])
                            .map_err(IndexError::map_sqlite)?;
                        stats.inserted += 1;
                    }
                    Some((
                        device_id,
                        file_id,
                        size_bytes,
                        mtime_sec,
                        mtime_nsec,
                        ctime_sec,
                        ctime_nsec,
                        blake3,
                    )) => {
                        let same = device_id == sig.device_id.to_string()
                            && file_id == sig.file_id.to_string()
                            && size_bytes == sig.size_bytes as i64
                            && mtime_sec == sig.mtime_sec
                            && mtime_nsec == sig.mtime_nsec
                            && ctime_sec == sig.ctime_sec
                            && ctime_nsec == sig.ctime_nsec;
                        if same {
                            if blake3.is_some() {
                                stats.cached_digests_reused += 1;
                            }
                        } else {
                            update_changed
                                .execute(params![
                                    sig.size_bytes as i64,
                                    sig.device_id.to_string(),
                                    sig.file_id.to_string(),
                                    sig.mtime_sec,
                                    sig.mtime_nsec,
                                    sig.ctime_sec,
                                    sig.ctime_nsec,
                                    &blob[..],
                                ])
                                .map_err(IndexError::map_sqlite)?;
                            stats.invalidated += 1;
                        }
                    }
                }
            }
        }

        let removed = tx
            .execute(
                "DELETE FROM media_files WHERE NOT EXISTS (SELECT 1 FROM seen_paths s \
                 WHERE s.relative_path = media_files.relative_path)",
                [],
            )
            .map_err(IndexError::map_sqlite)?;
        tx.commit().map_err(IndexError::map_sqlite)?;
        stats.removed = removed as u64;
        stats.inspected = entries.len() as u64;
        Ok(stats)
    }

    /// Refresh the destination index from the current inventory, applying a
    /// full rebuild first if one was requested when the index was opened.
    pub fn refresh_destination(
        &mut self,
        entries: &[crate::scan::DestinationEntry],
    ) -> Result<RefreshStats, IndexError> {
        let clear = self.take_rebuild_pending();
        self.reconcile(entries, clear)
    }
}

// Part 5: size/digest queries and digest caching for transfer planning.

/// Upsert shared by the digest-caching methods: refresh the signature
/// columns and store the digest, keyed on the relative path. Any previously
/// cached digest and stored features are cleared, because new content
/// invalidates them; [`Index::update_features`] then records fresh features.
const CACHE_DIGEST_UPSERT_SQL: &str = "\
INSERT INTO media_files (relative_path, size_bytes, device_id, file_id, mtime_sec, mtime_nsec, \
 ctime_sec, ctime_nsec, blake3) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) \
 ON CONFLICT(relative_path) DO UPDATE SET size_bytes = excluded.size_bytes, \
 device_id = excluded.device_id, file_id = excluded.file_id, mtime_sec = excluded.mtime_sec, \
 mtime_nsec = excluded.mtime_nsec, ctime_sec = excluded.ctime_sec, \
 ctime_nsec = excluded.ctime_nsec, blake3 = excluded.blake3, \
 perceptual_hash = NULL, perceptual_algo = NULL, quality_score = NULL, \
 quality_sharpness = NULL, quality_exposure = NULL, quality_pixels = NULL, \
 burst_id = NULL, relation = NULL, related_path = NULL, \
 capture_time = NULL, camera_make = NULL, camera_model = NULL, camera_serial = NULL, \
  anchor_hash = NULL";

/// Column layout of a `media_files` row fetched from the index.
type IndexRowTuple = (
    Vec<u8>,
    i64,
    String,
    String,
    i64,
    i64,
    i64,
    i64,
    Option<Vec<u8>>,
);

/// Convert a fetched row tuple into an [`IndexRow`]. Negative sizes,
/// non-canonical identifiers, or a wrong-length digest mean corruption.
fn index_row_from_tuple(row: IndexRowTuple) -> Result<IndexRow, IndexError> {
    let (path, size, device, file, mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3) = row;
    let size = u64::try_from(size).map_err(|_| IndexError::Corrupt)?;
    let Ok(device_id) = device.parse::<u64>() else {
        return Err(IndexError::Corrupt);
    };
    let Ok(file_id) = file.parse::<u64>() else {
        return Err(IndexError::Corrupt);
    };
    let digest = match blake3 {
        Some(bytes) => {
            Some(<[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| IndexError::Corrupt)?)
        }
        None => None,
    };
    Ok(IndexRow {
        relative_path: relative_from_blob(path),
        signature: FileSignature {
            size_bytes: size,
            device_id,
            file_id,
            mtime_sec,
            mtime_nsec,
            ctime_sec,
            ctime_nsec,
        },
        digest,
    })
}

impl Index {
    /// Relative paths of rows matching `where_sql` (bound to `args`),
    /// sorted by native path bytes.
    fn sorted_paths_where<P: rusqlite::Params>(
        &self,
        where_sql: &str,
        args: P,
    ) -> Result<Vec<PathBuf>, IndexError> {
        let sql = format!("SELECT relative_path FROM media_files WHERE {where_sql}");
        let mut stmt = self.conn.prepare(&sql).map_err(IndexError::map_sqlite)?;
        let rows = stmt
            .query_map(args, |row| row.get::<_, Vec<u8>>(0))
            .map_err(IndexError::map_sqlite)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(IndexError::map_sqlite)?;
        let mut paths: Vec<PathBuf> = rows.into_iter().map(relative_from_blob).collect();
        paths.sort_by_key(|a| path_to_bytes(a));
        Ok(paths)
    }

    /// Whether any indexed file has exactly `size_bytes` bytes.
    pub fn has_size(&self, size_bytes: u64) -> Result<bool, IndexError> {
        let Ok(size) = i64::try_from(size_bytes) else {
            return Ok(false);
        };
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM media_files WHERE size_bytes = ?1 LIMIT 1",
                params![size],
                |row| row.get(0),
            )
            .optional()
            .map_err(IndexError::map_sqlite)?;
        Ok(found.is_some())
    }

    /// Indexed paths whose size matches `size_bytes` and whose cached digest
    /// equals `digest`, sorted by native path bytes.
    pub fn paths_with_digest(
        &self,
        size_bytes: u64,
        digest: &[u8; 32],
    ) -> Result<Vec<PathBuf>, IndexError> {
        let Ok(size) = i64::try_from(size_bytes) else {
            return Ok(Vec::new());
        };
        self.sorted_paths_where(
            "size_bytes = ?1 AND blake3 = ?2",
            params![size, &digest[..]],
        )
    }

    /// Indexed paths whose size matches `size_bytes` but which have no cached
    /// digest yet, sorted by native path bytes.
    pub fn paths_uncached_for_size(&self, size_bytes: u64) -> Result<Vec<PathBuf>, IndexError> {
        let Ok(size) = i64::try_from(size_bytes) else {
            return Ok(Vec::new());
        };
        self.sorted_paths_where("size_bytes = ?1 AND blake3 IS NULL", params![size])
    }

    /// Fetch the indexed row for `relative_path`, if present.
    pub fn row_for_path(&self, relative_path: &Path) -> Result<Option<IndexRow>, IndexError> {
        let blob = relative_to_blob(relative_path);
        let row: Option<IndexRowTuple> = self
            .conn
            .query_row(
                "SELECT relative_path, size_bytes, device_id, file_id, mtime_sec, mtime_nsec, \
                 ctime_sec, ctime_nsec, blake3 FROM media_files WHERE relative_path = ?1",
                params![&blob[..]],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                    ))
                },
            )
            .optional()
            .map_err(IndexError::map_sqlite)?;
        row.map(index_row_from_tuple).transpose()
    }

    /// Record a new signature for `relative_path`, invalidating its cached
    /// digest and stored features. When `new_signature` is `None`, the row is
    /// removed instead.
    pub fn invalidate(
        &mut self,
        relative_path: &Path,
        new_signature: Option<&FileSignature>,
    ) -> Result<(), IndexError> {
        let blob = relative_to_blob(relative_path);
        match new_signature {
            Some(sig) => {
                self.conn
                    .execute(
                        "UPDATE media_files SET size_bytes = ?1, device_id = ?2, file_id = ?3, \
                         mtime_sec = ?4, mtime_nsec = ?5, ctime_sec = ?6, ctime_nsec = ?7, \
                         blake3 = NULL, perceptual_hash = NULL, perceptual_algo = NULL, \
                         quality_score = NULL, quality_sharpness = NULL, quality_exposure = NULL, \
                         quality_pixels = NULL, burst_id = NULL, relation = NULL, \
                         related_path = NULL, capture_time = NULL, camera_make = NULL, \
                         camera_model = NULL, camera_serial = NULL, anchor_hash = NULL WHERE relative_path = ?8",
                        params![
                            sig.size_bytes as i64,
                            sig.device_id.to_string(),
                            sig.file_id.to_string(),
                            sig.mtime_sec,
                            sig.mtime_nsec,
                            sig.ctime_sec,
                            sig.ctime_nsec,
                            &blob[..],
                        ],
                    )
                    .map_err(IndexError::map_sqlite)?;
            }
            None => {
                self.conn
                    .execute(
                        "DELETE FROM media_files WHERE relative_path = ?1",
                        params![&blob[..]],
                    )
                    .map_err(IndexError::map_sqlite)?;
            }
        }
        Ok(())
    }

    /// Cache the blake3 `digest` for `relative_path` together with its current
    /// signature, replacing any existing row for that path. Storing a digest
    /// for an already indexed path also clears any previously stored features,
    /// since the cached content has changed.
    pub fn cache_digest(
        &mut self,
        relative_path: &Path,
        signature: &FileSignature,
        digest: &[u8; 32],
    ) -> Result<(), IndexError> {
        let blob = relative_to_blob(relative_path);
        self.conn
            .execute(
                CACHE_DIGEST_UPSERT_SQL,
                params![
                    &blob[..],
                    signature.size_bytes as i64,
                    signature.device_id.to_string(),
                    signature.file_id.to_string(),
                    signature.mtime_sec,
                    signature.mtime_nsec,
                    signature.ctime_sec,
                    signature.ctime_nsec,
                    &digest[..],
                ],
            )
            .map_err(IndexError::map_sqlite)?;
        Ok(())
    }

    /// Cache many digests in a single transaction.
    pub fn cache_digests_batch(
        &mut self,
        updates: &[(PathBuf, FileSignature, [u8; 32])],
    ) -> Result<(), IndexError> {
        if updates.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction().map_err(IndexError::map_sqlite)?;
        {
            let mut upsert = tx
                .prepare(CACHE_DIGEST_UPSERT_SQL)
                .map_err(IndexError::map_sqlite)?;
            for (path, sig, digest) in updates {
                let blob = relative_to_blob(path);
                upsert
                    .execute(params![
                        &blob[..],
                        sig.size_bytes as i64,
                        sig.device_id.to_string(),
                        sig.file_id.to_string(),
                        sig.mtime_sec,
                        sig.mtime_nsec,
                        sig.ctime_sec,
                        sig.ctime_nsec,
                        &digest[..],
                    ])
                    .map_err(IndexError::map_sqlite)?;
            }
        }
        tx.commit().map_err(IndexError::map_sqlite)?;
        Ok(())
    }

    /// Number of rows currently indexed.
    pub fn count_rows(&self) -> Result<u64, IndexError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM media_files", [], |row| row.get(0))
            .map_err(IndexError::map_sqlite)?;
        Ok(count as u64)
    }
}

// Part 6: stored feature persistence — perceptual hash, quality metrics,
// burst relation fields, and camera anchor metadata carried on indexed media
// rows.

/// Visual, burst, and camera-anchor features persisted for one indexed media
/// file. Every field is optional: files that have not been analyzed carry
/// `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredFeatures {
    /// 64-bit perceptual hash (dHash) of the frame.
    pub perceptual_hash: Option<u64>,
    /// Algorithm identifier that produced [`StoredFeatures::perceptual_hash`].
    pub perceptual_algo: Option<String>,
    /// Composite quality score.
    pub quality_score: Option<f64>,
    /// Sharpness metric (Laplacian variance over the thumbnail).
    pub quality_sharpness: Option<f64>,
    /// Exposure metric (mean luma versus mid-gray).
    pub quality_exposure: Option<f64>,
    /// Total pixel count of the original image.
    pub quality_pixels: Option<u64>,
    /// Burst this frame belongs to, when part of one.
    pub burst_id: Option<String>,
    /// Relation of this frame to its burst (for example `"burst"`).
    pub relation: Option<String>,
    /// Path of the related frame (for example the chosen burst frame),
    /// relative to the destination root.
    pub related_path: Option<PathBuf>,
    /// Capture timestamp recorded by the camera or device, when known.
    pub capture_time: Option<String>,
    /// Camera manufacturer, when known.
    pub camera_make: Option<String>,
    /// Camera model, when known.
    pub camera_model: Option<String>,
    /// Camera serial number, when known.
    pub camera_serial: Option<String>,
    /// 64-bit perceptual hash (dHash) of the original inferred cluster
    /// anchor, distinct from [`StoredFeatures::perceptual_hash`], which is
    /// the hash of the kept frame.
    pub anchor_hash: Option<u64>,
}

impl StoredFeatures {
    /// Build stored features from analyzed visual features. Burst-relation
    /// and camera-anchor fields are left unset; they are filled in by burst
    /// grouping or anchor metadata extraction.
    pub fn from_visual(features: &crate::burst::VisualFeatures) -> Self {
        Self {
            perceptual_hash: Some(features.hash),
            perceptual_algo: Some(crate::burst::PERCEPTUAL_ALGO.to_string()),
            quality_score: Some(features.quality.score),
            quality_sharpness: Some(features.quality.sharpness),
            quality_exposure: Some(features.quality.exposure),
            quality_pixels: Some(features.quality.resolution),
            burst_id: None,
            relation: None,
            related_path: None,
            capture_time: None,
            camera_make: None,
            camera_model: None,
            camera_serial: None,
            anchor_hash: None,
        }
    }
}

/// Anchor metadata for one indexed media file that participates in a burst or
/// similar-frame relation, exposed for burst grouping and anchor selection.
#[derive(Debug, Clone, PartialEq)]
pub struct BurstAnchor {
    pub relative_path: PathBuf,
    pub explicit_burst_id: Option<String>,
    pub relation: Option<String>,
    pub capture_time: Option<String>,
    pub camera_make: Option<String>,
    pub camera_model: Option<String>,
    pub camera_serial: Option<String>,
    pub perceptual_hash: Option<u64>,
    pub anchor_hash: Option<u64>,
    pub quality_score: Option<f64>,
}

/// SELECT statement for burst anchors: rows carrying a stored relation, with
/// the burst and camera-anchor metadata columns.
const SELECT_BURST_ANCHORS_SQL: &str = "\
SELECT relative_path, burst_id, relation, capture_time, camera_make, camera_model, \
 camera_serial, perceptual_hash, anchor_hash, quality_score \
 FROM media_files WHERE relation IS NOT NULL";

/// Tuple layout of the fourteen feature columns of a `media_files` row.
type StoredFeatureTuple = (
    Option<i64>,
    Option<String>,
    Option<f64>,
    Option<f64>,
    Option<f64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<Vec<u8>>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
);

/// Write the fourteen feature columns, keyed on the relative path.
const UPDATE_FEATURES_SQL: &str = "\
UPDATE media_files SET perceptual_hash = ?1, perceptual_algo = ?2, quality_score = ?3, \
 quality_sharpness = ?4, quality_exposure = ?5, quality_pixels = ?6, burst_id = ?7, \
 relation = ?8, related_path = ?9, capture_time = ?10, camera_make = ?11, \
 camera_model = ?12, camera_serial = ?13, anchor_hash = ?14 \
 WHERE relative_path = ?15";

/// Read the fourteen feature columns for one relative path.
const SELECT_FEATURES_SQL: &str = "\
SELECT perceptual_hash, perceptual_algo, quality_score, quality_sharpness, \
 quality_exposure, quality_pixels, burst_id, relation, related_path, \
 capture_time, camera_make, camera_model, camera_serial, anchor_hash \
 FROM media_files WHERE relative_path = ?1";

impl Index {
    /// Persist `features` for `relative_path`. The perceptual hash is stored
    /// as a bit-cast signed integer; a pixel count that does not fit a SQLite
    /// integer is rejected. Updating an unindexed path is a no-op.
    pub fn update_features(
        &mut self,
        relative_path: &Path,
        features: &StoredFeatures,
    ) -> Result<(), IndexError> {
        let pixels = match features.quality_pixels {
            Some(pixels) => Some(
                i64::try_from(pixels)
                    .map_err(|_| IndexError::Sqlite("quality pixel count out of range".into()))?,
            ),
            None => None,
        };
        let blob = relative_to_blob(relative_path);
        self.conn
            .execute(
                UPDATE_FEATURES_SQL,
                params![
                    features.perceptual_hash.map(|h| h as i64),
                    features.perceptual_algo,
                    features.quality_score,
                    features.quality_sharpness,
                    features.quality_exposure,
                    pixels,
                    features.burst_id,
                    features.relation,
                    features.related_path.as_deref().map(relative_to_blob),
                    features.capture_time,
                    features.camera_make,
                    features.camera_model,
                    features.camera_serial,
                    features.anchor_hash.map(|h| h as i64),
                    &blob[..],
                ],
            )
            .map_err(IndexError::map_sqlite)?;
        Ok(())
    }

    /// Read the stored features for `relative_path`, or `None` when that
    /// path is not indexed. A negative stored pixel count is corruption.
    pub fn features_for_path(
        &self,
        relative_path: &Path,
    ) -> Result<Option<StoredFeatures>, IndexError> {
        let blob = relative_to_blob(relative_path);
        let row: Option<StoredFeatureTuple> = self
            .conn
            .query_row(SELECT_FEATURES_SQL, params![&blob[..]], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                ))
            })
            .optional()
            .map_err(IndexError::map_sqlite)?;
        let Some((
            perceptual_hash,
            perceptual_algo,
            quality_score,
            quality_sharpness,
            quality_exposure,
            quality_pixels,
            burst_id,
            relation,
            related_path,
            capture_time,
            camera_make,
            camera_model,
            camera_serial,
            anchor_hash,
        )) = row
        else {
            return Ok(None);
        };
        let quality_pixels = match quality_pixels {
            Some(pixels) => Some(u64::try_from(pixels).map_err(|_| IndexError::Corrupt)?),
            None => None,
        };
        Ok(Some(StoredFeatures {
            perceptual_hash: perceptual_hash.map(|h| h as u64),
            perceptual_algo,
            quality_score,
            quality_sharpness,
            quality_exposure,
            quality_pixels,
            burst_id,
            relation,
            related_path: related_path.map(relative_from_blob),
            capture_time,
            camera_make,
            camera_model,
            camera_serial,
            anchor_hash: anchor_hash.map(|h| h as u64),
        }))
    }

    /// Anchors for every indexed row that carries a stored relation, sorted
    /// deterministically by native relative-path bytes.
    pub fn burst_anchors(&self) -> Result<Vec<BurstAnchor>, IndexError> {
        let mut stmt = self
            .conn
            .prepare(SELECT_BURST_ANCHORS_SQL)
            .map_err(IndexError::map_sqlite)?;
        let mut anchors = stmt
            .query_map([], |row| {
                let mut anchor = BurstAnchor {
                    relative_path: relative_from_blob(row.get::<_, Vec<u8>>(0)?),
                    explicit_burst_id: None,
                    relation: None,
                    capture_time: None,
                    camera_make: None,
                    camera_model: None,
                    camera_serial: None,
                    perceptual_hash: None,
                    anchor_hash: None,
                    quality_score: None,
                };
                anchor.explicit_burst_id = row.get(1)?;
                anchor.relation = row.get(2)?;
                anchor.capture_time = row.get(3)?;
                anchor.camera_make = row.get(4)?;
                anchor.camera_model = row.get(5)?;
                anchor.camera_serial = row.get(6)?;
                anchor.perceptual_hash = row.get::<_, Option<i64>>(7)?.map(|h| h as u64);
                anchor.anchor_hash = row.get::<_, Option<i64>>(8)?.map(|h| h as u64);
                anchor.quality_score = row.get(9)?;
                Ok(anchor)
            })
            .map_err(IndexError::map_sqlite)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(IndexError::map_sqlite)?;
        anchors.sort_by_key(|a| path_to_bytes(&a.relative_path));
        Ok(anchors)
    }
}

#[cfg(test)]
mod test_support {
    use super::*;

    pub fn sig(size: u64, mtime: i64, ctime: i64) -> FileSignature {
        FileSignature {
            size_bytes: size,
            device_id: 1,
            file_id: 2,
            mtime_sec: mtime,
            mtime_nsec: 0,
            ctime_sec: ctime,
            ctime_nsec: 0,
        }
    }

    pub fn entry(path: &str, s: FileSignature) -> crate::scan::DestinationEntry {
        crate::scan::DestinationEntry {
            relative_path: PathBuf::from(path),
            signature: s,
        }
    }
}

#[cfg(test)]
mod tests_state {
    use super::*;
    use crate::test_support::{symlink_dir, symlink_file};

    #[test]
    fn paths_and_blob_roundtrip() {
        let dest = Path::new("/tmp/x");
        assert!(state_dir(dest).ends_with(STATE_DIR_NAME));
        assert_eq!(index_path(dest), state_dir(dest).join(INDEX_FILE_NAME));
        assert_eq!(lock_path(dest), state_dir(dest).join(LOCK_FILE_NAME));
        assert_eq!(relative_to_blob(Path::new("a/b.jpg")), b"a/b.jpg".to_vec());
        let plain = PathBuf::from("a/b.jpg");
        assert_eq!(relative_from_blob(relative_to_blob(&plain)), plain);
        // Unix paths are arbitrary byte strings and must roundtrip through
        // the blob encoding byte-for-byte, even when the bytes are not
        // valid UTF-8.
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let raw: Vec<u8> = vec![b'b', 0xff, b'.'];
            let non_utf8 = PathBuf::from(OsString::from_vec(raw.clone()));
            assert_eq!(crate::platform_path::path_to_bytes(&non_utf8), raw);
            assert_eq!(relative_from_blob(relative_to_blob(&non_utf8)), non_utf8);
        }
        // Windows paths are UTF-16 sequences that may contain unpaired
        // surrogate code units. U+D800 is stored as its 3-byte WTF-8 form
        // 0xED 0xA0 0x80 and must roundtrip losslessly.
        #[cfg(windows)]
        {
            let raw: Vec<u8> = vec![b'b', 0xED, 0xA0, 0x80, b'.'];
            let path = crate::platform_path::path_from_bytes(&raw);
            assert_eq!(crate::platform_path::path_to_bytes(&path), raw);
            assert_eq!(relative_from_blob(relative_to_blob(&path)), path);
        }
    }

    #[test]
    fn error_codes_and_map_sqlite() {
        assert_eq!(IndexError::Corrupt.code(), "INDEX_CORRUPT");
        assert_eq!(
            IndexError::UnsupportedSchema(3).code(),
            "INDEX_SCHEMA_UNSUPPORTED"
        );
        assert_eq!(
            IndexError::PlatformMismatch {
                found: "windows".to_owned(),
                expected: "unix",
            }
            .code(),
            "INDEX_PLATFORM_MISMATCH"
        );
        assert_eq!(IndexError::Busy.code(), "INDEX_BUSY");
        assert_eq!(IndexError::Locked.code(), "DESTINATION_LOCKED");
        assert_eq!(
            IndexError::UnsafeState("x".to_owned()).code(),
            "STATE_DIR_UNSAFE"
        );
        assert_eq!(IndexError::Io("x".to_owned()).code(), "INDEX_IO");
        assert_eq!(IndexError::Sqlite("x".to_owned()).code(), "INDEX_ERROR");
        let map = |c: i32| {
            IndexError::map_sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(c),
                None,
            ))
        };
        assert!(matches!(map(5), IndexError::Busy));
        assert!(matches!(map(6), IndexError::Busy));
        assert!(matches!(map(11), IndexError::Corrupt));
        assert!(matches!(map(26), IndexError::Corrupt));
        assert!(matches!(map(1), IndexError::Sqlite(_)));
    }

    #[test]
    fn validate_state_dir_cases() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        assert!(validate_state_dir(dest).is_ok());
        fs::create_dir(state_dir(dest)).unwrap();
        assert!(validate_state_dir(dest).is_ok());
        for name in [
            LOCK_FILE_NAME,
            INDEX_FILE_NAME,
            "index.sqlite3-journal",
            "index.sqlite3.corrupt.123",
            // FAT32/exFAT sidecar and junk names are tolerated as regular files.
            "._lock",
            "._index.sqlite3",
            "._index.sqlite3-journal",
            "._index.sqlite3.corrupt.123",
            ".DS_Store",
        ] {
            fs::write(state_dir(dest).join(name), b"").unwrap();
        }
        assert!(validate_state_dir(dest).is_ok());
        fs::write(state_dir(dest).join("other"), b"").unwrap();
        assert!(matches!(
            validate_state_dir(dest),
            Err(IndexError::UnsafeState(_))
        ));
        fs::remove_file(state_dir(dest).join("other")).unwrap();
        fs::create_dir(state_dir(dest).join("sub")).unwrap();
        assert!(matches!(
            validate_state_dir(dest),
            Err(IndexError::UnsafeState(_))
        ));
        fs::remove_dir(state_dir(dest).join("sub")).unwrap();
        symlink_file(
            &state_dir(dest).join(INDEX_FILE_NAME),
            &state_dir(dest).join("link"),
        );
        assert!(matches!(
            validate_state_dir(dest),
            Err(IndexError::UnsafeState(_))
        ));
        fs::remove_file(state_dir(dest).join("link")).unwrap();
        // Ignored-name directories and symlinks are still rejected even though
        // ignored-name regular files are allowed.
        fs::create_dir(state_dir(dest).join("._evil")).unwrap();
        assert!(matches!(
            validate_state_dir(dest),
            Err(IndexError::UnsafeState(_))
        ));
        fs::remove_dir(state_dir(dest).join("._evil")).unwrap();
        symlink_file(
            &state_dir(dest).join(INDEX_FILE_NAME),
            &state_dir(dest).join("._link"),
        );
        assert!(matches!(
            validate_state_dir(dest),
            Err(IndexError::UnsafeState(_))
        ));
        fs::remove_file(state_dir(dest).join("._link")).unwrap();
        assert!(validate_state_dir(dest).is_ok());

        let tmp2 = tempfile::tempdir().unwrap();
        fs::write(state_dir(tmp2.path()), b"").unwrap();
        assert!(matches!(
            validate_state_dir(tmp2.path()),
            Err(IndexError::UnsafeState(_))
        ));

        let tmp3 = tempfile::tempdir().unwrap();
        let real = tmp3.path().join("real");
        fs::create_dir(&real).unwrap();
        symlink_dir(&real, &state_dir(tmp3.path()));
        assert!(matches!(
            validate_state_dir(tmp3.path()),
            Err(IndexError::UnsafeState(_))
        ));
    }

    #[test]
    fn ensure_state_dir_cases() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        assert_eq!(ensure_state_dir(dest).unwrap(), state_dir(dest));
        assert!(state_dir(dest).is_dir());
        assert!(ensure_state_dir(dest).is_ok());

        let tmp2 = tempfile::tempdir().unwrap();
        fs::write(state_dir(tmp2.path()), b"").unwrap();
        assert!(matches!(
            ensure_state_dir(tmp2.path()),
            Err(IndexError::UnsafeState(_))
        ));

        let tmp3 = tempfile::tempdir().unwrap();
        let real = tmp3.path().join("real");
        fs::create_dir(&real).unwrap();
        symlink_dir(&real, &state_dir(tmp3.path()));
        assert!(matches!(
            ensure_state_dir(tmp3.path()),
            Err(IndexError::UnsafeState(_))
        ));
    }

    #[test]
    fn lock_contention_error_detection() {
        // WouldBlock always signals lock contention, on every platform.
        assert!(is_lock_contention_error(&std::io::Error::from(
            std::io::ErrorKind::WouldBlock
        )));
        // An unrelated raw error code (e.g. EIO/ERROR_ACCESS_DENIED) is not
        // lock contention and must stay an I/O error.
        assert!(!is_lock_contention_error(
            &std::io::Error::from_raw_os_error(5)
        ));
        // Unix fs2 surfaces lock contention as raw EWOULDBLOCK (35).
        #[cfg(unix)]
        assert!(is_lock_contention_error(
            &std::io::Error::from_raw_os_error(35)
        ));
        // Windows reports ERROR_SHARING_VIOLATION (32) or
        // ERROR_LOCK_VIOLATION (33) for a locked destination file.
        #[cfg(windows)]
        {
            assert!(is_lock_contention_error(
                &std::io::Error::from_raw_os_error(32)
            ));
            assert!(is_lock_contention_error(
                &std::io::Error::from_raw_os_error(33)
            ));
        }
    }
}

#[cfg(test)]
mod tests_lock {
    use super::*;
    use crate::test_support::symlink_dir;

    #[test]
    fn lock_is_exclusive_and_released() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let lock = acquire_lock(dest).unwrap();
        assert_eq!(lock.path(), lock_path(dest));
        assert!(lock_path(dest).exists());
        assert!(state_dir(dest).is_dir());
        assert!(matches!(acquire_lock(dest), Err(IndexError::Locked)));
        drop(lock);
        assert!(acquire_lock(dest).is_ok());
    }

    #[test]
    fn lock_rejects_unsafe_state() {
        let other = tempfile::tempdir().unwrap();

        let tmp = tempfile::tempdir().unwrap();
        symlink_dir(other.path(), &state_dir(tmp.path()));
        assert!(matches!(
            acquire_lock(tmp.path()),
            Err(IndexError::UnsafeState(_))
        ));

        let tmp2 = tempfile::tempdir().unwrap();
        let dir = state_dir(tmp2.path());
        fs::create_dir(&dir).unwrap();
        symlink_dir(other.path(), &dir.join(LOCK_FILE_NAME));
        assert!(matches!(
            acquire_lock(tmp2.path()),
            Err(IndexError::UnsafeState(_))
        ));
    }
}

#[cfg(test)]
mod tests_open {
    use super::*;

    fn raw_user_version(path: &Path) -> i64 {
        let conn = Connection::open(path).unwrap();
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn in_memory_index_starts_empty() {
        let idx = Index::open_in_memory().unwrap();
        assert!(idx.is_in_memory());
        assert_eq!(idx.path(), None);
        assert_eq!(idx.count_rows().unwrap(), 0);
    }

    #[test]
    fn persistent_fresh_creates_schema_and_reopens() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let idx = Index::open_persistent(dest, false).unwrap();
        assert!(!idx.is_in_memory());
        assert_eq!(idx.path(), Some(index_path(dest).as_path()));
        assert!(
            index_path(dest).is_file() && state_dir(dest).is_dir() && !lock_path(dest).exists()
        );
        assert_eq!(idx.count_rows().unwrap(), 0);
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        let conn = Connection::open(index_path(dest)).unwrap();
        let table: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='media_files'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let hash_index: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='media_files_size_hash'", [], |row| row.get(0)).unwrap();
        assert_eq!(table, 1);
        assert_eq!(hash_index, 1);
        let mut stmt = conn.prepare("PRAGMA table_info(media_files)").unwrap();
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            columns,
            V4_COLUMNS.iter().map(|c| c.to_string()).collect::<Vec<_>>()
        );
        drop(stmt);
        let platform: String = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key = 'platform'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(platform, current_platform());
        drop(conn);
        assert_eq!(
            Index::open_persistent(dest, false)
                .unwrap()
                .count_rows()
                .unwrap(),
            0
        );
    }

    #[test]
    fn zero_byte_index_is_initialized() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        fs::write(index_path(dest), b"").unwrap();
        let idx = Index::open_persistent(dest, false).unwrap();
        assert_eq!(idx.count_rows().unwrap(), 0);
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
    }

    #[test]
    fn unsupported_schema_never_recovered() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        let conn = Connection::open(index_path(dest)).unwrap();
        conn.execute_batch("PRAGMA user_version = 6;").unwrap();
        drop(conn);
        for rebuild in [false, true] {
            assert!(matches!(
                Index::open_persistent(dest, rebuild),
                Err(IndexError::UnsupportedSchema(6))
            ));
        }
        assert!(index_path(dest).exists());
        let names: Vec<String> = fs::read_dir(state_dir(dest))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names
            .iter()
            .all(|n| !n.starts_with("index.sqlite3.corrupt.")));
        assert!(validate_state_dir(dest).is_ok());
    }

    #[test]
    fn schema_mismatch_is_corrupt() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        let conn = Connection::open(index_path(dest)).unwrap();
        conn.execute_batch("CREATE TABLE media_files (x INTEGER); PRAGMA user_version = 1;")
            .unwrap();
        drop(conn);
        let before = fs::read(index_path(dest)).unwrap();
        assert!(matches!(
            Index::open_persistent(dest, false),
            Err(IndexError::Corrupt)
        ));
        assert_eq!(fs::read(index_path(dest)).unwrap(), before);
    }

    #[test]
    fn corrupt_db_without_rebuild_fails_and_with_rebuild_backs_up() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        let original = b"this is not a sqlite database".to_vec();
        fs::write(index_path(dest), &original).unwrap();
        assert!(matches!(
            Index::open_persistent(dest, false),
            Err(IndexError::Corrupt)
        ));
        assert_eq!(fs::read(index_path(dest)).unwrap(), original);
        let idx = Index::open_persistent(dest, true).unwrap();
        assert_eq!(idx.count_rows().unwrap(), 0);
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        let backups: Vec<PathBuf> = fs::read_dir(state_dir(dest))
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with("index.sqlite3.corrupt.")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), original);
        assert!(validate_state_dir(dest).is_ok());
    }

    #[test]
    fn migrates_v1_database_to_v3_preserving_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        {
            let conn = Connection::open(index_path(dest)).unwrap();
            conn.execute_batch(
                "CREATE TABLE media_files (
                    relative_path BLOB NOT NULL PRIMARY KEY,
                    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
                    device_id TEXT NOT NULL,
                    file_id TEXT NOT NULL,
                    mtime_sec INTEGER NOT NULL,
                    mtime_nsec INTEGER NOT NULL CHECK (mtime_nsec >= 0 AND mtime_nsec <= 999999999),
                    ctime_sec INTEGER NOT NULL,
                    ctime_nsec INTEGER NOT NULL CHECK (ctime_nsec >= 0 AND ctime_nsec <= 999999999),
                    blake3 BLOB CHECK (blake3 IS NULL OR length(blake3) = 32)
                );
                CREATE INDEX media_files_size_hash ON media_files (size_bytes, blake3);
                PRAGMA user_version = 1;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_files (relative_path, size_bytes, device_id, file_id, \
                 mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3) \
                 VALUES (?1, 100, '1', '2', 1, 2, 3, 4, ?2)",
                rusqlite::params![&b"clip.mov"[..], &[7u8; 32][..]],
            )
            .unwrap();
        }
        // Legacy v1-v4 indexes predate the platform marker and were only
        // ever produced by Unix builds. A Windows build refuses the foreign
        // index on both open paths before any migration touches the file.
        if cfg!(windows) {
            for rebuild in [false, true] {
                match Index::open_persistent(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
                match open_for_dry_run(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
            }
            // The refusal leaves the legacy database untouched: the schema
            // version is unchanged and no index_meta table was created.
            assert_eq!(raw_user_version(&index_path(dest)), 1);
            let conn = Connection::open(index_path(dest)).unwrap();
            let has_meta: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='index_meta'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(has_meta, 0);
            return;
        }
        let idx = Index::open_persistent(dest, false).unwrap();
        let row = idx.row_for_path(Path::new("clip.mov")).unwrap().unwrap();
        assert_eq!(row.relative_path, PathBuf::from("clip.mov"));
        assert_eq!(
            row.signature,
            FileSignature {
                size_bytes: 100,
                device_id: 1,
                file_id: 2,
                mtime_sec: 1,
                mtime_nsec: 2,
                ctime_sec: 3,
                ctime_nsec: 4,
            }
        );
        assert_eq!(row.digest, Some([7u8; 32]));
        // The migrated row exists, but carries no features or anchor metadata.
        assert_eq!(
            idx.features_for_path(Path::new("clip.mov")).unwrap(),
            Some(StoredFeatures::default())
        );
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        let conn = Connection::open(index_path(dest)).unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(media_files)").unwrap();
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            columns,
            V4_COLUMNS.iter().map(|c| c.to_string()).collect::<Vec<_>>()
        );
        drop(stmt);
        let platform: String = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key = 'platform'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(platform, "unix");
        drop(conn);
        assert!(validate_state_dir(dest).is_ok());
    }

    #[test]
    fn migrates_v2_database_to_v3_preserving_features() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        {
            let conn = Connection::open(index_path(dest)).unwrap();
            conn.execute_batch(
                "CREATE TABLE media_files (
                    relative_path BLOB NOT NULL PRIMARY KEY,
                    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
                    device_id TEXT NOT NULL,
                    file_id TEXT NOT NULL,
                    mtime_sec INTEGER NOT NULL,
                    mtime_nsec INTEGER NOT NULL CHECK (mtime_nsec >= 0 AND mtime_nsec <= 999999999),
                    ctime_sec INTEGER NOT NULL,
                    ctime_nsec INTEGER NOT NULL CHECK (ctime_nsec >= 0 AND ctime_nsec <= 999999999),
                    blake3 BLOB CHECK (blake3 IS NULL OR length(blake3) = 32),
                    perceptual_hash INTEGER,
                    perceptual_algo TEXT,
                    quality_score REAL,
                    quality_sharpness REAL,
                    quality_exposure REAL,
                    quality_pixels INTEGER,
                    burst_id TEXT,
                    relation TEXT,
                    related_path BLOB
                );
                CREATE INDEX media_files_size_hash ON media_files (size_bytes, blake3);
                PRAGMA user_version = 2;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_files (relative_path, size_bytes, device_id, file_id, \
                 mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3, perceptual_hash, \
                 perceptual_algo, quality_score, quality_sharpness, quality_exposure, \
                 quality_pixels, burst_id, relation, related_path) \
                 VALUES (?1, 100, '1', '2', 1, 2, 3, 4, ?2, 4660, 'dhash64-v1', 1.5, 2.0, \
                 0.8, 100, 'bid', 'burst', ?3)",
                rusqlite::params![&b"clip.mov"[..], &[7u8; 32][..], &b"kept.jpg"[..],],
            )
            .unwrap();
        }
        // Legacy v1-v4 indexes predate the platform marker and were only
        // ever produced by Unix builds. A Windows build refuses the foreign
        // index on both open paths before any migration touches the file.
        if cfg!(windows) {
            for rebuild in [false, true] {
                match Index::open_persistent(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
                match open_for_dry_run(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
            }
            // The refusal leaves the legacy database untouched: the schema
            // version is unchanged and no index_meta table was created.
            assert_eq!(raw_user_version(&index_path(dest)), 2);
            let conn = Connection::open(index_path(dest)).unwrap();
            let has_meta: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='index_meta'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(has_meta, 0);
            return;
        }
        let idx = Index::open_persistent(dest, false).unwrap();
        let row = idx.row_for_path(Path::new("clip.mov")).unwrap().unwrap();
        assert_eq!(row.digest, Some([7u8; 32]));
        assert_eq!(
            idx.features_for_path(Path::new("clip.mov")).unwrap(),
            Some(StoredFeatures {
                perceptual_hash: Some(4660),
                perceptual_algo: Some("dhash64-v1".into()),
                quality_score: Some(1.5),
                quality_sharpness: Some(2.0),
                quality_exposure: Some(0.8),
                quality_pixels: Some(100),
                burst_id: Some("bid".into()),
                relation: Some("burst".into()),
                related_path: Some(PathBuf::from("kept.jpg")),
                capture_time: None,
                camera_make: None,
                camera_model: None,
                camera_serial: None,
                anchor_hash: None,
            })
        );
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        let conn = Connection::open(index_path(dest)).unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(media_files)").unwrap();
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            columns,
            V4_COLUMNS.iter().map(|c| c.to_string()).collect::<Vec<_>>()
        );
        drop(stmt);
        let platform: String = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key = 'platform'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(platform, "unix");
        drop(conn);
        assert!(validate_state_dir(dest).is_ok());
    }

    #[test]
    fn migrates_v3_database_to_v4_preserving_features() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        {
            let conn = Connection::open(index_path(dest)).unwrap();
            conn.execute_batch(
                "CREATE TABLE media_files (
                    relative_path BLOB NOT NULL PRIMARY KEY,
                    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
                    device_id TEXT NOT NULL,
                    file_id TEXT NOT NULL,
                    mtime_sec INTEGER NOT NULL,
                    mtime_nsec INTEGER NOT NULL CHECK (mtime_nsec >= 0 AND mtime_nsec <= 999999999),
                    ctime_sec INTEGER NOT NULL,
                    ctime_nsec INTEGER NOT NULL CHECK (ctime_nsec >= 0 AND ctime_nsec <= 999999999),
                    blake3 BLOB CHECK (blake3 IS NULL OR length(blake3) = 32),
                    perceptual_hash INTEGER,
                    perceptual_algo TEXT,
                    quality_score REAL,
                    quality_sharpness REAL,
                    quality_exposure REAL,
                    quality_pixels INTEGER,
                    burst_id TEXT,
                    relation TEXT,
                    related_path BLOB,
                    capture_time TEXT,
                    camera_make TEXT,
                    camera_model TEXT,
                    camera_serial TEXT
                );
                CREATE INDEX media_files_size_hash ON media_files (size_bytes, blake3);
                PRAGMA user_version = 3;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_files (relative_path, size_bytes, device_id, file_id, \
                 mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3, perceptual_hash, \
                 perceptual_algo, quality_score, quality_sharpness, quality_exposure, \
                 quality_pixels, burst_id, relation, related_path, capture_time, camera_make, \
                 camera_model, camera_serial) \
                 VALUES (?1, 100, '1', '2', 1, 2, 3, 4, ?2, 4660, 'dhash64-v1', 1.5, 2.0, \
                 0.8, 100, 'bid', 'burst', ?3, '2026-05-01T12:00:00Z', 'ACME', 'Model X', \
                 'SN-123')",
                rusqlite::params![&b"clip.mov"[..], &[7u8; 32][..], &b"kept.jpg"[..]],
            )
            .unwrap();
        }
        // Legacy v1-v4 indexes predate the platform marker and were only
        // ever produced by Unix builds. A Windows build refuses the foreign
        // index on both open paths before any migration touches the file.
        if cfg!(windows) {
            for rebuild in [false, true] {
                match Index::open_persistent(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
                match open_for_dry_run(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
            }
            // The refusal leaves the legacy database untouched: the schema
            // version is unchanged and no index_meta table was created.
            assert_eq!(raw_user_version(&index_path(dest)), 3);
            let conn = Connection::open(index_path(dest)).unwrap();
            let has_meta: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='index_meta'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(has_meta, 0);
            return;
        }
        let idx = Index::open_persistent(dest, false).unwrap();
        let row = idx.row_for_path(Path::new("clip.mov")).unwrap().unwrap();
        assert_eq!(row.digest, Some([7u8; 32]));
        // The migrated row keeps its features; anchor_hash starts out NULL.
        assert_eq!(
            idx.features_for_path(Path::new("clip.mov")).unwrap(),
            Some(StoredFeatures {
                perceptual_hash: Some(4660),
                perceptual_algo: Some("dhash64-v1".into()),
                quality_score: Some(1.5),
                quality_sharpness: Some(2.0),
                quality_exposure: Some(0.8),
                quality_pixels: Some(100),
                burst_id: Some("bid".into()),
                relation: Some("burst".into()),
                related_path: Some(PathBuf::from("kept.jpg")),
                capture_time: Some("2026-05-01T12:00:00Z".into()),
                camera_make: Some("ACME".into()),
                camera_model: Some("Model X".into()),
                camera_serial: Some("SN-123".into()),
                anchor_hash: None,
            })
        );
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        let conn = Connection::open(index_path(dest)).unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(media_files)").unwrap();
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            columns,
            V4_COLUMNS.iter().map(|c| c.to_string()).collect::<Vec<_>>()
        );
        drop(stmt);
        let platform: String = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key = 'platform'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(platform, "unix");
        drop(conn);
        assert!(validate_state_dir(dest).is_ok());
    }

    #[test]
    fn migrates_v4_database_to_v5_stamping_platform_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        {
            let conn = Connection::open(index_path(dest)).unwrap();
            conn.execute_batch(
                "CREATE TABLE media_files (
                    relative_path BLOB NOT NULL PRIMARY KEY,
                    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
                    device_id TEXT NOT NULL,
                    file_id TEXT NOT NULL,
                    mtime_sec INTEGER NOT NULL,
                    mtime_nsec INTEGER NOT NULL CHECK (mtime_nsec >= 0 AND mtime_nsec <= 999999999),
                    ctime_sec INTEGER NOT NULL,
                    ctime_nsec INTEGER NOT NULL CHECK (ctime_nsec >= 0 AND ctime_nsec <= 999999999),
                    blake3 BLOB CHECK (blake3 IS NULL OR length(blake3) = 32),
                    perceptual_hash INTEGER,
                    perceptual_algo TEXT,
                    quality_score REAL,
                    quality_sharpness REAL,
                    quality_exposure REAL,
                    quality_pixels INTEGER,
                    burst_id TEXT,
                    relation TEXT,
                    related_path BLOB,
                    capture_time TEXT,
                    camera_make TEXT,
                    camera_model TEXT,
                    camera_serial TEXT,
                    anchor_hash INTEGER
                );
                CREATE INDEX media_files_size_hash ON media_files (size_bytes, blake3);
                PRAGMA user_version = 4;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO media_files (relative_path, size_bytes, device_id, file_id, \
                 mtime_sec, mtime_nsec, ctime_sec, ctime_nsec, blake3, anchor_hash) \
                 VALUES (?1, 100, '1', '2', 1, 2, 3, 4, ?2, 4660)",
                rusqlite::params![&b"clip.mov"[..], &[7u8; 32][..]],
            )
            .unwrap();
        }
        // Legacy v1-v4 indexes predate the platform marker and were only
        // ever produced by Unix builds. A Windows build refuses the foreign
        // index on both open paths before any migration touches the file.
        if cfg!(windows) {
            for rebuild in [false, true] {
                match Index::open_persistent(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
                match open_for_dry_run(dest, rebuild) {
                    Err(IndexError::PlatformMismatch { found, expected }) => {
                        assert_eq!(found, "unix");
                        assert_eq!(expected, "windows");
                    }
                    Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                    Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
                }
            }
            // The refusal leaves the legacy database untouched: the schema
            // version is unchanged and no index_meta table was created.
            assert_eq!(raw_user_version(&index_path(dest)), 4);
            let conn = Connection::open(index_path(dest)).unwrap();
            let has_meta: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='index_meta'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(has_meta, 0);
            return;
        }
        let idx = Index::open_persistent(dest, false).unwrap();
        let row = idx.row_for_path(Path::new("clip.mov")).unwrap().unwrap();
        assert_eq!(row.relative_path, PathBuf::from("clip.mov"));
        assert_eq!(row.digest, Some([7u8; 32]));
        // The migrated row keeps its anchor hash; every other feature stays
        // NULL because the legacy schema never stored them.
        assert_eq!(
            idx.features_for_path(Path::new("clip.mov")).unwrap(),
            Some(StoredFeatures {
                anchor_hash: Some(4660),
                ..StoredFeatures::default()
            })
        );
        drop(idx);
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        let conn = Connection::open(index_path(dest)).unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(media_files)").unwrap();
        let columns = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            columns,
            V4_COLUMNS.iter().map(|c| c.to_string()).collect::<Vec<_>>()
        );
        drop(stmt);
        // The v4-to-v5 migration stamps the Unix marker: legacy indexes were
        // only ever produced by Unix builds.
        let platform: String = conn
            .query_row(
                "SELECT value FROM index_meta WHERE key = 'platform'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(platform, "unix");
        drop(conn);
        assert!(validate_state_dir(dest).is_ok());
    }

    #[test]
    fn foreign_platform_index_is_refused_without_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let idx = Index::open_persistent(dest, false).unwrap();
        drop(idx);
        // Rewrite the marker to a platform other than the one running this
        // build; both open paths must refuse the index fail-closed, even
        // with rebuild set (rebuild only covers Corrupt indexes).
        let foreign = if current_platform() == "unix" {
            "windows"
        } else {
            "unix"
        };
        let conn = Connection::open(index_path(dest)).unwrap();
        conn.execute(
            "UPDATE index_meta SET value = ?1 WHERE key = 'platform'",
            rusqlite::params![foreign],
        )
        .unwrap();
        drop(conn);
        let before = fs::read(index_path(dest)).unwrap();
        for rebuild in [false, true] {
            match Index::open_persistent(dest, rebuild) {
                Err(IndexError::PlatformMismatch { found, expected }) => {
                    assert_eq!(found, foreign);
                    assert_eq!(expected, current_platform());
                }
                Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
            }
            match open_for_dry_run(dest, rebuild) {
                Err(IndexError::PlatformMismatch { found, expected }) => {
                    assert_eq!(found, foreign);
                    assert_eq!(expected, current_platform());
                }
                Ok(_) => panic!("expected PlatformMismatch, got a usable index"),
                Err(other) => panic!("expected PlatformMismatch, got {other:?}"),
            }
        }
        // Refusal never touches the index: same bytes, no rebuild backup.
        assert_eq!(fs::read(index_path(dest)).unwrap(), before);
        assert!(validate_state_dir(dest).is_ok());
        let names: Vec<String> = fs::read_dir(state_dir(dest))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names
            .iter()
            .all(|n| !n.starts_with("index.sqlite3.corrupt.")));
        assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
    }

    #[test]
    fn v5_platform_marker_corruption_is_corrupt_and_rebuildable() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let idx = Index::open_persistent(dest, false).unwrap();
        drop(idx);
        // An invalid marker value is corruption on both open paths.
        for value in ["", "banana"] {
            let conn = Connection::open(index_path(dest)).unwrap();
            conn.execute(
                "UPDATE index_meta SET value = ?1 WHERE key = 'platform'",
                rusqlite::params![value],
            )
            .unwrap();
            drop(conn);
            assert!(matches!(
                Index::open_persistent(dest, false),
                Err(IndexError::Corrupt)
            ));
            assert!(matches!(
                open_for_dry_run(dest, false),
                Err(IndexError::Corrupt)
            ));
            // Corrupt indexes are recoverable with rebuild: the index is
            // backed up and re-created with a fresh valid marker.
            let idx = Index::open_persistent(dest, true).unwrap();
            assert_eq!(idx.count_rows().unwrap(), 0);
            drop(idx);
            assert_eq!(raw_user_version(&index_path(dest)), SCHEMA_VERSION);
        }
        // A v5 index missing the marker row is corrupt as well.
        let conn = Connection::open(index_path(dest)).unwrap();
        conn.execute("DELETE FROM index_meta WHERE key = 'platform'", [])
            .unwrap();
        drop(conn);
        assert!(matches!(
            Index::open_persistent(dest, false),
            Err(IndexError::Corrupt)
        ));
        // A v5 index without the index_meta table is corrupt too; rebuild
        // recovers it and a dry run degrades to in-memory.
        let idx = Index::open_persistent(dest, true).unwrap();
        drop(idx);
        let conn = Connection::open(index_path(dest)).unwrap();
        conn.execute_batch("DROP TABLE index_meta;").unwrap();
        drop(conn);
        assert!(matches!(
            Index::open_persistent(dest, false),
            Err(IndexError::Corrupt)
        ));
        assert!(matches!(
            open_for_dry_run(dest, false),
            Err(IndexError::Corrupt)
        ));
        let dry = open_for_dry_run(dest, true).unwrap();
        assert!(dry.is_in_memory());
        assert_eq!(dry.count_rows().unwrap(), 0);
    }
}

#[cfg(test)]
mod tests_reconcile {
    use super::test_support::{entry, sig};
    use super::*;

    #[test]
    fn reconcile_inserts_reuses_invalidates_removes() {
        let mut idx = Index::open_in_memory().unwrap();
        let entries = vec![
            entry("a.jpg", sig(100, 1, 3)),
            entry("b.jpg", sig(200, 2, 4)),
        ];
        let stats = idx.reconcile(&entries, false).unwrap();
        assert_eq!(
            stats,
            RefreshStats {
                inspected: 2,
                inserted: 2,
                invalidated: 0,
                removed: 0,
                cached_digests_reused: 0
            }
        );
        assert_eq!(idx.count_rows().unwrap(), 2);
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 1, 3), &[1u8; 32])
            .unwrap();
        let stats = idx.reconcile(&entries, false).unwrap();
        assert_eq!(
            stats,
            RefreshStats {
                inspected: 2,
                inserted: 0,
                invalidated: 0,
                removed: 0,
                cached_digests_reused: 1
            }
        );
        let entries = vec![
            entry("a.jpg", sig(100, 1, 9)),
            entry("c.jpg", sig(300, 5, 6)),
        ];
        let stats = idx.reconcile(&entries, false).unwrap();
        assert_eq!(
            stats,
            RefreshStats {
                inspected: 2,
                inserted: 1,
                invalidated: 1,
                removed: 1,
                cached_digests_reused: 0
            }
        );
        assert_eq!(idx.count_rows().unwrap(), 2);
        assert_eq!(
            idx.row_for_path(Path::new("a.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            None
        );
        assert!(idx.row_for_path(Path::new("b.jpg")).unwrap().is_none());
        assert!(idx.row_for_path(Path::new("c.jpg")).unwrap().is_some());
    }

    #[test]
    fn clear_first_discards_rows_and_digests() {
        let mut idx = Index::open_in_memory().unwrap();
        let stats = idx
            .reconcile(&[entry("a.jpg", sig(1, 1, 1))], false)
            .unwrap();
        assert_eq!(stats.inserted, 1);
        idx.cache_digest(Path::new("a.jpg"), &sig(1, 1, 1), &[7u8; 32])
            .unwrap();
        let stats = idx
            .reconcile(&[entry("x.jpg", sig(2, 2, 2))], true)
            .unwrap();
        assert_eq!(
            stats,
            RefreshStats {
                inspected: 1,
                inserted: 1,
                invalidated: 0,
                removed: 0,
                cached_digests_reused: 0
            }
        );
        assert_eq!(idx.count_rows().unwrap(), 1);
        let row = idx.row_for_path(Path::new("x.jpg")).unwrap().unwrap();
        assert_eq!(row.digest, None);
    }

    #[test]
    fn refresh_destination_honors_rebuild_pending() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let mut idx = Index::open_persistent(dest, false).unwrap();
        idx.reconcile(&[entry("a.jpg", sig(5, 5, 5))], false)
            .unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(5, 5, 5), &[9u8; 32])
            .unwrap();
        drop(idx);
        let mut idx2 = Index::open_persistent(dest, true).unwrap();
        let stats = idx2
            .refresh_destination(&[entry("a.jpg", sig(5, 5, 5))])
            .unwrap();
        assert_eq!(
            stats,
            RefreshStats {
                inspected: 1,
                inserted: 1,
                invalidated: 0,
                removed: 0,
                cached_digests_reused: 0
            }
        );
        assert_eq!(
            idx2.row_for_path(Path::new("a.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            None
        );
        let stats2 = idx2
            .refresh_destination(&[entry("a.jpg", sig(5, 5, 5))])
            .unwrap();
        assert_eq!(
            stats2,
            RefreshStats {
                inspected: 1,
                inserted: 0,
                invalidated: 0,
                removed: 0,
                cached_digests_reused: 0
            }
        );
        drop(idx2);
        assert!(validate_state_dir(dest).is_ok());
    }
}

#[cfg(test)]
mod tests_queries {
    use super::test_support::{entry, sig};
    use super::*;

    #[test]
    fn lookups_and_digest_cache() {
        let mut idx = Index::open_in_memory().unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 1, 3), &[1u8; 32])
            .unwrap();
        idx.cache_digest(Path::new("b.jpg"), &sig(100, 2, 3), &[2u8; 32])
            .unwrap();
        idx.cache_digest(Path::new("c.jpg"), &sig(100, 3, 3), &[1u8; 32])
            .unwrap();
        assert!(idx.has_size(100).unwrap());
        assert!(!idx.has_size(99).unwrap());
        assert!(!idx.has_size(u64::MAX).unwrap());
        assert_eq!(
            idx.paths_with_digest(100, &[1u8; 32]).unwrap(),
            vec![PathBuf::from("a.jpg"), PathBuf::from("c.jpg")]
        );
        assert!(idx.paths_with_digest(100, &[3u8; 32]).unwrap().is_empty());
        assert!(idx
            .paths_with_digest(u64::MAX, &[1u8; 32])
            .unwrap()
            .is_empty());
        assert!(idx.paths_uncached_for_size(100).unwrap().is_empty());
        idx.reconcile(
            &[
                entry("d.jpg", sig(100, 4, 4)),
                entry("e.jpg", sig(200, 5, 5)),
            ],
            false,
        )
        .unwrap();
        assert_eq!(
            idx.paths_uncached_for_size(100).unwrap(),
            vec![PathBuf::from("d.jpg")]
        );
        assert_eq!(
            idx.paths_uncached_for_size(200).unwrap(),
            vec![PathBuf::from("e.jpg")]
        );
        assert!(idx.paths_uncached_for_size(300).unwrap().is_empty());
    }

    #[test]
    fn row_upsert_invalidate_and_counts() {
        let mut idx = Index::open_in_memory().unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 1, 3), &[1u8; 32])
            .unwrap();
        let row = idx.row_for_path(Path::new("a.jpg")).unwrap().unwrap();
        assert_eq!(row.signature, sig(100, 1, 3));
        assert_eq!(row.digest, Some([1u8; 32]));
        assert_eq!(row.relative_path, PathBuf::from("a.jpg"));
        assert!(idx.row_for_path(Path::new("missing")).unwrap().is_none());
        idx.invalidate(Path::new("a.jpg"), Some(&sig(100, 9, 9)))
            .unwrap();
        let row = idx.row_for_path(Path::new("a.jpg")).unwrap().unwrap();
        assert_eq!(row.signature, sig(100, 9, 9));
        assert_eq!(row.digest, None);
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 10, 10), &[7u8; 32])
            .unwrap();
        assert_eq!(
            idx.row_for_path(Path::new("a.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            Some([7u8; 32])
        );
        idx.invalidate(Path::new("missing"), None).unwrap();
        assert_eq!(idx.count_rows().unwrap(), 1);
    }

    #[test]
    fn batch_cache_and_empty() {
        let mut idx = Index::open_in_memory().unwrap();
        idx.cache_digests_batch(&[]).unwrap();
        assert_eq!(idx.count_rows().unwrap(), 0);
        idx.cache_digests_batch(&[
            (PathBuf::from("p1.jpg"), sig(1, 1, 1), [4u8; 32]),
            (PathBuf::from("p2.jpg"), sig(2, 2, 2), [5u8; 32]),
        ])
        .unwrap();
        assert_eq!(idx.count_rows().unwrap(), 2);
        assert_eq!(
            idx.row_for_path(Path::new("p1.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            Some([4u8; 32])
        );
        assert_eq!(
            idx.row_for_path(Path::new("p2.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            Some([5u8; 32])
        );
    }

    #[test]
    fn corrupt_row_data_is_corrupt() {
        let idx = Index::open_in_memory().unwrap();
        idx.conn()
            .execute(
                "INSERT INTO media_files (relative_path,size_bytes,device_id,file_id,mtime_sec,mtime_nsec,ctime_sec,ctime_nsec,blake3) VALUES (?1,1,'bad','1',0,0,0,0,NULL)",
                params![&b"bad.jpg"[..]],
            )
            .unwrap();
        assert!(matches!(
            idx.row_for_path(Path::new("bad.jpg")),
            Err(IndexError::Corrupt)
        ));
    }

    #[test]
    fn query_plans_use_composite_index() {
        let idx = Index::open_in_memory().unwrap();
        for sql in [
            "SELECT relative_path FROM media_files WHERE size_bytes = ?1 AND blake3 = ?2",
            "SELECT relative_path FROM media_files WHERE size_bytes = ?1 AND blake3 IS NULL",
        ] {
            let mut stmt = idx
                .conn()
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let args: &[&dyn rusqlite::ToSql] = if sql.contains("?2") {
                &[&0i64, &&[0u8][..]]
            } else {
                &[&0i64]
            };
            let plan = stmt
                .query_map(args, |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("\n");
            assert!(plan.contains("media_files_size_hash"), "{plan}");
        }
    }
}

#[cfg(test)]
mod tests_dry_run {
    use super::test_support::{entry, sig};
    use super::*;
    use crate::test_support::symlink_dir;
    use std::collections::BTreeMap;

    fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        for e in fs::read_dir(dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
        {
            if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                out.insert(
                    e.file_name().to_string_lossy().into_owned(),
                    fs::read(e.path()).unwrap(),
                );
            }
        }
        out
    }

    #[test]
    fn dry_run_missing_state_uses_memory_without_creating() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let idx = open_for_dry_run(dest, false).unwrap();
        assert!(idx.is_in_memory());
        assert_eq!(idx.count_rows().unwrap(), 0);
        assert!(!state_dir(dest).exists());
    }

    #[test]
    fn dry_run_valid_cache_snapshots_read_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let mut idx = Index::open_persistent(dest, false).unwrap();
        idx.reconcile(
            &[entry("a.jpg", sig(10, 1, 1)), entry("b.jpg", sig(20, 2, 2))],
            false,
        )
        .unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(10, 1, 1), &[1u8; 32])
            .unwrap();
        drop(idx);
        let before = snapshot(&state_dir(dest));
        let idx2 = open_for_dry_run(dest, false).unwrap();
        assert!(idx2.is_in_memory());
        assert_eq!(idx2.count_rows().unwrap(), 2);
        assert_eq!(
            idx2.row_for_path(Path::new("a.jpg")).unwrap().unwrap(),
            IndexRow {
                relative_path: PathBuf::from("a.jpg"),
                signature: sig(10, 1, 1),
                digest: Some([1u8; 32])
            }
        );
        assert_eq!(
            idx2.row_for_path(Path::new("b.jpg")).unwrap().unwrap(),
            IndexRow {
                relative_path: PathBuf::from("b.jpg"),
                signature: sig(20, 2, 2),
                digest: None
            }
        );
        assert_eq!(snapshot(&state_dir(dest)), before);
        drop(idx2);
        let idx3 = open_for_dry_run(dest, true).unwrap();
        assert!(idx3.is_in_memory());
        assert_eq!(idx3.count_rows().unwrap(), 0);
        assert_eq!(snapshot(&state_dir(dest)), before);
    }

    #[test]
    fn dry_run_pending_journal_falls_back_to_memory() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let mut idx = Index::open_persistent(dest, false).unwrap();
        idx.reconcile(&[entry("a.jpg", sig(10, 1, 1))], false)
            .unwrap();
        drop(idx);
        fs::write(state_dir(dest).join("index.sqlite3-journal"), b"pending").unwrap();
        let before = snapshot(&state_dir(dest));
        let idx = open_for_dry_run(dest, false).unwrap();
        assert!(idx.is_in_memory());
        assert_eq!(idx.count_rows().unwrap(), 0);
        assert_eq!(snapshot(&state_dir(dest)), before);
    }

    #[test]
    fn dry_run_corrupt_db_handling() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        fs::write(index_path(dest), b"garbage data").unwrap();
        let before = snapshot(&state_dir(dest));
        assert!(matches!(
            open_for_dry_run(dest, false),
            Err(IndexError::Corrupt)
        ));
        let idx = open_for_dry_run(dest, true).unwrap();
        assert!(idx.is_in_memory());
        assert_eq!(idx.count_rows().unwrap(), 0);
        assert_eq!(snapshot(&state_dir(dest)), before);
    }

    #[test]
    fn dry_run_unsupported_schema_and_unsafe_state() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        ensure_state_dir(dest).unwrap();
        let conn = Connection::open(index_path(dest)).unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
        drop(conn);
        assert!(matches!(
            open_for_dry_run(dest, false),
            Err(IndexError::UnsupportedSchema(6))
        ));
        assert!(matches!(
            open_for_dry_run(dest, true),
            Err(IndexError::UnsupportedSchema(6))
        ));
        let tmp2 = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let dest2 = tmp2.path().join("dest2");
        fs::create_dir(&dest2).unwrap();
        symlink_dir(other.path(), &state_dir(&dest2));
        assert!(matches!(
            open_for_dry_run(&dest2, false),
            Err(IndexError::UnsafeState(_))
        ));
    }

    #[test]
    fn dry_run_snapshot_skips_invalid_id_rows() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let idx = Index::open_persistent(dest, false).unwrap();
        idx.conn().execute("INSERT INTO media_files (relative_path,size_bytes,device_id,file_id,mtime_sec,mtime_nsec,ctime_sec,ctime_nsec,blake3) VALUES (?1,1,'bad','1',0,0,0,0,NULL)", rusqlite::params![&b"bad.jpg"[..]]).unwrap();
        drop(idx);
        let idx2 = open_for_dry_run(dest, false).unwrap();
        assert_eq!(idx2.count_rows().unwrap(), 0);
    }

    #[test]
    fn dry_run_snapshot_preserves_features_and_anchors() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let mut idx = Index::open_persistent(dest, false).unwrap();
        idx.reconcile(&[entry("a.jpg", sig(10, 1, 1))], false)
            .unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(10, 1, 1), &[1u8; 32])
            .unwrap();
        let features = StoredFeatures {
            perceptual_hash: Some(0x1234),
            perceptual_algo: Some("dhash64-v1".into()),
            quality_score: Some(1.5),
            quality_sharpness: Some(2.0),
            quality_exposure: Some(0.8),
            quality_pixels: Some(100),
            burst_id: Some("bid".into()),
            relation: Some("burst".into()),
            related_path: Some(PathBuf::from("kept.jpg")),
            capture_time: Some("2026-05-01T12:00:00Z".into()),
            camera_make: Some("ACME".into()),
            camera_model: Some("Model X".into()),
            camera_serial: Some("SN-123".into()),
            anchor_hash: Some(0x55AA),
        };
        idx.update_features(Path::new("a.jpg"), &features).unwrap();
        drop(idx);
        let before = snapshot(&state_dir(dest));
        let ro = open_for_dry_run(dest, false).unwrap();
        assert_eq!(
            ro.features_for_path(Path::new("a.jpg")).unwrap(),
            Some(features)
        );
        assert_eq!(
            ro.row_for_path(Path::new("a.jpg")).unwrap().unwrap().digest,
            Some([1u8; 32])
        );
        assert_eq!(snapshot(&state_dir(dest)), before);
    }
}

#[cfg(test)]
mod tests_robustness {
    use super::*;
    use crate::scan::DestinationEntry;
    use rusqlite::Connection;

    #[test]
    fn busy_database_maps_to_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path();
        let mut idx = Index::open_persistent(dest, false).unwrap();
        let other = Connection::open(index_path(dest)).unwrap();
        other.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        assert!(matches!(idx.has_size(1), Err(IndexError::Busy)));
        assert!(matches!(
            idx.refresh_destination(&[]),
            Err(IndexError::Busy)
        ));
        other.execute_batch("ROLLBACK;").unwrap();
        assert!(!idx.has_size(1).unwrap());
    }

    #[test]
    fn failed_reconcile_rolls_back_previous_state() {
        let mut idx = Index::open_in_memory().unwrap();
        let a = DestinationEntry {
            relative_path: PathBuf::from("a.jpg"),
            signature: FileSignature {
                size_bytes: 10,
                device_id: 1,
                file_id: 2,
                mtime_sec: 1,
                mtime_nsec: 0,
                ctime_sec: 1,
                ctime_nsec: 0,
            },
        };
        idx.reconcile(std::slice::from_ref(&a), false).unwrap();
        idx.cache_digest(Path::new("a.jpg"), &a.signature, &[1u8; 32])
            .unwrap();
        idx.conn()
            .execute_batch(
                "CREATE TRIGGER fail_b BEFORE INSERT ON media_files \
                 WHEN NEW.relative_path = X'622e6a7067' \
                 BEGIN SELECT RAISE(ABORT,'simulated'); END;",
            )
            .unwrap();
        let b = DestinationEntry {
            relative_path: PathBuf::from("b.jpg"),
            signature: FileSignature {
                size_bytes: 20,
                device_id: 1,
                file_id: 3,
                mtime_sec: 2,
                mtime_nsec: 0,
                ctime_sec: 2,
                ctime_nsec: 0,
            },
        };
        let res = idx.reconcile(&[a, b], false);
        assert!(res.is_err());
        assert_eq!(idx.count_rows().unwrap(), 1);
        let row = idx.row_for_path(Path::new("a.jpg")).unwrap().unwrap();
        assert_eq!(row.digest, Some([1u8; 32]));
        assert!(idx.row_for_path(Path::new("b.jpg")).unwrap().is_none());
    }
}

#[cfg(test)]
mod tests_features {
    use super::test_support::sig;
    use super::*;

    #[test]
    fn features_roundtrip() {
        let mut idx = Index::open_in_memory().unwrap();
        let entry = crate::scan::DestinationEntry {
            relative_path: PathBuf::from("a.jpg"),
            signature: sig(100, 1, 3),
        };
        idx.reconcile(&[entry], false).unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 1, 3), &[1u8; 32])
            .unwrap();
        let vf = crate::burst::VisualFeatures {
            hash: 0x1234_5678_9abc_def0,
            quality: crate::burst::Quality {
                sharpness: 1.5,
                exposure: 0.75,
                resolution: 100,
                score: 9.0,
            },
        };
        let mut features = StoredFeatures::from_visual(&vf);
        features.burst_id = Some("burst-1".to_string());
        features.relation = Some("burst".to_string());
        features.related_path = Some(PathBuf::from("kept.jpg"));
        idx.update_features(Path::new("a.jpg"), &features).unwrap();
        assert_eq!(
            idx.features_for_path(Path::new("a.jpg")).unwrap(),
            Some(features)
        );
        assert!(idx
            .features_for_path(Path::new("missing.jpg"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn update_features_changes_values() {
        let mut idx = Index::open_in_memory().unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 1, 1), &[1u8; 32])
            .unwrap();
        let first = StoredFeatures {
            perceptual_hash: Some(11),
            perceptual_algo: Some(crate::burst::PERCEPTUAL_ALGO.to_string()),
            quality_score: Some(9.0),
            quality_sharpness: Some(1.5),
            quality_exposure: Some(0.75),
            quality_pixels: Some(100),
            ..StoredFeatures::default()
        };
        idx.update_features(Path::new("a.jpg"), &first).unwrap();
        let second = StoredFeatures {
            perceptual_hash: Some(22),
            ..StoredFeatures::default()
        };
        idx.update_features(Path::new("a.jpg"), &second).unwrap();
        assert!(idx
            .update_features(Path::new("missing.jpg"), &second)
            .is_ok());
        assert_eq!(
            idx.features_for_path(Path::new("a.jpg")).unwrap(),
            Some(second)
        );
    }

    #[test]
    fn clearing_paths_reset_features() {
        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(
            &[crate::scan::DestinationEntry {
                relative_path: PathBuf::from("a.jpg"),
                signature: sig(10, 1, 1),
            }],
            false,
        )
        .unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(10, 1, 1), &[1u8; 32])
            .unwrap();
        let features = StoredFeatures {
            perceptual_hash: Some(5),
            relation: Some("burst".into()),
            ..StoredFeatures::default()
        };
        idx.update_features(Path::new("a.jpg"), &features).unwrap();
        // A changed signature clears both the digest and the features.
        idx.reconcile(
            &[crate::scan::DestinationEntry {
                relative_path: PathBuf::from("a.jpg"),
                signature: sig(10, 1, 2),
            }],
            false,
        )
        .unwrap();
        assert_eq!(
            idx.features_for_path(Path::new("a.jpg")).unwrap(),
            Some(StoredFeatures::default())
        );
        assert_eq!(
            idx.row_for_path(Path::new("a.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            None
        );
        idx.cache_digest(Path::new("a.jpg"), &sig(10, 1, 2), &[1u8; 32])
            .unwrap();
        idx.update_features(Path::new("a.jpg"), &features).unwrap();
        // Invalidation clears the features but records the new signature.
        idx.invalidate(Path::new("a.jpg"), Some(&sig(10, 1, 3)))
            .unwrap();
        assert_eq!(
            idx.features_for_path(Path::new("a.jpg")).unwrap(),
            Some(StoredFeatures::default())
        );
        idx.cache_digest(Path::new("a.jpg"), &sig(10, 1, 3), &[1u8; 32])
            .unwrap();
        idx.update_features(Path::new("a.jpg"), &features).unwrap();
        // Re-caching a digest for an indexed path clears the features while
        // keeping the fresh digest.
        idx.cache_digest(Path::new("a.jpg"), &sig(10, 1, 4), &[9u8; 32])
            .unwrap();
        assert_eq!(
            idx.features_for_path(Path::new("a.jpg")).unwrap(),
            Some(StoredFeatures::default())
        );
        assert_eq!(
            idx.row_for_path(Path::new("a.jpg"))
                .unwrap()
                .unwrap()
                .digest,
            Some([9u8; 32])
        );
    }

    #[test]
    fn burst_anchors_returns_relation_rows_sorted() {
        let mut idx = Index::open_in_memory().unwrap();
        idx.reconcile(
            &[
                crate::scan::DestinationEntry {
                    relative_path: PathBuf::from("a.jpg"),
                    signature: sig(100, 1, 1),
                },
                crate::scan::DestinationEntry {
                    relative_path: PathBuf::from("b.jpg"),
                    signature: sig(200, 2, 2),
                },
                crate::scan::DestinationEntry {
                    relative_path: PathBuf::from("c.jpg"),
                    signature: sig(300, 3, 3),
                },
            ],
            false,
        )
        .unwrap();
        idx.cache_digest(Path::new("a.jpg"), &sig(100, 1, 1), &[1u8; 32])
            .unwrap();
        idx.cache_digest(Path::new("b.jpg"), &sig(200, 2, 2), &[2u8; 32])
            .unwrap();
        idx.cache_digest(Path::new("c.jpg"), &sig(300, 3, 3), &[3u8; 32])
            .unwrap();
        idx.update_features(
            Path::new("b.jpg"),
            &StoredFeatures {
                perceptual_hash: Some(0xAB),
                quality_score: Some(2.5),
                burst_id: Some("BID".into()),
                relation: Some("burst".into()),
                capture_time: Some("2014-03-04T05:06:07.000000000".into()),
                camera_make: Some("Cam".into()),
                camera_model: Some("M1".into()),
                camera_serial: Some("S1".into()),
                anchor_hash: Some(0x99),
                ..StoredFeatures::default()
            },
        )
        .unwrap();
        idx.update_features(
            Path::new("a.jpg"),
            &StoredFeatures {
                perceptual_hash: Some(7),
                quality_score: Some(1.0),
                relation: Some("similar".into()),
                ..StoredFeatures::default()
            },
        )
        .unwrap();
        idx.update_features(Path::new("c.jpg"), &StoredFeatures::default())
            .unwrap();
        let anchors = idx.burst_anchors().unwrap();
        assert_eq!(anchors.len(), 2);
        assert_eq!(anchors[0].relative_path, PathBuf::from("a.jpg"));
        assert_eq!(anchors[1].relative_path, PathBuf::from("b.jpg"));
        assert_eq!(
            anchors[1],
            BurstAnchor {
                relative_path: PathBuf::from("b.jpg"),
                explicit_burst_id: Some("BID".into()),
                relation: Some("burst".into()),
                capture_time: Some("2014-03-04T05:06:07.000000000".into()),
                camera_make: Some("Cam".into()),
                camera_model: Some("M1".into()),
                camera_serial: Some("S1".into()),
                perceptual_hash: Some(0xAB),
                anchor_hash: Some(0x99),
                quality_score: Some(2.5),
            }
        );
        assert_eq!(anchors[0].relation, Some("similar".into()));
        assert_eq!(anchors[0].explicit_burst_id, None);
        assert_eq!(anchors[0].capture_time, None);
        assert_eq!(anchors[0].camera_make, None);
        assert_eq!(anchors[0].camera_model, None);
        assert_eq!(anchors[0].camera_serial, None);
        assert_eq!(anchors[0].perceptual_hash, Some(7));
        assert_eq!(anchors[0].anchor_hash, None);
        assert_eq!(anchors[0].quality_score, Some(1.0));
    }
}
