//! The control-plane metadata catalog (WS9): the registry of the tables and
//! projections the cluster knows about.
//!
//! Schema and projection metadata are control-plane state (ADR-007 §3.5): they
//! are versioned and replicated like the rest of the control plane, and are read
//! — never written — on the data path. This is a small, typed registry of names
//! and identifiers; it stores no record data.

use std::collections::BTreeMap;

use crate::error::{Error, Result};

/// A registered table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableMeta {
    /// The table name.
    pub name: String,
    /// The stable table id (the same identity the data plane routes on).
    pub id: u64,
}

/// A registered projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionMeta {
    /// The projection name.
    pub name: String,
    /// The source table the projection is materialised from.
    pub source: String,
    /// The definition version (schema evolution is tracked, not applied here).
    pub definition_version: u32,
}

/// A versioned metadata registry.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Catalog {
    version: u64,
    tables: BTreeMap<String, TableMeta>,
    projections: BTreeMap<String, ProjectionMeta>,
}

impl Catalog {
    /// An empty catalog at version 0.
    pub fn new() -> Self {
        Catalog::default()
    }

    /// The catalog metadata version — bumped by every mutation, so a router or
    /// reader can detect that its view is stale.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Register a table. Fails if the name is already registered.
    pub fn register_table(&mut self, name: impl Into<String>, id: u64) -> Result<()> {
        let name = name.into();
        if self.tables.contains_key(&name) {
            return Err(Error::DuplicateTable { name });
        }
        self.tables.insert(name.clone(), TableMeta { name, id });
        self.version += 1;
        Ok(())
    }

    /// Register a projection over `source`. Fails if the name is already
    /// registered.
    pub fn register_projection(
        &mut self,
        name: impl Into<String>,
        source: impl Into<String>,
        definition_version: u32,
    ) -> Result<()> {
        let name = name.into();
        if self.projections.contains_key(&name) {
            return Err(Error::DuplicateProjection { name });
        }
        self.projections.insert(
            name.clone(),
            ProjectionMeta {
                name,
                source: source.into(),
                definition_version,
            },
        );
        self.version += 1;
        Ok(())
    }

    /// Look up a registered table.
    pub fn table(&self, name: &str) -> Option<&TableMeta> {
        self.tables.get(name)
    }

    /// Look up a registered projection.
    pub fn projection(&self, name: &str) -> Option<&ProjectionMeta> {
        self.projections.get(name)
    }

    /// All registered tables, ordered by name.
    pub fn tables(&self) -> impl Iterator<Item = &TableMeta> {
        self.tables.values()
    }

    /// All registered projections, ordered by name.
    pub fn projections(&self) -> impl Iterator<Item = &ProjectionMeta> {
        self.projections.values()
    }

    /// The number of registered tables.
    pub fn table_count(&self) -> usize {
        self.tables.len()
    }

    /// The number of registered projections.
    pub fn projection_count(&self) -> usize {
        self.projections.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_versions_metadata() {
        let mut c = Catalog::new();
        assert_eq!(c.version(), 0);
        c.register_table("orders", 1).unwrap();
        c.register_projection("orders_by_user", "orders", 1)
            .unwrap();
        assert_eq!(c.version(), 2);
        assert_eq!(c.table_count(), 1);
        assert_eq!(c.projection_count(), 1);

        let t = c.table("orders").unwrap();
        assert_eq!(t.id, 1);
        let p = c.projection("orders_by_user").unwrap();
        assert_eq!(p.source, "orders");
        assert_eq!(p.definition_version, 1);
        assert!(c.table("missing").is_none());
    }

    #[test]
    fn rejects_duplicate_names() {
        let mut c = Catalog::new();
        c.register_table("orders", 1).unwrap();
        assert!(matches!(
            c.register_table("orders", 2),
            Err(Error::DuplicateTable { .. })
        ));
        c.register_projection("p", "orders", 1).unwrap();
        assert!(matches!(
            c.register_projection("p", "orders", 2),
            Err(Error::DuplicateProjection { .. })
        ));
        // A failed registration does not bump the version.
        assert_eq!(c.version(), 2);
    }
}
