use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use storage_core::PgType;
use storage_engine::RelFileNode;
use thiserror::Error;

pub const DEFAULT_TABLESPACE_OID: u32 = 1663; // pg_default
pub const DEFAULT_DATABASE_OID: u32 = 5;    // postgres
pub const FIRST_USER_OID: u32 = 16384;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ColumnMetadata {
    pub name: String,
    pub type_oid: u32,
    pub nullable: bool,
    pub attnum: i16,
}

impl ColumnMetadata {
    pub fn pg_type(&self) -> Option<PgType> {
        PgType::from_oid(self.type_oid)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TableMetadata {
    pub oid: u32,
    pub db_oid: u32,
    pub schema: String,
    pub name: String,
    pub columns: Vec<ColumnMetadata>,
}

impl TableMetadata {
    pub fn rel_file_node(&self) -> RelFileNode {
        RelFileNode {
            spc_oid: DEFAULT_TABLESPACE_OID,
            db_oid: self.db_oid,
            rel_oid: self.oid,
        }
    }

    pub fn column_types(&self) -> Vec<PgType> {
        self.columns
            .iter()
            .filter_map(|c| c.pg_type())
            .collect()
    }

    pub fn find_column(&self, name: &str) -> Option<(usize, &ColumnMetadata)> {
        self.columns
            .iter()
            .enumerate()
            .find(|(_, c)| c.name.eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CatalogState {
    next_oid: u32,
    tables: HashMap<String, TableMetadata>,
}

impl Default for CatalogState {
    fn default() -> Self {
        Self {
            next_oid: FIRST_USER_OID,
            tables: HashMap::new(),
        }
    }
}

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("relation \"{0}\" already exists")]
    TableAlreadyExists(String),
    #[error("relation \"{0}\" does not exist")]
    TableNotFound(String),
}

pub struct Catalog {
    path: PathBuf,
    state: CatalogState,
}

impl Catalog {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, CatalogError> {
        let global_dir = data_dir.as_ref().join("global");
        fs::create_dir_all(&global_dir)?;
        let path = global_dir.join("catalog.json");

        let state = if path.exists() {
            let content = fs::read_to_string(&path)?;
            serde_json::from_str(&content)?
        } else {
            CatalogState::default()
        };

        Ok(Self { path, state })
    }

    fn persist(&self) -> Result<(), CatalogError> {
        let content = serde_json::to_string_pretty(&self.state)?;
        fs::write(&self.path, content)?;
        Ok(())
    }

    fn key(schema: &str, name: &str) -> String {
        format!("{}.{}", schema.to_ascii_lowercase(), name.to_ascii_lowercase())
    }

    pub fn create_table(
        &mut self,
        schema: &str,
        name: &str,
        columns: Vec<(String, PgType, bool)>,
    ) -> Result<TableMetadata, CatalogError> {
        let key = Self::key(schema, name);
        if self.state.tables.contains_key(&key) {
            return Err(CatalogError::TableAlreadyExists(name.to_string()));
        }

        let oid = self.state.next_oid;
        self.state.next_oid += 1;

        let cols = columns
            .into_iter()
            .enumerate()
            .map(|(i, (col_name, ty, nullable))| ColumnMetadata {
                name: col_name,
                type_oid: ty.oid(),
                nullable,
                attnum: (i + 1) as i16,
            })
            .collect();

        let table = TableMetadata {
            oid,
            db_oid: DEFAULT_DATABASE_OID,
            schema: schema.to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
            columns: cols,
        };

        self.state.tables.insert(key, table.clone());
        self.persist()?;
        Ok(table)
    }

    pub fn drop_table(&mut self, schema: &str, name: &str) -> Result<TableMetadata, CatalogError> {
        let key = Self::key(schema, name);
        let removed = self
            .state
            .tables
            .remove(&key)
            .ok_or_else(|| CatalogError::TableNotFound(name.to_string()))?;
        self.persist()?;
        Ok(removed)
    }

    pub fn get_table(&self, schema: &str, name: &str) -> Option<&TableMetadata> {
        self.state.tables.get(&Self::key(schema, name))
    }

    pub fn list_tables(&self) -> Vec<&TableMetadata> {
        let mut tables: Vec<&TableMetadata> = self.state.tables.values().collect();
        tables.sort_by_key(|t| t.oid);
        tables
    }
}
