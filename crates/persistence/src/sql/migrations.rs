//! Schema identities and migration descriptions exposed by diagnostics.
//! Migration SQL and transactional application live in the owning subsystem.

/// SQLite application ID identifying a Veliqo content index.
pub const INDEX_APPLICATION_ID: i64 = 0x5645_4c51;
/// Latest content index schema version supported by this build.
pub const INDEX_VERSION: i64 = 11;
/// SQL text for the queue application id statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_APPLICATION_ID: i64 = 1_447_842_388;
/// SQL text for the queue version statement; see the [query registry](crate::sql::index::REGISTRY) for registered bindings.
pub const QUEUE_VERSION: i64 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// A schema version and its associated migration SQL.
pub struct Migration {
    /// Version of the producing tool or schema.
    pub version: i64,
    /// Human readable description of this schema migration.
    pub description: &'static str,
}

const fn migration(version: i64, description: &'static str) -> Migration {
    Migration {
        version,
        description,
    }
}

/// Ordered history of content index schema versions.
pub const INDEX_MIGRATIONS: &[Migration] = &[
    migration(1, "Initial index"),
    migration(2, "Filesystem tree and generation tracking"),
    migration(3, "Chunk pages"),
    migration(4, "Access profiles"),
    migration(5, "Performance observations"),
    migration(6, "Content plans"),
    migration(7, "Bounded performance records"),
    migration(8, "Chunk parameter consistency"),
    migration(9, "Content groups"),
    migration(10, "Incremental content Merkle trees"),
    migration(11, "Separate fingerprint retention metadata"),
];

/// Ordered history of runtime queue schema versions.
pub const QUEUE_MIGRATIONS: &[Migration] = &[migration(1, "Initial runtime queue")];

/// Return the known history for an owned database.
pub fn history(application_id: i64) -> Option<&'static [Migration]> {
    match application_id {
        INDEX_APPLICATION_ID => Some(INDEX_MIGRATIONS),
        QUEUE_APPLICATION_ID => Some(QUEUE_MIGRATIONS),
        _ => None,
    }
}

#[cfg(test)]
#[path = "migrations_tests.rs"]
mod tests;
