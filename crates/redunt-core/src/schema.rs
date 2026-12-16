//! Logical schema model (`docs/plans/architecture/data-model.md`).
//!
//! Column IDs are stable and never reused; they are what appears on the wire
//! (`record-format.md` §4.2). The `id` column is implicit: it is carried by the
//! record header, not the field array (`record-format.md` §4.1).

/// A stable column identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ColumnId(pub u32);

/// The logical type of a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnType {
    /// Boolean.
    Bool,
    /// 64-bit signed integer.
    Int,
    /// 64-bit float.
    Float,
    /// Fixed-point decimal.
    Decimal,
    /// UTF-8 text.
    String,
    /// Raw bytes.
    Bytes,
    /// 128-bit UUID.
    Uuid,
    /// Microsecond timestamp.
    Timestamp,
    /// Bounded JSON.
    Json,
}

/// A single column definition.
#[derive(Clone, Debug)]
pub struct Column {
    /// Stable column identifier.
    pub id: ColumnId,
    /// Human-readable name.
    pub name: String,
    /// Logical type.
    pub ty: ColumnType,
    /// Whether the column may be `NULL`.
    pub nullable: bool,
}

/// A table or projection schema.
#[derive(Clone, Debug, Default)]
pub struct Schema {
    /// Table/projection name.
    pub name: String,
    /// Schema version (`record-format.md` §4.1 `schema_version`).
    pub version: u32,
    /// Columns in declaration order.
    pub columns: Vec<Column>,
}

impl Schema {
    /// Look up a column by its stable id.
    pub fn column(&self, id: ColumnId) -> Option<&Column> {
        self.columns.iter().find(|c| c.id == id)
    }

    /// Look up a column by name.
    pub fn column_by_name(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }
}

/// The implicit primary-key column id; it maps to the record header id.
pub const ID_COLUMN: ColumnId = ColumnId(1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_by_id_and_name() {
        let schema = Schema {
            name: "users".into(),
            version: 1,
            columns: vec![Column {
                id: ColumnId(2),
                name: "name".into(),
                ty: ColumnType::String,
                nullable: true,
            }],
        };
        assert_eq!(schema.column(ColumnId(2)).unwrap().name, "name");
        assert_eq!(schema.column_by_name("name").unwrap().id, ColumnId(2));
        assert!(schema.column(ColumnId(1)).is_none());
    }
}
