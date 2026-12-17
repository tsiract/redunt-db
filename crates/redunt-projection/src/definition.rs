//! Typed declarative projection definitions (ADR-006, `projection-engine.md` §1–§3).
//!
//! A [`ProjectionDefinition`] is the strict, validated description of a physical
//! projection: its sources, the equi-join relations that resolve them, its output
//! columns (each with typed origin + lineage), its primary key, and its independent
//! indexes. This is the internal AST the engine consumes; SQL parsing is not
//! required (`PLAN.md` §5).
//!
//! `REFERENCES` semantics: a [`FieldOrigin::SourceColumn`] is a **materialized
//! source-field mapping**, not a foreign key and not a stored pointer
//! (`projection-engine.md` §1). No arbitrary executable user code is permitted:
//! the only transformations are the closed set encoded by [`FieldOrigin`].

use redunt_core::schema::{ColumnId, ColumnType, ID_COLUMN};
use redunt_core::Value;
use redunt_index::IndexKind;

use crate::codec::{Reader, Writer};
use crate::error::{Error, Result};

/// A stable numeric projection identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectionId(pub u32);

impl std::fmt::Display for ProjectionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A validated projection name (`[A-Za-z_][A-Za-z0-9_]*`, ≤ 63 chars).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProjectionName(String);

impl ProjectionName {
    /// Validate and wrap `name`.
    pub fn new(name: impl Into<String>) -> Result<Self> {
        let name = name.into();
        let mut chars = name.chars();
        match chars.next() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
            _ => {
                return Err(Error::InvalidDefinition(format!(
                    "projection name {name:?} must start with a letter or underscore"
                )))
            }
        }
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(Error::InvalidDefinition(format!(
                "projection name {name:?} may only contain [A-Za-z0-9_]"
            )));
        }
        if name.len() > 63 {
            return Err(Error::InvalidDefinition(format!(
                "projection name {name:?} exceeds 63 characters"
            )));
        }
        Ok(ProjectionName(name))
    }

    /// The raw name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The shape of the projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectionKind {
    /// One output row per anchor source row (optionally joined to parents).
    Row,
    /// One output row per distinct value of `group_by` output fields, with
    /// incrementally maintained aggregates over one-to-many related source rows.
    Aggregate {
        /// Output field names forming the group key.
        group_by: Vec<String>,
    },
}

/// A declared source: an authoritative table bound to a query-local alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRef {
    /// Query-local alias (unique within the definition).
    pub alias: String,
    /// The authoritative source table id.
    pub table_id: u64,
}

/// One side of an equi-join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JoinKey {
    /// The alias being joined.
    pub alias: String,
    /// The column on that alias.
    pub column: ColumnId,
}

/// An explicit equi-join relation between two sources.
///
/// `left = right`; the *right* key must be the right source's id column
/// ([`ID_COLUMN`]) so a change to either side resolves the other by direct fetch
/// or by the maintained relation index. This is a documented M4 boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relation {
    /// A unique relation name (for stable index namespacing).
    pub name: String,
    /// The child/referencing side.
    pub left: JoinKey,
    /// The parent/referenced side (id column).
    pub right: JoinKey,
}

/// An incremental aggregate function.
///
/// `COUNT` is not an [`AggFunc`]: it is [`FieldOrigin::Count`], because it counts
/// related rows rather than aggregating a column value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AggFunc {
    /// Sum of a related column.
    Sum,
    /// Minimum of a related column.
    Min,
    /// Maximum of a related column.
    Max,
}

/// A closed arithmetic expression over previously declared output fields.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// Reference to another output field by name.
    Field(String),
    /// A literal constant.
    Const(Value),
    /// `a + b`.
    Add(Box<Expr>, Box<Expr>),
    /// `a - b`.
    Sub(Box<Expr>, Box<Expr>),
    /// `a * b`.
    Mul(Box<Expr>, Box<Expr>),
    /// `a / b`.
    Div(Box<Expr>, Box<Expr>),
}

impl Expr {
    /// Collect the output-field names referenced by this expression.
    pub fn referenced_fields(&self, out: &mut Vec<String>) {
        match self {
            Expr::Field(name) => out.push(name.clone()),
            Expr::Const(_) => {}
            Expr::Add(a, b) | Expr::Sub(a, b) | Expr::Mul(a, b) | Expr::Div(a, b) => {
                a.referenced_fields(out);
                b.referenced_fields(out);
            }
        }
    }
}

/// How an output column is produced.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldOrigin {
    /// Materialize a source column (lineage: `alias.column`).
    SourceColumn {
        /// Source alias.
        alias: String,
        /// Source column.
        column: ColumnId,
    },
    /// COUNT over the related rows of `alias` (aggregate projections only).
    Count {
        /// The related source alias.
        alias: String,
    },
    /// SUM/MIN/MAX over `alias.column` (aggregate projections only).
    Aggregate {
        /// The function.
        func: AggFunc,
        /// The related source alias.
        alias: String,
        /// The aggregated source column.
        column: ColumnId,
    },
    /// A constant literal.
    Const(Value),
    /// A closed arithmetic expression over earlier output fields.
    Arithmetic(Expr),
}

/// One output column of the projection.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputField {
    /// Output column name (unique within the projection).
    pub name: String,
    /// Declared logical type.
    pub ty: ColumnType,
    /// Whether `NULL` is permitted.
    pub nullable: bool,
    /// How the value is produced.
    pub origin: FieldOrigin,
}

/// An independent projection index definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexDef {
    /// Index name (unique within the projection).
    pub name: String,
    /// Ordered (range) or hash (equality).
    pub kind: IndexKind,
    /// Output field names making up the (composite) key, in order.
    pub columns: Vec<String>,
}

/// A queryable lineage entry: which authoritative column a destination column
/// materializes from (`projection-engine.md` §2.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineageEntry {
    /// Destination projection field name.
    pub destination: String,
    /// Authoritative source alias.
    pub source_alias: String,
    /// Authoritative table id.
    pub source_table: u64,
    /// Authoritative source column (or [`ID_COLUMN`]).
    pub source_column: ColumnId,
    /// The transformation: `materialized`, `count`, `sum`, `min`, `max`,
    /// `expression`, or `const`.
    pub transformation: &'static str,
}

/// The full, validated definition of a physical projection.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectionDefinition {
    /// Stable projection id.
    pub id: ProjectionId,
    /// Projection name.
    pub name: ProjectionName,
    /// Schema version (bumped on every definition change).
    pub version: u32,
    /// Projection shape.
    pub kind: ProjectionKind,
    /// Alias of the driving (anchor) source.
    pub anchor: String,
    /// Declared sources.
    pub sources: Vec<SourceRef>,
    /// Equi-join relations.
    pub relations: Vec<Relation>,
    /// Output columns in declaration order.
    pub fields: Vec<OutputField>,
    /// Output field names forming the primary key.
    pub primary_key: Vec<String>,
    /// Independent indexes.
    pub indexes: Vec<IndexDef>,
}

/// A mutable definition builder (validates on [`ProjectionDefinitionBuilder::build`]).
#[derive(Clone, Debug)]
pub struct ProjectionDefinitionBuilder {
    id: ProjectionId,
    name: ProjectionName,
    version: u32,
    kind: ProjectionKind,
    anchor: String,
    sources: Vec<SourceRef>,
    relations: Vec<Relation>,
    fields: Vec<OutputField>,
    primary_key: Vec<String>,
    indexes: Vec<IndexDef>,
}

impl ProjectionDefinitionBuilder {
    /// Start building a named projection with id `id`.
    pub fn new(id: ProjectionId, name: impl Into<String>) -> Result<Self> {
        Ok(builder_new(
            id,
            ProjectionName::new(name)?,
            1,
            ProjectionKind::Row,
            String::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ))
    }

    /// Set the projection shape.
    pub fn kind(mut self, kind: ProjectionKind) -> Self {
        self.kind = kind;
        self
    }

    /// Set the anchor source alias.
    pub fn anchor(mut self, alias: impl Into<String>) -> Self {
        self.anchor = alias.into();
        self
    }

    /// Add a source.
    pub fn source(mut self, alias: impl Into<String>, table_id: u64) -> Self {
        self.sources.push(SourceRef {
            alias: alias.into(),
            table_id,
        });
        self
    }

    /// Add an equi-join relation (`left = right`).
    pub fn relation(mut self, name: impl Into<String>, left: JoinKey, right: JoinKey) -> Self {
        self.relations.push(Relation {
            name: name.into(),
            left,
            right,
        });
        self
    }

    /// Add an output field.
    pub fn field(mut self, field: OutputField) -> Self {
        self.fields.push(field);
        self
    }

    /// Set the primary key (output field names).
    pub fn primary_key(mut self, cols: impl IntoIterator<Item = String>) -> Self {
        self.primary_key = cols.into_iter().collect();
        self
    }

    /// Add an independent index.
    pub fn index(mut self, def: IndexDef) -> Self {
        self.indexes.push(def);
        self
    }

    /// Validate and produce the definition.
    pub fn build(self) -> Result<ProjectionDefinition> {
        let def = ProjectionDefinition {
            id: self.id,
            name: self.name,
            version: self.version,
            kind: self.kind,
            anchor: self.anchor,
            sources: self.sources,
            relations: self.relations,
            fields: self.fields,
            primary_key: self.primary_key,
            indexes: self.indexes,
        };
        def.validate()?;
        Ok(def)
    }
}

#[allow(clippy::too_many_arguments)]
fn builder_new(
    id: ProjectionId,
    name: ProjectionName,
    version: u32,
    kind: ProjectionKind,
    anchor: String,
    sources: Vec<SourceRef>,
    relations: Vec<Relation>,
    fields: Vec<OutputField>,
    primary_key: Vec<String>,
    indexes: Vec<IndexDef>,
) -> ProjectionDefinitionBuilder {
    ProjectionDefinitionBuilder {
        id,
        name,
        version,
        kind,
        anchor,
        sources,
        relations,
        fields,
        primary_key,
        indexes,
    }
}

impl ProjectionDefinition {
    /// A builder for a fresh definition (`version = 1`).
    pub fn builder(
        id: ProjectionId,
        name: impl Into<String>,
    ) -> Result<ProjectionDefinitionBuilder> {
        ProjectionDefinitionBuilder::new(id, name)
    }

    /// Look up a source by alias.
    pub fn source(&self, alias: &str) -> Option<&SourceRef> {
        self.sources.iter().find(|s| s.alias == alias)
    }

    /// Look up an output field by name.
    pub fn field(&self, name: &str) -> Option<&OutputField> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// The index (position) of an output field.
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }

    /// The output columns as `redunt-core` [`redunt_core::schema::Column`]s (the
    /// physical projection schema; column ids are positional + 2, reserving
    /// [`ID_COLUMN`] for the record header).
    pub fn output_columns(&self) -> Vec<redunt_core::schema::Column> {
        self.fields
            .iter()
            .enumerate()
            .map(|(i, f)| redunt_core::schema::Column {
                id: ColumnId(2 + i as u32),
                name: f.name.clone(),
                ty: f.ty,
                nullable: f.nullable,
            })
            .collect()
    }

    /// The output field name for a positional index.
    pub fn field_name_at(&self, index: usize) -> Option<&str> {
        self.fields.get(index).map(|f| f.name.as_str())
    }

    /// The set of source table ids this projection reads (its source dependencies).
    pub fn source_tables(&self) -> Vec<u64> {
        let mut tables: Vec<u64> = self.sources.iter().map(|s| s.table_id).collect();
        tables.sort_unstable();
        tables.dedup();
        tables
    }

    /// The source aliases related (one hop) to `alias` via the relations.
    pub fn neighbours(&self, alias: &str) -> Vec<&Relation> {
        self.relations
            .iter()
            .filter(|r| r.left.alias == alias || r.right.alias == alias)
            .collect()
    }

    /// The full lineage of the projection (`projection-engine.md` §2.2).
    pub fn lineage(&self) -> Vec<LineageEntry> {
        let mut out = Vec::new();
        for f in &self.fields {
            match &f.origin {
                FieldOrigin::SourceColumn { alias, column } => {
                    if let Some(src) = self.source(alias) {
                        out.push(LineageEntry {
                            destination: f.name.clone(),
                            source_alias: alias.clone(),
                            source_table: src.table_id,
                            source_column: *column,
                            transformation: "materialized",
                        });
                    }
                }
                FieldOrigin::Count { alias } => {
                    if let Some(src) = self.source(alias) {
                        out.push(LineageEntry {
                            destination: f.name.clone(),
                            source_alias: alias.clone(),
                            source_table: src.table_id,
                            source_column: ID_COLUMN,
                            transformation: "count",
                        });
                    }
                }
                FieldOrigin::Aggregate {
                    func,
                    alias,
                    column,
                } => {
                    if let Some(src) = self.source(alias) {
                        out.push(LineageEntry {
                            destination: f.name.clone(),
                            source_alias: alias.clone(),
                            source_table: src.table_id,
                            source_column: *column,
                            transformation: match func {
                                AggFunc::Sum => "sum",
                                AggFunc::Min => "min",
                                AggFunc::Max => "max",
                            },
                        });
                    }
                }
                FieldOrigin::Arithmetic(expr) => {
                    let mut refs = Vec::new();
                    expr.referenced_fields(&mut refs);
                    for name in refs {
                        if let Some(dep) = self.field(&name) {
                            if let FieldOrigin::SourceColumn { alias, column } = &dep.origin {
                                if let Some(src) = self.source(alias) {
                                    out.push(LineageEntry {
                                        destination: f.name.clone(),
                                        source_alias: alias.clone(),
                                        source_table: src.table_id,
                                        source_column: *column,
                                        transformation: "expression",
                                    });
                                }
                            }
                        }
                    }
                }
                FieldOrigin::Const(_) => {
                    out.push(LineageEntry {
                        destination: f.name.clone(),
                        source_alias: String::new(),
                        source_table: 0,
                        source_column: ID_COLUMN,
                        transformation: "const",
                    });
                }
            }
        }
        out
    }

    /// The dependency graph over source aliases, as adjacency pairs.
    ///
    /// `(from_alias, to_alias)` for every relation, undirected. Used for
    /// connectivity and cycle checks.
    pub fn dependency_edges(&self) -> Vec<(String, String)> {
        self.relations
            .iter()
            .map(|r| (r.left.alias.clone(), r.right.alias.clone()))
            .collect()
    }

    /// Validate every structural and type rule before a build is allowed.
    pub fn validate(&self) -> Result<()> {
        if self.sources.is_empty() {
            return Err(Error::InvalidDefinition("no sources declared".into()));
        }
        if self.fields.is_empty() {
            return Err(Error::InvalidDefinition("no output fields declared".into()));
        }
        // Unique aliases; anchor present.
        let mut aliases = std::collections::BTreeSet::new();
        for s in &self.sources {
            if s.alias.is_empty() {
                return Err(Error::InvalidDefinition("empty source alias".into()));
            }
            if !aliases.insert(s.alias.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "duplicate source alias {:?}",
                    s.alias
                )));
            }
        }
        if !aliases.contains(self.anchor.as_str()) {
            return Err(Error::InvalidDefinition(format!(
                "anchor {:?} is not a declared source",
                self.anchor
            )));
        }
        // Unique field names.
        let mut names = std::collections::BTreeSet::new();
        for f in &self.fields {
            if f.name.is_empty() {
                return Err(Error::InvalidDefinition("empty output field name".into()));
            }
            if !names.insert(f.name.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "duplicate output field {:?}",
                    f.name
                )));
            }
        }
        // Primary key: non-empty, existing, non-nullable.
        if self.primary_key.is_empty() {
            return Err(Error::InvalidDefinition("empty primary key".into()));
        }
        let mut pk_seen = std::collections::BTreeSet::new();
        for col in &self.primary_key {
            let field = self.field(col).ok_or_else(|| {
                Error::InvalidDefinition(format!(
                    "primary key field {col:?} is not an output field"
                ))
            })?;
            if field.nullable {
                return Err(Error::InvalidDefinition(format!(
                    "primary key field {col:?} must be NOT NULL"
                )));
            }
            if !pk_seen.insert(col.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "duplicate primary key field {col:?}"
                )));
            }
        }
        // Relations reference declared aliases; right key must be the id column.
        let mut rel_names = std::collections::BTreeSet::new();
        for r in &self.relations {
            if !rel_names.insert(r.name.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "duplicate relation name {:?}",
                    r.name
                )));
            }
            if !aliases.contains(r.left.alias.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "relation {:?} left alias {:?} is not a declared source",
                    r.name, r.left.alias
                )));
            }
            if !aliases.contains(r.right.alias.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "relation {:?} right alias {:?} is not a declared source",
                    r.name, r.right.alias
                )));
            }
            if r.left.alias == r.right.alias {
                return Err(Error::InvalidDefinition(format!(
                    "relation {:?} joins {:?} to itself",
                    r.name, r.left.alias
                )));
            }
            if r.right.column != ID_COLUMN {
                return Err(Error::Unsupported(format!(
                    "relation {:?} must join to the right source's id column (column {}); \
                     non-id join targets are out of M4 scope",
                    r.name, ID_COLUMN.0
                )));
            }
        }
        // The relation graph must connect every source to the anchor, acyclically.
        self.validate_connected_acyclic()?;
        // Field origins.
        for f in &self.fields {
            self.validate_origin(f)?;
        }
        // Kind-specific rules.
        match &self.kind {
            ProjectionKind::Row => {
                for f in &self.fields {
                    if matches!(
                        f.origin,
                        FieldOrigin::Count { .. } | FieldOrigin::Aggregate { .. }
                    ) {
                        return Err(Error::InvalidDefinition(format!(
                            "row projection field {:?} uses an aggregate origin",
                            f.name
                        )));
                    }
                }
            }
            ProjectionKind::Aggregate { group_by } => {
                if group_by.is_empty() {
                    return Err(Error::InvalidDefinition(
                        "aggregate projection requires at least one group-by field".into(),
                    ));
                }
                for g in group_by {
                    let field = self.field(g).ok_or_else(|| {
                        Error::InvalidDefinition(format!(
                            "group-by field {g:?} is not an output field"
                        ))
                    })?;
                    let FieldOrigin::SourceColumn { alias, .. } = &field.origin else {
                        return Err(Error::InvalidDefinition(format!(
                            "group-by field {g:?} must be a materialized source column"
                        )));
                    };
                    if *alias != self.anchor {
                        return Err(Error::InvalidDefinition(format!(
                            "group-by field {g:?} must come from the anchor {:?}",
                            self.anchor
                        )));
                    }
                }
                // Group-by must cover the primary key's source-derived fields, and
                // non-aggregate fields must be group keys.
                for f in &self.fields {
                    match &f.origin {
                        FieldOrigin::SourceColumn { .. } | FieldOrigin::Const(_) => {
                            if !group_by.contains(&f.name) {
                                return Err(Error::InvalidDefinition(format!(
                                    "aggregate field {:?} is a bare source column and must be a group-by key",
                                    f.name
                                )));
                            }
                        }
                        FieldOrigin::Arithmetic(expr) => {
                            let mut refs = Vec::new();
                            expr.referenced_fields(&mut refs);
                            for r in refs {
                                if !group_by.contains(&r) {
                                    let dep = self.field(&r).ok_or_else(|| {
                                        Error::InvalidDefinition(format!(
                                            "expression field {:?} references unknown field {r:?}",
                                            f.name
                                        ))
                                    })?;
                                    if !matches!(
                                        dep.origin,
                                        FieldOrigin::Aggregate { .. } | FieldOrigin::Count { .. }
                                    ) {
                                        return Err(Error::InvalidDefinition(format!(
                                            "expression field {:?} references non-aggregate field {r:?} that is not a group key",
                                            f.name
                                        )));
                                    }
                                }
                            }
                        }
                        FieldOrigin::Count { .. } | FieldOrigin::Aggregate { .. } => {}
                    }
                }
            }
        }
        // Indexes reference existing fields.
        for idx in &self.indexes {
            if idx.columns.is_empty() {
                return Err(Error::InvalidDefinition(format!(
                    "index {:?} has no columns",
                    idx.name
                )));
            }
            for c in &idx.columns {
                if self.field(c).is_none() {
                    return Err(Error::InvalidDefinition(format!(
                        "index {:?} references unknown field {c:?}",
                        idx.name
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_origin(&self, f: &OutputField) -> Result<()> {
        match &f.origin {
            FieldOrigin::SourceColumn { alias, column } => {
                if self.source(alias).is_none() {
                    return Err(Error::InvalidDefinition(format!(
                        "field {:?} references unknown source alias {alias:?}",
                        f.name
                    )));
                }
                if *column == ID_COLUMN {
                    // The implicit id column is always present on a source.
                    return Ok(());
                }
                let _ = column;
                Ok(())
            }
            FieldOrigin::Count { alias } => {
                if alias == &self.anchor {
                    return Err(Error::InvalidDefinition(format!(
                        "field {:?} counts the anchor {:?}; COUNT must aggregate related rows",
                        f.name, self.anchor
                    )));
                }
                if self.related_directly(&self.anchor, alias) {
                    Ok(())
                } else {
                    Err(Error::InvalidDefinition(format!(
                        "field {:?} counts source {alias:?}, which is not directly related to the anchor",
                        f.name
                    )))
                }
            }
            FieldOrigin::Aggregate { alias, .. } => {
                if !self.related_directly(&self.anchor, alias) {
                    return Err(Error::InvalidDefinition(format!(
                        "field {:?} aggregates source {alias:?}, which is not directly related to the anchor",
                        f.name
                    )));
                }
                Ok(())
            }
            FieldOrigin::Const(_) => Ok(()),
            FieldOrigin::Arithmetic(_) => Ok(()),
        }
    }

    fn related_directly(&self, a: &str, b: &str) -> bool {
        self.relations.iter().any(|r| {
            (r.left.alias == a && r.right.alias == b) || (r.left.alias == b && r.right.alias == a)
        })
    }

    /// Every source must be reachable from the anchor, and the relation graph must
    /// be acyclic (a join tree/forest rooted at the anchor).
    fn validate_connected_acyclic(&self) -> Result<()> {
        // Undirected adjacency.
        let mut adj: std::collections::BTreeMap<&str, Vec<&str>> =
            std::collections::BTreeMap::new();
        for s in &self.sources {
            adj.entry(s.alias.as_str()).or_default();
        }
        for r in &self.relations {
            adj.entry(r.left.alias.as_str())
                .or_default()
                .push(r.right.alias.as_str());
            adj.entry(r.right.alias.as_str())
                .or_default()
                .push(r.left.alias.as_str());
        }
        // Connectivity from the anchor.
        let mut seen = std::collections::BTreeSet::new();
        let mut stack = vec![self.anchor.as_str()];
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            for n in adj.get(node).into_iter().flatten() {
                stack.push(n);
            }
        }
        for s in &self.sources {
            if !seen.contains(s.alias.as_str()) {
                return Err(Error::InvalidDefinition(format!(
                    "source {:?} is not connected to the anchor {:?}",
                    s.alias, self.anchor
                )));
            }
        }
        // Cycle detection: a graph with more edges than (nodes - 1) per connected
        // component has a cycle. Since we require the whole thing connected, the
        // edges must be exactly nodes-1 in a tree.
        let n = self.sources.len();
        let e = self.relations.len();
        if e > n.saturating_sub(1) {
            return Err(Error::Cycle(format!(
                "relation graph has {e} edges over {n} sources, which implies a cycle"
            )));
        }
        // Confirm acyclicity with a DFS that rejects back edges. `adj` is an
        // undirected adjacency map, so we must ignore the edge back to the node
        // we arrived from (the parent); any other already-visited neighbour is a
        // genuine back edge and therefore a cycle.
        let mut visited: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        fn dfs<'a>(
            node: &'a str,
            parent: Option<&'a str>,
            adj: &std::collections::BTreeMap<&'a str, Vec<&'a str>>,
            visited: &mut std::collections::BTreeSet<&'a str>,
        ) -> Result<()> {
            visited.insert(node);
            for n in adj.get(node).into_iter().flatten().copied() {
                if Some(n) == parent {
                    continue;
                }
                if !visited.insert(n) {
                    return Err(Error::Cycle(format!(
                        "relation graph contains a cycle through {node:?} -> {n:?}"
                    )));
                }
                dfs(n, Some(node), adj, visited)?;
            }
            Ok(())
        }
        for s in &self.sources {
            if !visited.contains(s.alias.as_str()) {
                dfs(s.alias.as_str(), None, &adj, &mut visited)?;
            }
        }
        Ok(())
    }

    /// Encode to durable bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.id.0);
        w.str(self.name.as_str());
        w.u32(self.version);
        // kind
        match &self.kind {
            ProjectionKind::Row => w.u8(0),
            ProjectionKind::Aggregate { group_by } => {
                w.u8(1);
                w.varint(group_by.len() as u64);
                for g in group_by {
                    w.str(g);
                }
            }
        }
        w.str(&self.anchor);
        w.varint(self.sources.len() as u64);
        for s in &self.sources {
            w.str(&s.alias);
            w.varint(s.table_id);
        }
        w.varint(self.relations.len() as u64);
        for r in &self.relations {
            w.str(&r.name);
            w.str(&r.left.alias);
            w.u32(r.left.column.0);
            w.str(&r.right.alias);
            w.u32(r.right.column.0);
        }
        w.varint(self.fields.len() as u64);
        for f in &self.fields {
            w.str(&f.name);
            w.u8(encode_column_type(f.ty));
            w.bool(f.nullable);
            encode_origin(&mut w, &f.origin);
        }
        w.varint(self.primary_key.len() as u64);
        for p in &self.primary_key {
            w.str(p);
        }
        w.varint(self.indexes.len() as u64);
        for idx in &self.indexes {
            w.str(&idx.name);
            w.u8(match idx.kind {
                IndexKind::Hash => 0,
                IndexKind::Ordered => 1,
            });
            w.varint(idx.columns.len() as u64);
            for c in &idx.columns {
                w.str(c);
            }
        }
        w.buf
    }

    /// Decode durable bytes produced by [`ProjectionDefinition::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        let id = ProjectionId(r.u32()?);
        let name = ProjectionName::new(r.string()?)?;
        let version = r.u32()?;
        let kind = match r.u8()? {
            0 => ProjectionKind::Row,
            1 => {
                let n = r.varint()? as usize;
                let mut group_by = Vec::with_capacity(n);
                for _ in 0..n {
                    group_by.push(r.string()?);
                }
                ProjectionKind::Aggregate { group_by }
            }
            t => return Err(Error::Corrupt(format!("unknown projection kind {t}"))),
        };
        let anchor = r.string()?;
        let n_sources = r.varint()? as usize;
        let mut sources = Vec::with_capacity(n_sources);
        for _ in 0..n_sources {
            let alias = r.string()?;
            let table_id = r.varint()?;
            sources.push(SourceRef { alias, table_id });
        }
        let n_rels = r.varint()? as usize;
        let mut relations = Vec::with_capacity(n_rels);
        for _ in 0..n_rels {
            let name = r.string()?;
            let left = JoinKey {
                alias: r.string()?,
                column: ColumnId(r.u32()?),
            };
            let right = JoinKey {
                alias: r.string()?,
                column: ColumnId(r.u32()?),
            };
            relations.push(Relation { name, left, right });
        }
        let n_fields = r.varint()? as usize;
        let mut fields = Vec::with_capacity(n_fields);
        for _ in 0..n_fields {
            let name = r.string()?;
            let ty = decode_column_type(r.u8()?)?;
            let nullable = r.bool()?;
            let origin = decode_origin(&mut r)?;
            fields.push(OutputField {
                name,
                ty,
                nullable,
                origin,
            });
        }
        let n_pk = r.varint()? as usize;
        let mut primary_key = Vec::with_capacity(n_pk);
        for _ in 0..n_pk {
            primary_key.push(r.string()?);
        }
        let n_idx = r.varint()? as usize;
        let mut indexes = Vec::with_capacity(n_idx);
        for _ in 0..n_idx {
            let name = r.string()?;
            let kind = match r.u8()? {
                0 => IndexKind::Hash,
                1 => IndexKind::Ordered,
                t => return Err(Error::Corrupt(format!("unknown index kind {t}"))),
            };
            let n_cols = r.varint()? as usize;
            let mut columns = Vec::with_capacity(n_cols);
            for _ in 0..n_cols {
                columns.push(r.string()?);
            }
            indexes.push(IndexDef {
                name,
                kind,
                columns,
            });
        }
        r.finish()?;
        Ok(ProjectionDefinition {
            id,
            name,
            version,
            kind,
            anchor,
            sources,
            relations,
            fields,
            primary_key,
            indexes,
        })
    }
}

fn encode_column_type(ty: ColumnType) -> u8 {
    match ty {
        ColumnType::Bool => 0,
        ColumnType::Int => 1,
        ColumnType::Float => 2,
        ColumnType::Decimal => 3,
        ColumnType::String => 4,
        ColumnType::Bytes => 5,
        ColumnType::Uuid => 6,
        ColumnType::Timestamp => 7,
        ColumnType::Json => 8,
    }
}

fn decode_column_type(tag: u8) -> Result<ColumnType> {
    Ok(match tag {
        0 => ColumnType::Bool,
        1 => ColumnType::Int,
        2 => ColumnType::Float,
        3 => ColumnType::Decimal,
        4 => ColumnType::String,
        5 => ColumnType::Bytes,
        6 => ColumnType::Uuid,
        7 => ColumnType::Timestamp,
        8 => ColumnType::Json,
        t => return Err(Error::Corrupt(format!("unknown column type {t}"))),
    })
}

fn encode_origin(w: &mut Writer, origin: &FieldOrigin) {
    match origin {
        FieldOrigin::SourceColumn { alias, column } => {
            w.u8(0);
            w.str(alias);
            w.u32(column.0);
        }
        FieldOrigin::Const(v) => {
            w.u8(1);
            w.value(v);
        }
        FieldOrigin::Arithmetic(expr) => {
            w.u8(2);
            encode_expr(w, expr);
        }
        FieldOrigin::Count { alias } => {
            w.u8(3);
            w.str(alias);
        }
        FieldOrigin::Aggregate {
            func,
            alias,
            column,
        } => {
            w.u8(4);
            w.u8(match func {
                AggFunc::Sum => 0,
                AggFunc::Min => 1,
                AggFunc::Max => 2,
            });
            w.str(alias);
            w.u32(column.0);
        }
    }
}

fn decode_origin(r: &mut Reader<'_>) -> Result<FieldOrigin> {
    Ok(match r.u8()? {
        0 => FieldOrigin::SourceColumn {
            alias: r.string()?,
            column: ColumnId(r.u32()?),
        },
        1 => FieldOrigin::Const(r.value()?),
        2 => FieldOrigin::Arithmetic(decode_expr(r)?),
        3 => FieldOrigin::Count { alias: r.string()? },
        4 => FieldOrigin::Aggregate {
            func: match r.u8()? {
                0 => AggFunc::Sum,
                1 => AggFunc::Min,
                2 => AggFunc::Max,
                t => return Err(Error::Corrupt(format!("unknown aggregate func {t}"))),
            },
            alias: r.string()?,
            column: ColumnId(r.u32()?),
        },
        t => return Err(Error::Corrupt(format!("unknown field origin {t}"))),
    })
}

fn encode_expr(w: &mut Writer, expr: &Expr) {
    match expr {
        Expr::Field(name) => {
            w.u8(0);
            w.str(name);
        }
        Expr::Const(v) => {
            w.u8(1);
            w.value(v);
        }
        Expr::Add(a, b) => {
            w.u8(2);
            encode_expr(w, a);
            encode_expr(w, b);
        }
        Expr::Sub(a, b) => {
            w.u8(3);
            encode_expr(w, a);
            encode_expr(w, b);
        }
        Expr::Mul(a, b) => {
            w.u8(4);
            encode_expr(w, a);
            encode_expr(w, b);
        }
        Expr::Div(a, b) => {
            w.u8(5);
            encode_expr(w, a);
            encode_expr(w, b);
        }
    }
}

fn decode_expr(r: &mut Reader<'_>) -> Result<Expr> {
    Ok(match r.u8()? {
        0 => Expr::Field(r.string()?),
        1 => Expr::Const(r.value()?),
        2 => Expr::Add(Box::new(decode_expr(r)?), Box::new(decode_expr(r)?)),
        3 => Expr::Sub(Box::new(decode_expr(r)?), Box::new(decode_expr(r)?)),
        4 => Expr::Mul(Box::new(decode_expr(r)?), Box::new(decode_expr(r)?)),
        5 => Expr::Div(Box::new(decode_expr(r)?), Box::new(decode_expr(r)?)),
        t => return Err(Error::Corrupt(format!("unknown expression node {t}"))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order_flat() -> ProjectionDefinition {
        ProjectionDefinition::builder(ProjectionId(1), "order_flat")
            .unwrap()
            .kind(ProjectionKind::Row)
            .anchor("orders")
            .source("orders", 10)
            .source("users", 20)
            .relation(
                "orders_user",
                JoinKey {
                    alias: "orders".into(),
                    column: ColumnId(2), // orders.user_id
                },
                JoinKey {
                    alias: "users".into(),
                    column: ID_COLUMN,
                },
            )
            .field(OutputField {
                name: "order_id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "orders".into(),
                    column: ID_COLUMN,
                },
            })
            .field(OutputField {
                name: "customer_name".into(),
                ty: ColumnType::String,
                nullable: true,
                origin: FieldOrigin::SourceColumn {
                    alias: "users".into(),
                    column: ColumnId(2),
                },
            })
            .primary_key(vec!["order_id".into()])
            .build()
            .unwrap()
    }

    #[test]
    fn valid_definition_roundtrips() {
        let def = order_flat();
        let bytes = def.encode();
        let back = ProjectionDefinition::decode(&bytes).unwrap();
        assert_eq!(def, back);
    }

    #[test]
    fn lineage_is_materialized() {
        let def = order_flat();
        let lineage = def.lineage();
        assert!(lineage.iter().any(|l| l.destination == "customer_name"
            && l.source_table == 20
            && l.transformation == "materialized"));
    }

    #[test]
    fn rejects_unknown_anchor() {
        let err = ProjectionDefinition::builder(ProjectionId(2), "p")
            .unwrap()
            .anchor("nope")
            .source("orders", 10)
            .field(OutputField {
                name: "id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "orders".into(),
                    column: ID_COLUMN,
                },
            })
            .primary_key(vec!["id".into()])
            .build();
        assert!(err.is_err());
    }

    #[test]
    fn detects_join_cycle() {
        let err = ProjectionDefinition::builder(ProjectionId(3), "cyc")
            .unwrap()
            .anchor("a")
            .source("a", 1)
            .source("b", 2)
            .source("c", 3)
            .relation(
                "ab",
                JoinKey {
                    alias: "a".into(),
                    column: ColumnId(2),
                },
                JoinKey {
                    alias: "b".into(),
                    column: ID_COLUMN,
                },
            )
            .relation(
                "bc",
                JoinKey {
                    alias: "b".into(),
                    column: ColumnId(2),
                },
                JoinKey {
                    alias: "c".into(),
                    column: ID_COLUMN,
                },
            )
            .relation(
                "ca",
                JoinKey {
                    alias: "c".into(),
                    column: ColumnId(2),
                },
                JoinKey {
                    alias: "a".into(),
                    column: ID_COLUMN,
                },
            )
            .field(OutputField {
                name: "id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "a".into(),
                    column: ID_COLUMN,
                },
            })
            .primary_key(vec!["id".into()])
            .build();
        assert!(matches!(err, Err(Error::Cycle(_))));
    }

    #[test]
    fn rejects_nullable_primary_key() {
        let err = ProjectionDefinition::builder(ProjectionId(4), "p")
            .unwrap()
            .anchor("a")
            .source("a", 1)
            .field(OutputField {
                name: "id".into(),
                ty: ColumnType::Uuid,
                nullable: true,
                origin: FieldOrigin::SourceColumn {
                    alias: "a".into(),
                    column: ID_COLUMN,
                },
            })
            .primary_key(vec!["id".into()])
            .build();
        assert!(err.is_err());
    }

    #[test]
    fn aggregate_requires_group_by() {
        let err = ProjectionDefinition::builder(ProjectionId(5), "agg")
            .unwrap()
            .kind(ProjectionKind::Aggregate { group_by: vec![] })
            .anchor("orders")
            .source("orders", 10)
            .field(OutputField {
                name: "order_id".into(),
                ty: ColumnType::Uuid,
                nullable: false,
                origin: FieldOrigin::SourceColumn {
                    alias: "orders".into(),
                    column: ID_COLUMN,
                },
            })
            .primary_key(vec!["order_id".into()])
            .build();
        assert!(err.is_err());
    }
}
