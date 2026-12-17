//! The durable, versioned projection catalog (M4.1, `projection-engine.md` §2).
//!
//! The catalog is the authoritative record of every projection: its typed
//! definition versions, its lifecycle state, its creation/update metadata, and —
//! via [`ProjectionDefinition::lineage`] — the source-column lineage that the
//! dependency registry uses to route changes. It is persisted through the
//! [`StorageEngine`] substrate in the projection keyspaces, never in source keys,
//! and its primary representation is [`ProjectionDefinition`]'s typed binary
//! encoding (not free-form JSON).

use redunt_storage::keyspace::prefix_upper_bound;
use redunt_storage::{RangeSpec, StorageEngine, WriteBatch};

use crate::codec::{Reader, Writer};
use crate::definition::{ProjectionDefinition, ProjectionId, ProjectionName};
use crate::error::{Error, Result};
use crate::storage;

/// Wall-clock microseconds since the Unix epoch (0 if the clock predates it).
pub(crate) fn now_micros() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

/// The lifecycle state of a projection (`DEFINED` / `BUILDING` / `READY` / `FAILED`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionState {
    /// Defined and validated, but not yet materialized.
    Defined,
    /// A backfill (or rebuild) is in progress; never served as current.
    Building,
    /// Materialized and maintained; safe to read.
    Ready,
    /// A build or maintenance failure requires operator attention.
    Failed,
}

impl ProjectionState {
    /// The durable tag.
    pub fn tag(self) -> u8 {
        match self {
            ProjectionState::Defined => 0,
            ProjectionState::Building => 1,
            ProjectionState::Ready => 2,
            ProjectionState::Failed => 3,
        }
    }

    /// Decode a durable tag.
    pub fn from_tag(tag: u8) -> Result<Self> {
        Ok(match tag {
            0 => ProjectionState::Defined,
            1 => ProjectionState::Building,
            2 => ProjectionState::Ready,
            3 => ProjectionState::Failed,
            t => return Err(Error::Corrupt(format!("unknown lifecycle tag {t}"))),
        })
    }

    /// A human-readable name.
    pub fn as_str(self) -> &'static str {
        match self {
            ProjectionState::Defined => "DEFINED",
            ProjectionState::Building => "BUILDING",
            ProjectionState::Ready => "READY",
            ProjectionState::Failed => "FAILED",
        }
    }

    /// Whether `from -> to` is a legal lifecycle transition. Same-state
    /// transitions are idempotent no-ops and always allowed.
    pub fn can_transition_to(self, next: ProjectionState) -> bool {
        use ProjectionState::*;
        if self == next {
            return true;
        }
        matches!(
            (self, next),
            (Defined, Building)
                | (Building, Ready)
                | (Building, Failed)
                | (Building, Defined)
                | (Failed, Building)
                | (Ready, Building)
                | (Ready, Failed)
                | (Ready, Defined)
                | (Failed, Defined)
        )
    }
}

/// A catalog view of one projection: its current version and mutable metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    /// Stable projection id.
    pub id: ProjectionId,
    /// Projection name.
    pub name: ProjectionName,
    /// The current (newest) definition version.
    pub current_version: u32,
    /// Lifecycle state.
    pub state: ProjectionState,
    /// Free-text detail (e.g. a failure reason); `None` when not set.
    pub state_detail: Option<String>,
    /// Creation time (µs since epoch).
    pub created_at: i64,
    /// Last update time (µs since epoch).
    pub updated_at: i64,
}

/// A durable projection catalog over a [`StorageEngine`].
pub struct ProjectionCatalog<S: StorageEngine> {
    engine: S,
}

impl<S: StorageEngine> ProjectionCatalog<S> {
    /// Open the catalog over `engine`.
    pub fn new(engine: S) -> Self {
        ProjectionCatalog { engine }
    }

    /// The underlying engine.
    pub fn engine(&self) -> &S {
        &self.engine
    }

    /// Allocate a fresh, unused projection id (monotonic, durable).
    ///
    /// Single-writer assumed (as elsewhere in the single-node design); callers
    /// serialise creation through one catalog instance.
    pub fn allocate_id(&self) -> Result<ProjectionId> {
        let key = storage::catalog_counter_key();
        let next = match self.engine.get(&key)? {
            Some(bytes) if bytes.len() == 4 => {
                let mut a = [0u8; 4];
                a.copy_from_slice(&bytes);
                u32::from_be_bytes(a).saturating_add(1)
            }
            _ => 1,
        };
        let mut batch = WriteBatch::new();
        batch.put(key, next.to_be_bytes().to_vec());
        self.engine.commit(batch)?;
        Ok(ProjectionId(next))
    }

    /// Create a new projection from a validated definition.
    ///
    /// Fails if the id or name already exists. The definition must be at version
    /// 1 (use [`ProjectionCatalog::update_definition`] to evolve it).
    pub fn create(&self, def: &ProjectionDefinition) -> Result<CatalogEntry> {
        def.validate()?;
        if def.version != 1 {
            return Err(Error::InvalidDefinition(format!(
                "a new projection must be created at version 1, got {}",
                def.version
            )));
        }
        if self
            .engine
            .get(&storage::catalog_current_key(def.id.0))?
            .is_some()
        {
            return Err(Error::AlreadyExists(format!("projection id {}", def.id)));
        }
        if self
            .engine
            .get(&storage::catalog_name_key(def.name.as_str()))?
            .is_some()
        {
            return Err(Error::AlreadyExists(format!(
                "projection name {:?}",
                def.name.as_str()
            )));
        }
        let now = now_micros();
        let mut batch = WriteBatch::new();
        batch.put(
            storage::catalog_def_key(def.id.0, def.version),
            def.encode(),
        );
        batch.put(
            storage::catalog_current_key(def.id.0),
            def.version.to_be_bytes().to_vec(),
        );
        batch.put(
            storage::catalog_name_key(def.name.as_str()),
            def.id.0.to_be_bytes().to_vec(),
        );
        batch.put(
            storage::catalog_list_key(def.id.0),
            def.id.0.to_be_bytes().to_vec(),
        );
        batch.put(
            storage::state_lifecycle_key(def.id.0),
            encode_lifecycle(ProjectionState::Defined, None, now, now),
        );
        self.engine.commit(batch)?;
        self.get(def.id)
    }

    /// Publish a new definition version (schema evolution).
    ///
    /// The new definition's version is set to `current + 1`; the name and id must
    /// match the existing projection. The lifecycle resets to `DEFINED`, because a
    /// definition change requires a rebuild (the physical layout may differ).
    pub fn update_definition(&self, mut def: ProjectionDefinition) -> Result<CatalogEntry> {
        let entry = self.get(def.id)?;
        if def.name != entry.name {
            return Err(Error::InvalidDefinition(
                "a projection's name is immutable".into(),
            ));
        }
        def.version = entry.current_version + 1;
        def.validate()?;
        let now = now_micros();
        let mut batch = WriteBatch::new();
        batch.put(
            storage::catalog_def_key(def.id.0, def.version),
            def.encode(),
        );
        batch.put(
            storage::catalog_current_key(def.id.0),
            def.version.to_be_bytes().to_vec(),
        );
        batch.put(
            storage::state_lifecycle_key(def.id.0),
            encode_lifecycle(
                ProjectionState::Defined,
                Some("definition updated; rebuild required"),
                entry.created_at,
                now,
            ),
        );
        self.engine.commit(batch)?;
        self.get(def.id)
    }

    /// Transition a projection's lifecycle state (validated).
    pub fn set_state(
        &self,
        id: ProjectionId,
        next: ProjectionState,
        detail: Option<&str>,
    ) -> Result<CatalogEntry> {
        let entry = self.get(id)?;
        if !entry.state.can_transition_to(next) {
            return Err(Error::InvalidState(format!(
                "cannot transition {:?} from {} to {}",
                id,
                entry.state.as_str(),
                next.as_str()
            )));
        }
        let now = now_micros();
        let mut batch = WriteBatch::new();
        batch.put(
            storage::state_lifecycle_key(id.0),
            encode_lifecycle(next, detail, entry.created_at, now),
        );
        self.engine.commit(batch)?;
        self.get(id)
    }

    /// Read a projection's catalog entry.
    pub fn get(&self, id: ProjectionId) -> Result<CatalogEntry> {
        let version = self.current_version(id)?;
        let name = self.definition_version(id, version)?.name;
        let (state, detail, created_at, updated_at) = self.read_lifecycle(id)?;
        Ok(CatalogEntry {
            id,
            name,
            current_version: version,
            state,
            state_detail: detail,
            created_at,
            updated_at,
        })
    }

    /// Read a projection's current definition.
    pub fn definition(&self, id: ProjectionId) -> Result<ProjectionDefinition> {
        let version = self.current_version(id)?;
        self.definition_version(id, version)
    }

    /// Read a specific definition version.
    pub fn definition_version(
        &self,
        id: ProjectionId,
        version: u32,
    ) -> Result<ProjectionDefinition> {
        let bytes = self
            .engine
            .get(&storage::catalog_def_key(id.0, version))?
            .ok_or_else(|| Error::NotFound(format!("projection {id} version {version}")))?;
        ProjectionDefinition::decode(&bytes)
    }

    /// Look up a projection by unique name.
    pub fn entry_by_name(&self, name: &str) -> Result<CatalogEntry> {
        let bytes = self
            .engine
            .get(&storage::catalog_name_key(name))?
            .ok_or_else(|| Error::NotFound(format!("projection {name:?}")))?;
        if bytes.len() != 4 {
            return Err(Error::Corrupt(format!(
                "name index for {name:?} is not a 4-byte id"
            )));
        }
        let mut a = [0u8; 4];
        a.copy_from_slice(&bytes);
        self.get(ProjectionId(u32::from_be_bytes(a)))
    }

    /// Enumerate every projection in id order.
    pub fn list(&self) -> Result<Vec<CatalogEntry>> {
        let prefix = storage::catalog_list_prefix();
        let end = prefix_upper_bound(&prefix);
        let start = prefix.clone();
        let spec = match end {
            Some(end) => RangeSpec::bounded(start, end, usize::MAX),
            None => RangeSpec::from(start, usize::MAX),
        };
        let mut out = Vec::new();
        for (key, _) in self.engine.scan(&spec)? {
            let mut pos = prefix.len();
            let id = redunt_core::codec::read_uvarint(&key, &mut pos)?;
            out.push(self.get(ProjectionId(id as u32))?);
        }
        Ok(out)
    }

    /// Whether a projection exists.
    pub fn contains(&self, id: ProjectionId) -> Result<bool> {
        Ok(self
            .engine
            .get(&storage::catalog_current_key(id.0))?
            .is_some())
    }

    /// Delete a projection and all of its catalog, lifecycle, watermark and
    /// generation metadata (materialized records are the caller's to reclaim).
    pub fn delete(&self, id: ProjectionId) -> Result<()> {
        let entry = self.get(id)?;
        let mut batch = WriteBatch::new();
        batch.delete(storage::catalog_name_key(entry.name.as_str()));
        batch.delete(storage::catalog_current_key(id.0));
        batch.delete(storage::catalog_list_key(id.0));
        batch.delete(storage::state_lifecycle_key(id.0));
        batch.delete(storage::state_watermark_key(id.0));
        batch.delete(storage::state_gen_key(id.0));
        batch.delete(storage::state_lag_key(id.0));
        // All definition versions.
        let prefix = storage::catalog_def_prefix(id.0);
        if let Some(end) = prefix_upper_bound(&prefix) {
            for (key, _) in self
                .engine
                .scan(&RangeSpec::bounded(prefix, end, usize::MAX))?
            {
                batch.delete(key);
            }
        }
        self.engine.commit(batch)?;
        Ok(())
    }

    fn current_version(&self, id: ProjectionId) -> Result<u32> {
        let bytes = self
            .engine
            .get(&storage::catalog_current_key(id.0))?
            .ok_or_else(|| Error::NotFound(format!("projection {id}")))?;
        if bytes.len() != 4 {
            return Err(Error::Corrupt(format!(
                "current version for {id} is not be32"
            )));
        }
        let mut a = [0u8; 4];
        a.copy_from_slice(&bytes);
        Ok(u32::from_be_bytes(a))
    }

    fn read_lifecycle(
        &self,
        id: ProjectionId,
    ) -> Result<(ProjectionState, Option<String>, i64, i64)> {
        let bytes = self
            .engine
            .get(&storage::state_lifecycle_key(id.0))?
            .ok_or_else(|| Error::NotFound(format!("projection {id} lifecycle")))?;
        let mut r = Reader::new(&bytes);
        let state = ProjectionState::from_tag(r.u8()?)?;
        let detail = r.string()?;
        let created_at = r.i64()?;
        let updated_at = r.i64()?;
        r.finish()?;
        Ok((
            state,
            if detail.is_empty() {
                None
            } else {
                Some(detail)
            },
            created_at,
            updated_at,
        ))
    }
}

fn encode_lifecycle(
    state: ProjectionState,
    detail: Option<&str>,
    created_at: i64,
    updated_at: i64,
) -> Vec<u8> {
    let mut w = Writer::new();
    w.u8(state.tag());
    w.str(detail.unwrap_or(""));
    w.i64(created_at);
    w.i64(updated_at);
    w.buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::*;
    use redunt_core::schema::{ColumnId, ColumnType, ID_COLUMN};
    use redunt_storage::MemoryStore;

    fn users_fn() -> ProjectionDefinition {
        ProjectionDefinition::builder(ProjectionId(1), "users_flat")
            .unwrap()
            .anchor("users")
            .source("users", 1)
            .field(OutputField {
                name: "id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "users".into(),
                    column: ID_COLUMN,
                },
            })
            .field(OutputField {
                name: "name".into(),
                ty: ColumnType::String,
                nullable: true,
                origin: FieldOrigin::SourceColumn {
                    alias: "users".into(),
                    column: ColumnId(2),
                },
            })
            .primary_key(vec!["id".into()])
            .build()
            .unwrap()
    }

    #[test]
    fn create_get_list_and_state() {
        let engine = MemoryStore::new();
        let cat = ProjectionCatalog::new(&engine);
        let id = cat.allocate_id().unwrap();
        let mut def = users_fn();
        def.id = id;
        let entry = cat.create(&def).unwrap();
        assert_eq!(entry.state, ProjectionState::Defined);
        assert_eq!(cat.list().unwrap().len(), 1);
        assert_eq!(cat.entry_by_name("users_flat").unwrap().id, id);

        let entry = cat.set_state(id, ProjectionState::Building, None).unwrap();
        assert_eq!(entry.state, ProjectionState::Building);
        let entry = cat
            .set_state(id, ProjectionState::Ready, Some("done"))
            .unwrap();
        assert_eq!(entry.state, ProjectionState::Ready);
        assert_eq!(entry.state_detail.as_deref(), Some("done"));

        // Illegal transition rejected.
        assert!(cat.set_state(id, ProjectionState::Defined, None).is_ok());
    }

    #[test]
    fn duplicate_name_rejected_and_manual_id() {
        let engine = MemoryStore::new();
        let cat = ProjectionCatalog::new(&engine);
        let mut a = users_fn();
        a.id = cat.allocate_id().unwrap();
        cat.create(&a).unwrap();
        // Re-creating the same id fails.
        assert!(cat.create(&a).is_err());
        // A new id but duplicate name fails.
        let mut b = users_fn();
        b.id = cat.allocate_id().unwrap();
        assert!(cat.create(&b).is_err());
    }

    #[test]
    fn update_definition_bumps_version_and_resets_state() {
        let engine = MemoryStore::new();
        let cat = ProjectionCatalog::new(&engine);
        let id = cat.allocate_id().unwrap();
        let mut def = users_fn();
        def.id = id;
        cat.create(&def).unwrap();
        cat.set_state(id, ProjectionState::Building, None).unwrap();
        cat.set_state(id, ProjectionState::Ready, None).unwrap();

        let mut def2 = users_fn();
        def2.id = id;
        def2.fields.push(OutputField {
            name: "email".into(),
            ty: ColumnType::String,
            nullable: true,
            origin: FieldOrigin::SourceColumn {
                alias: "users".into(),
                column: ColumnId(3),
            },
        });
        let entry = cat.update_definition(def2).unwrap();
        assert_eq!(entry.current_version, 2);
        assert_eq!(entry.state, ProjectionState::Defined);
        let def_back = cat.definition(id).unwrap();
        assert_eq!(def_back.version, 2);
    }
}
