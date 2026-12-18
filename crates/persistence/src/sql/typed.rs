//! Typed bindings and projections for frequently used point lookups.
//!
//! The registry owns SQL text. These types bind its identifiers to Rust parameter
//! and result types. SQLite still checks stored values when a row is read.
use rusqlite::{Connection, Params, Row};

use super::{SqlConnectionExt, index::QueryId};

mod sealed {
    pub trait Sealed {}
}

/// A registered query with a fixed parameter and result shape.
pub trait TypedQuery: sealed::Sealed {
    /// Parameter tuple bound to this query.
    type Parameters<'a>: Params;
    /// Rust projection of a result row.
    type Output;
    /// Registry identifier of the query.
    const ID: QueryId;
    /// Map for typed.
    fn map(row: &Row<'_>) -> rusqlite::Result<Self::Output>;
}

/// Execute a typed registered query and decode its first result.
pub fn query<Q: TypedQuery>(
    connection: &Connection,
    parameters: Q::Parameters<'_>,
) -> rusqlite::Result<Q::Output> {
    connection.query_registered(Q::ID, parameters, Q::map)
}

/// Typed query marker for a recorded tree path.
pub struct TreeLookup;
impl sealed::Sealed for TreeLookup {}

/// Projection returned by the tree lookup query.
pub struct TreeRecord {
    /// Stored volume identifier for the file.
    pub volume: i64,
    /// Encoded file identifier within the volume.
    pub file: Vec<u8>,
    /// Stored tree entry kind.
    pub kind: i64,
    /// Length in bytes.
    pub length: i64,
    /// Seconds component of the modification timestamp.
    pub mtime_s: Option<i64>,
    /// Nanoseconds component of the modification timestamp.
    pub mtime_ns: Option<i64>,
    /// Seconds component of the change timestamp.
    pub ctime_s: Option<i64>,
    /// Nanoseconds component of the change timestamp.
    pub ctime_ns: Option<i64>,
    /// Filesystem or index generation used to detect stale observations.
    pub generation: i64,
}

impl TypedQuery for TreeLookup {
    type Parameters<'a> = (&'a [u8],);
    type Output = TreeRecord;
    const ID: QueryId = QueryId::TreeLookup;

    fn map(row: &Row<'_>) -> rusqlite::Result<Self::Output> {
        Ok(TreeRecord {
            volume: row.get(0)?,
            file: row.get(1)?,
            kind: row.get(2)?,
            length: row.get(3)?,
            mtime_s: row.get(4)?,
            mtime_ns: row.get(5)?,
            ctime_s: row.get(6)?,
            ctime_ns: row.get(7)?,
            generation: row.get(8)?,
        })
    }
}

/// Typed query marker for a cached file record.
pub struct FileLookup;
impl sealed::Sealed for FileLookup {}

/// Projection returned by the file lookup query.
pub struct FileRecord {
    /// Length in bytes.
    pub length: i64,
    /// Seconds component of the modification timestamp.
    pub mtime_s: Option<i64>,
    /// Nanoseconds component of the modification timestamp.
    pub mtime_ns: Option<i64>,
    /// Seconds component of the change timestamp.
    pub ctime_s: Option<i64>,
    /// Nanoseconds component of the change timestamp.
    pub ctime_ns: Option<i64>,
    /// Identifier of the chunking parameters used for the record.
    pub chunk_params: i64,
    /// Stored whole-file digest, when available.
    pub whole_hash: Option<Vec<u8>>,
}

impl TypedQuery for FileLookup {
    type Parameters<'a> = (i64, &'a [u8]);
    type Output = FileRecord;
    const ID: QueryId = QueryId::FilesReadRow;

    fn map(row: &Row<'_>) -> rusqlite::Result<Self::Output> {
        Ok(FileRecord {
            length: row.get(0)?,
            mtime_s: row.get(1)?,
            mtime_ns: row.get(2)?,
            ctime_s: row.get(3)?,
            ctime_ns: row.get(4)?,
            chunk_params: row.get(5)?,
            whole_hash: row.get(6)?,
        })
    }
}

/// Typed query marker for stored chunk parameter state.
pub struct ChunkParameters;
impl sealed::Sealed for ChunkParameters {}

impl TypedQuery for ChunkParameters {
    type Parameters<'a> = ();
    type Output = (Option<i64>, Option<i64>);
    const ID: QueryId = QueryId::FilesChunkParamsState;

    fn map(row: &Row<'_>) -> rusqlite::Result<Self::Output> {
        Ok((row.get(0)?, row.get(1)?))
    }
}
