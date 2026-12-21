use std::path::Path;
use std::sync::{Arc, Mutex};

use catalog::{Catalog, CatalogError, TableMetadata};
use sqlparser::ast::{
    DataType, Delete, Expr, FromTable, Insert, ObjectName, Query, SelectItem, SetExpr, Statement,
    TableFactor, Values,
};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use storage_core::{
    BlockId, Datum, HeapTupleHeader, ItemPointer, PgType, decode_heap_tuple, encode_heap_tuple,
};
use storage_engine::{
    BufferPool, BufferPoolError, DiskError, DiskManager, ForkNum, Snapshot, TransactionManager,
    WalError, WalManager, WalRecordKind,
};
use thiserror::Error;

use crate::eval::{coerce_datum, compare_datums, eval_expr};

#[derive(Debug, Clone)]
pub struct ResultColumn {
    pub name: String,
    pub pg_type: PgType,
}

#[derive(Debug, Clone)]
pub enum QueryResult {
    Rows {
        columns: Vec<ResultColumn>,
        rows: Vec<Vec<Datum>>,
        command_tag: String,
    },
    Command {
        tag: String,
    },
    Empty,
}

#[derive(Debug, Clone)]
pub struct SessionState {
    pub active_xid: Option<u32>,
    pub in_failed_tx: bool,
    pub database: String,
    pub user: String,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            active_xid: None,
            in_failed_tx: false,
            database: "postgres".to_string(),
            user: "postgres".to_string(),
        }
    }
}

#[derive(Debug, Error)]
pub enum SqlError {
    #[error("syntax error: {0}")]
    Syntax(String),
    #[error("catalog error: {0}")]
    Catalog(#[from] CatalogError),
    #[error("disk error: {0}")]
    Disk(#[from] DiskError),
    #[error("buffer pool error: {0}")]
    BufferPool(#[from] BufferPoolError),
    #[error("WAL error: {0}")]
    Wal(#[from] WalError),
    #[error("column \"{0}\" does not exist")]
    UndefinedColumn(String),
    #[error("type mismatch: {0}")]
    TypeMismatch(String),
    #[error("invalid input syntax: {0}")]
    InvalidValue(String),
    #[error("division by zero")]
    DivisionByZero,
    #[error("current transaction is aborted, commands ignored until end of transaction block")]
    TransactionAborted,
    #[error("unsupported feature: {0}")]
    Unsupported(String),
}

impl SqlError {
    pub fn sqlstate(&self) -> &'static str {
        match self {
            SqlError::Syntax(_) => "42601",
            SqlError::Catalog(CatalogError::TableNotFound(_)) => "42P01",
            SqlError::Catalog(CatalogError::TableAlreadyExists(_)) => "42P07",
            SqlError::Catalog(_) => "XX000",
            SqlError::UndefinedColumn(_) => "42703",
            SqlError::TypeMismatch(_) => "42804",
            SqlError::InvalidValue(_) => "22P02",
            SqlError::DivisionByZero => "22012",
            SqlError::TransactionAborted => "25P02",
            SqlError::Unsupported(_) => "0A000",
            SqlError::Disk(_) | SqlError::BufferPool(_) | SqlError::Wal(_) => "XX000",
        }
    }
}

struct EngineInner {
    pool: BufferPool,
    wal: WalManager,
    tx_mgr: TransactionManager,
    catalog: Catalog,
}

#[derive(Clone)]
pub struct DatabaseEngine {
    inner: Arc<Mutex<EngineInner>>,
}

impl DatabaseEngine {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, SqlError> {
        let disk = DiskManager::new(&data_dir)?;
        let mut pool = BufferPool::new(128, disk);
        let wal = WalManager::open(&data_dir)?;
        let records = wal.recover(&mut pool)?;

        let mut tx_mgr = TransactionManager::new();
        let mut committed = Vec::new();
        let mut aborted = Vec::new();
        for rec in &records {
            match rec.kind {
                WalRecordKind::Commit { xid } => committed.push(xid),
                WalRecordKind::Abort { xid } => aborted.push(xid),
                _ => {}
            }
        }
        tx_mgr.restore_xid_state(committed, aborted);

        let catalog = Catalog::open(&data_dir)?;

        Ok(Self {
            inner: Arc::new(Mutex::new(EngineInner {
                pool,
                wal,
                tx_mgr,
                catalog,
            })),
        })
    }

    pub fn flush(&self) -> Result<(), SqlError> {
        let mut inner = self.inner.lock().unwrap();
        inner.pool.flush_all()?;
        Ok(())
    }

    pub fn execute(&self, session: &mut SessionState, sql: &str) -> Result<Vec<QueryResult>, SqlError> {
        let trimmed = sql.trim();
        if trimmed.is_empty() {
            return Ok(vec![QueryResult::Empty]);
        }

        let stmts = Parser::parse_sql(&PostgreSqlDialect {}, trimmed)
            .map_err(|e| SqlError::Syntax(e.to_string()))?;

        if stmts.is_empty() {
            return Ok(vec![QueryResult::Empty]);
        }

        let mut results = Vec::with_capacity(stmts.len());
        for stmt in stmts {
            if session.in_failed_tx {
                match stmt {
                    Statement::Rollback { .. } => {
                        let res = self.exec_stmt(session, stmt)?;
                        results.push(res);
                        continue;
                    }
                    _ => return Err(SqlError::TransactionAborted),
                }
            }

            match self.exec_stmt(session, stmt) {
                Ok(res) => results.push(res),
                Err(err) => {
                    if session.active_xid.is_some() {
                        session.in_failed_tx = true;
                    }
                    return Err(err);
                }
            }
        }
        Ok(results)
    }

    fn exec_stmt(&self, session: &mut SessionState, stmt: Statement) -> Result<QueryResult, SqlError> {
        match stmt {
            Statement::StartTransaction { .. } => {
                if session.active_xid.is_some() {
                    return Ok(QueryResult::Command {
                        tag: "BEGIN".to_string(),
                    });
                }
                let mut inner = self.inner.lock().unwrap();
                session.active_xid = Some(inner.tx_mgr.begin());
                session.in_failed_tx = false;
                Ok(QueryResult::Command {
                    tag: "BEGIN".to_string(),
                })
            }
            Statement::Commit { .. } => {
                if let Some(xid) = session.active_xid.take() {
                    let mut inner = self.inner.lock().unwrap();
                    inner.wal.append(xid, WalRecordKind::Commit { xid })?;
                    inner.tx_mgr.commit(xid);
                    inner.pool.flush_all()?;
                }
                session.in_failed_tx = false;
                Ok(QueryResult::Command {
                    tag: "COMMIT".to_string(),
                })
            }
            Statement::Rollback { .. } => {
                if let Some(xid) = session.active_xid.take() {
                    let mut inner = self.inner.lock().unwrap();
                    inner.wal.append(xid, WalRecordKind::Abort { xid })?;
                    inner.tx_mgr.abort(xid);
                }
                session.in_failed_tx = false;
                Ok(QueryResult::Command {
                    tag: "ROLLBACK".to_string(),
                })
            }
            Statement::ShowVariable { variable } => {
                let var = variable
                    .iter()
                    .map(|i| i.value.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join("_");
                let val = match var.as_str() {
                    "server_version" => "16.0 (pg-storage)",
                    "server_encoding" | "client_encoding" => "UTF8",
                    "transaction_isolation" => "read committed",
                    _ => "",
                };
                Ok(QueryResult::Rows {
                    columns: vec![ResultColumn {
                        name: var,
                        pg_type: PgType::Text,
                    }],
                    rows: vec![vec![Datum::Text(val.to_string())]],
                    command_tag: "SHOW".to_string(),
                })
            }
            Statement::SetVariable { .. } => Ok(QueryResult::Command {
                tag: "SET".to_string(),
            }),
            Statement::CreateTable(ct) => {
                let table_name = object_name_last(&ct.name);
                if ct.if_not_exists {
                    let inner = self.inner.lock().unwrap();
                    if inner.catalog.get_table("public", &table_name).is_some() {
                        return Ok(QueryResult::Command {
                            tag: "CREATE TABLE".to_string(),
                        });
                    }
                }
                let mut cols = Vec::with_capacity(ct.columns.len());
                for col in ct.columns {
                    let pg_type = map_sql_type(&col.data_type)?;
                    let nullable = !col
                        .options
                        .iter()
                        .any(|o| matches!(o.option, sqlparser::ast::ColumnOption::NotNull));
                    cols.push((col.name.value, pg_type, nullable));
                }
                let mut inner = self.inner.lock().unwrap();
                inner.catalog.create_table("public", &table_name, cols)?;
                Ok(QueryResult::Command {
                    tag: "CREATE TABLE".to_string(),
                })
            }
            Statement::Drop {
                names, if_exists, ..
            } => {
                let mut inner = self.inner.lock().unwrap();
                for name in names {
                    let table_name = object_name_last(&name);
                    match inner.catalog.drop_table("public", &table_name) {
                        Ok(tbl) => {
                            inner.pool.drop_relation(tbl.rel_file_node())?;
                        }
                        Err(CatalogError::TableNotFound(_)) if if_exists => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                Ok(QueryResult::Command {
                    tag: "DROP TABLE".to_string(),
                })
            }
            Statement::Insert(ins) => self.exec_insert(session, ins),
            Statement::Query(q) => self.exec_query(session, *q),
            Statement::Update {
                table,
                assignments,
                selection,
                ..
            } => {
                let table_name = match table.relation {
                    TableFactor::Table { name, .. } => object_name_last(&name),
                    _ => return Err(SqlError::Unsupported("complex UPDATE target".into())),
                };
                self.exec_update(session, &table_name, assignments, selection)
            }
            Statement::Delete(del) => self.exec_delete(session, del),
            _ => Err(SqlError::Unsupported(format!("statement: {stmt}"))),
        }
    }

    fn with_autocommit<F, R>(&self, session: &SessionState, f: F) -> Result<R, SqlError>
    where
        F: FnOnce(&mut EngineInner, u32) -> Result<R, SqlError>,
    {
        let mut inner = self.inner.lock().unwrap();
        let (xid, auto) = match session.active_xid {
            Some(xid) => (xid, false),
            None => (inner.tx_mgr.begin(), true),
        };

        let result = f(&mut inner, xid);
        match result {
            Ok(val) => {
                if auto {
                    inner.wal.append(xid, WalRecordKind::Commit { xid })?;
                    inner.tx_mgr.commit(xid);
                    inner.pool.flush_all()?;
                }
                Ok(val)
            }
            Err(err) => {
                if auto {
                    let _ = inner.wal.append(xid, WalRecordKind::Abort { xid });
                    inner.tx_mgr.abort(xid);
                }
                Err(err)
            }
        }
    }

    fn exec_insert(&self, session: &SessionState, ins: Insert) -> Result<QueryResult, SqlError> {
        let table_name = object_name_last(&ins.table_name);
        let source = ins
            .source
            .ok_or_else(|| SqlError::Unsupported("INSERT without VALUES".into()))?;
        let SetExpr::Values(Values { rows: value_rows, .. }) = *source.body else {
            return Err(SqlError::Unsupported("INSERT only supports VALUES".into()));
        };

        let count = self.with_autocommit(session, |inner, xid| {
            let table = inner
                .catalog
                .get_table("public", &table_name)
                .ok_or_else(|| CatalogError::TableNotFound(table_name.clone()))?
                .clone();

            let mut inserted = 0usize;
            for expr_row in value_rows {
                let mut datums = vec![Datum::Null; table.columns.len()];
                if ins.columns.is_empty() {
                    if expr_row.len() != table.columns.len() {
                        return Err(SqlError::TypeMismatch(format!(
                            "expected {} values, got {}",
                            table.columns.len(),
                            expr_row.len()
                        )));
                    }
                    for (i, expr) in expr_row.iter().enumerate() {
                        let raw = eval_expr(expr, None, None)?;
                        let ty = table.columns[i].pg_type().unwrap();
                        datums[i] = coerce_datum(raw, ty)?;
                    }
                } else {
                    if expr_row.len() != ins.columns.len() {
                        return Err(SqlError::TypeMismatch(
                            "INSERT column count does not match VALUES".into(),
                        ));
                    }
                    for (col_ident, expr) in ins.columns.iter().zip(expr_row.iter()) {
                        let (idx, col_meta) = table
                            .find_column(&col_ident.value)
                            .ok_or_else(|| SqlError::UndefinedColumn(col_ident.value.clone()))?;
                        let raw = eval_expr(expr, None, None)?;
                        let ty = col_meta.pg_type().unwrap();
                        datums[idx] = coerce_datum(raw, ty)?;
                    }
                }

                insert_row_into_heap(inner, &table, xid, &datums)?;
                inserted += 1;
            }
            Ok(inserted)
        })?;

        Ok(QueryResult::Command {
            tag: format!("INSERT 0 {count}"),
        })
    }

    fn exec_query(&self, session: &SessionState, query: Query) -> Result<QueryResult, SqlError> {
        let SetExpr::Select(select) = *query.body else {
            return Err(SqlError::Unsupported("only SELECT queries are supported".into()));
        };

        // Handle SELECT without FROM (e.g. SELECT version(), SELECT 1)
        if select.from.is_empty() {
            let mut columns = Vec::new();
            let mut row = Vec::new();
            for (idx, item) in select.projection.iter().enumerate() {
                let (expr, alias) = match item {
                    SelectItem::UnnamedExpr(e) => (e, format!("?column?{}", idx + 1)),
                    SelectItem::ExprWithAlias { expr, alias } => (expr, alias.value.clone()),
                    _ => return Err(SqlError::Unsupported("projection without FROM".into())),
                };
                let val = eval_expr(expr, None, None)?;
                let pg_type = infer_datum_type(&val);
                let col_name = if alias.starts_with("?column?") {
                    match expr {
                        Expr::Function(f) => f.name.to_string().to_ascii_lowercase(),
                        _ => "?column?".to_string(),
                    }
                } else {
                    alias
                };
                columns.push(ResultColumn {
                    name: col_name,
                    pg_type,
                });
                row.push(val);
            }
            return Ok(QueryResult::Rows {
                columns,
                rows: vec![row],
                command_tag: "SELECT 1".to_string(),
            });
        }

        let table_name = match &select.from[0].relation {
            TableFactor::Table { name, .. } => object_name_last(name),
            _ => return Err(SqlError::Unsupported("complex FROM clause".into())),
        };

        // Basic pg_catalog introspection for psql (\dt)
        if table_name.eq_ignore_ascii_case("pg_tables") {
            let inner = self.inner.lock().unwrap();
            let rows: Vec<Vec<Datum>> = inner
                .catalog
                .list_tables()
                .into_iter()
                .map(|t| {
                    vec![
                        Datum::Text(t.schema.clone()),
                        Datum::Text(t.name.clone()),
                        Datum::Text("postgres".to_string()),
                    ]
                })
                .collect();
            let len = rows.len();
            return Ok(QueryResult::Rows {
                columns: vec![
                    ResultColumn { name: "schemaname".into(), pg_type: PgType::Text },
                    ResultColumn { name: "tablename".into(), pg_type: PgType::Text },
                    ResultColumn { name: "tableowner".into(), pg_type: PgType::Text },
                ],
                rows,
                command_tag: format!("SELECT {len}"),
            });
        }

        let mut inner = self.inner.lock().unwrap();
        let current_xid = session.active_xid.unwrap_or(0);
        let snapshot = inner.tx_mgr.snapshot(current_xid);
        let table = inner
            .catalog
            .get_table("public", &table_name)
            .ok_or_else(|| CatalogError::TableNotFound(table_name.clone()))?
            .clone();

        let visible_rows = scan_visible_rows(&mut inner, &table, &snapshot)?;

        let mut filtered_rows = Vec::new();
        for (_, _, row) in visible_rows {
            if let Some(pred) = &select.selection {
                match eval_expr(pred, Some(&table), Some(&row))? {
                    Datum::Bool(true) => filtered_rows.push(row),
                    Datum::Bool(false) | Datum::Null => {}
                    _ => return Err(SqlError::TypeMismatch("WHERE clause must evaluate to boolean".into())),
                }
            } else {
                filtered_rows.push(row);
            }
        }

        // ORDER BY
        if let Some(order_by) = &query.order_by {
            for order_expr in order_by.exprs.iter().rev() {
                let asc = order_expr.asc.unwrap_or(true);
                filtered_rows.sort_by(|a, b| {
                    let va = eval_expr(&order_expr.expr, Some(&table), Some(a)).unwrap_or(Datum::Null);
                    let vb = eval_expr(&order_expr.expr, Some(&table), Some(b)).unwrap_or(Datum::Null);
                    let ord = compare_datums(&va, &vb).unwrap_or(std::cmp::Ordering::Equal);
                    if asc { ord } else { ord.reverse() }
                });
            }
        }

        // LIMIT
        if let Some(limit_expr) = &query.limit {
            if let Datum::Int4(n) = eval_expr(limit_expr, None, None)? {
                filtered_rows.truncate(n.max(0) as usize);
            } else if let Datum::Int8(n) = eval_expr(limit_expr, None, None)? {
                filtered_rows.truncate(n.max(0) as usize);
            }
        }

        // Projection
        let mut columns = Vec::new();
        let mut out_rows = Vec::with_capacity(filtered_rows.len());

        let is_wildcard = select.projection.len() == 1
            && matches!(select.projection[0], SelectItem::Wildcard(_));

        if is_wildcard {
            for col in &table.columns {
                columns.push(ResultColumn {
                    name: col.name.clone(),
                    pg_type: col.pg_type().unwrap(),
                });
            }
            out_rows = filtered_rows;
        } else {
            for (idx, item) in select.projection.iter().enumerate() {
                match item {
                    SelectItem::UnnamedExpr(e) => {
                        let name = match e {
                            Expr::Identifier(id) => id.value.clone(),
                            Expr::CompoundIdentifier(parts) => {
                                parts.last().map(|p| p.value.clone()).unwrap_or_default()
                            }
                            _ => format!("?column?{}", idx + 1),
                        };
                        let ty = if let Some((_, col)) = table.find_column(&name) {
                            col.pg_type().unwrap()
                        } else {
                            PgType::Text
                        };
                        columns.push(ResultColumn { name, pg_type: ty });
                    }
                    SelectItem::ExprWithAlias { expr, alias } => {
                        let ty = match expr {
                            Expr::Identifier(id) => table
                                .find_column(&id.value)
                                .and_then(|(_, c)| c.pg_type())
                                .unwrap_or(PgType::Text),
                            _ => PgType::Text,
                        };
                        columns.push(ResultColumn {
                            name: alias.value.clone(),
                            pg_type: ty,
                        });
                    }
                    _ => return Err(SqlError::Unsupported("unsupported projection item".into())),
                }
            }

            for row in &filtered_rows {
                let mut out_row = Vec::with_capacity(select.projection.len());
                for item in &select.projection {
                    let expr = match item {
                        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => e,
                        _ => unreachable!(),
                    };
                    out_row.push(eval_expr(expr, Some(&table), Some(row))?);
                }
                out_rows.push(out_row);
            }
        }

        let row_count = out_rows.len();
        Ok(QueryResult::Rows {
            columns,
            rows: out_rows,
            command_tag: format!("SELECT {row_count}"),
        })
    }

    fn exec_delete(&self, session: &SessionState, del: Delete) -> Result<QueryResult, SqlError> {
        let from_tables = match del.from {
            FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
        };
        let table_name = match &from_tables[0].relation {
            TableFactor::Table { name, .. } => object_name_last(name),
            _ => return Err(SqlError::Unsupported("complex DELETE target".into())),
        };

        let count = self.with_autocommit(session, |inner, xid| {
            let table = inner
                .catalog
                .get_table("public", &table_name)
                .ok_or_else(|| CatalogError::TableNotFound(table_name.clone()))?
                .clone();
            let snapshot = inner.tx_mgr.snapshot(xid);
            let visible = scan_visible_rows(inner, &table, &snapshot)?;

            let mut deleted = 0usize;
            for (block_id, slot, row) in visible {
                let matches = if let Some(pred) = &del.selection {
                    matches!(eval_expr(pred, Some(&table), Some(&row))?, Datum::Bool(true))
                } else {
                    true
                };
                if matches {
                    mark_tuple_xmax(inner, &table, block_id, slot, xid)?;
                    deleted += 1;
                }
            }
            Ok(deleted)
        })?;

        Ok(QueryResult::Command {
            tag: format!("DELETE {count}"),
        })
    }

    fn exec_update(
        &self,
        session: &SessionState,
        table_name: &str,
        assignments: Vec<sqlparser::ast::Assignment>,
        selection: Option<Expr>,
    ) -> Result<QueryResult, SqlError> {
        let count = self.with_autocommit(session, |inner, xid| {
            let table = inner
                .catalog
                .get_table("public", table_name)
                .ok_or_else(|| CatalogError::TableNotFound(table_name.to_string()))?
                .clone();
            let snapshot = inner.tx_mgr.snapshot(xid);
            let visible = scan_visible_rows(inner, &table, &snapshot)?;

            let mut updated = 0usize;
            for (block_id, slot, mut row) in visible {
                let matches = if let Some(pred) = &selection {
                    matches!(eval_expr(pred, Some(&table), Some(&row))?, Datum::Bool(true))
                } else {
                    true
                };
                if matches {
                    for assign in &assignments {
                        let col_name = match &assign.target {
                            sqlparser::ast::AssignmentTarget::ColumnName(name) => {
                                object_name_last(name)
                            }
                            _ => {
                                return Err(SqlError::Unsupported(
                                    "complex assignment target".into(),
                                ))
                            }
                        };
                        let (idx, col_meta) = table
                            .find_column(&col_name)
                            .ok_or_else(|| SqlError::UndefinedColumn(col_name))?;
                        let val = eval_expr(&assign.value, Some(&table), Some(&row))?;
                        row[idx] = coerce_datum(val, col_meta.pg_type().unwrap())?;
                    }
                    mark_tuple_xmax(inner, &table, block_id, slot, xid)?;
                    insert_row_into_heap(inner, &table, xid, &row)?;
                    updated += 1;
                }
            }
            Ok(updated)
        })?;

        Ok(QueryResult::Command {
            tag: format!("UPDATE {count}"),
        })
    }
}

fn insert_row_into_heap(
    inner: &mut EngineInner,
    table: &TableMetadata,
    xid: u32,
    datums: &[Datum],
) -> Result<(), SqlError> {
    let rel = table.rel_file_node();
    let num_blocks = inner.pool.num_blocks(rel, ForkNum::Main)?;

    // Try last block first if it exists
    if num_blocks > 0 {
        let last_blk = BlockId(num_blocks - 1);
        let page = inner.pool.fetch_page(rel, ForkNum::Main, last_blk)?;
        let next_slot = (page.slot_count() + 1) as u16;
        let tuple_bytes = encode_heap_tuple(xid, 0, ItemPointer::new(last_blk.0, next_slot), datums);
        match page.insert_tuple(&tuple_bytes) {
            Ok(_) => {
                let lsn = inner.wal.append(
                    xid,
                    WalRecordKind::HeapInsert {
                        rel,
                        block_id: last_blk.0,
                        tuple_bytes,
                    },
                )?;
                page.set_lsn(lsn);
                inner.pool.unpin_page(rel, ForkNum::Main, last_blk, true)?;
                return Ok(());
            }
            Err(storage_core::PageError::PageFull) => {
                inner.pool.unpin_page(rel, ForkNum::Main, last_blk, false)?;
            }
            Err(e) => {
                inner.pool.unpin_page(rel, ForkNum::Main, last_blk, false)?;
                return Err(BufferPoolError::Page(e).into());
            }
        }
    }

    let (new_blk, page) = inner.pool.new_page(rel, ForkNum::Main)?;
    let tuple_bytes = encode_heap_tuple(xid, 0, ItemPointer::new(new_blk.0, 1), datums);
    page.insert_tuple(&tuple_bytes).map_err(BufferPoolError::Page)?;
    let lsn = inner.wal.append(
        xid,
        WalRecordKind::HeapInsert {
            rel,
            block_id: new_blk.0,
            tuple_bytes,
        },
    )?;
    page.set_lsn(lsn);
    inner.pool.unpin_page(rel, ForkNum::Main, new_blk, true)?;
    Ok(())
}

fn mark_tuple_xmax(
    inner: &mut EngineInner,
    table: &TableMetadata,
    block_id: BlockId,
    slot: u16,
    xid: u32,
) -> Result<(), SqlError> {
    let rel = table.rel_file_node();
    let page = inner.pool.fetch_page(rel, ForkNum::Main, block_id)?;
    let mut raw = page.get_tuple(slot).map_err(BufferPoolError::Page)?;
    let mut hdr = HeapTupleHeader::decode(&raw).map_err(|_| SqlError::InvalidValue("corrupt tuple".into()))?;
    hdr.t_xmax = xid;
    hdr.t_infomask &= !storage_core::HEAP_XMAX_INVALID;
    raw[0..storage_core::SIZEOF_HEAP_TUPLE_HEADER].copy_from_slice(&hdr.encode());

    page.update_tuple_in_place(slot, &raw).map_err(BufferPoolError::Page)?;
    let lsn = inner.wal.append(
        xid,
        WalRecordKind::HeapUpdateInPlace {
            rel,
            block_id: block_id.0,
            slot,
            tuple_bytes: raw,
        },
    )?;
    page.set_lsn(lsn);
    inner.pool.unpin_page(rel, ForkNum::Main, block_id, true)?;
    Ok(())
}

fn scan_visible_rows(
    inner: &mut EngineInner,
    table: &TableMetadata,
    snapshot: &Snapshot,
) -> Result<Vec<(BlockId, u16, Vec<Datum>)>, SqlError> {
    let rel = table.rel_file_node();
    let num_blocks = inner.pool.num_blocks(rel, ForkNum::Main)?;
    let types = table.column_types();
    let mut results = Vec::new();

    for blk_idx in 0..num_blocks {
        let block_id = BlockId(blk_idx);
        let page = inner.pool.fetch_page(rel, ForkNum::Main, block_id)?;
        let slot_count = page.slot_count();

        for idx in 0..slot_count {
            let slot = (idx + 1) as u16;
            let Ok(raw) = page.get_tuple(slot) else {
                continue;
            };
            let Ok((hdr, datums)) = decode_heap_tuple(&raw, &types) else {
                continue;
            };
            if inner.tx_mgr.is_tuple_visible(&hdr, snapshot) {
                results.push((block_id, slot, datums));
            }
        }
        inner.pool.unpin_page(rel, ForkNum::Main, block_id, false)?;
    }

    Ok(results)
}

fn object_name_last(name: &ObjectName) -> String {
    name.0
        .last()
        .map(|i| i.value.clone())
        .unwrap_or_else(|| name.to_string())
}

fn map_sql_type(dt: &DataType) -> Result<PgType, SqlError> {
    match dt {
        DataType::Boolean | DataType::Bool => Ok(PgType::Bool),
        DataType::Int(_) | DataType::Integer(_) | DataType::Int4(_) => Ok(PgType::Int4),
        DataType::BigInt(_) | DataType::Int8(_) => Ok(PgType::Int8),
        DataType::Double | DataType::DoublePrecision | DataType::Float8 | DataType::Float(_) => {
            Ok(PgType::Float8)
        }
        DataType::Text => Ok(PgType::Text),
        DataType::Varchar(_) | DataType::CharVarying(_) => Ok(PgType::Varchar),
        _ => Err(SqlError::Unsupported(format!("data type {dt}"))),
    }
}

fn infer_datum_type(d: &Datum) -> PgType {
    match d {
        Datum::Bool(_) => PgType::Bool,
        Datum::Int4(_) => PgType::Int4,
        Datum::Int8(_) => PgType::Int8,
        Datum::Float8(_) => PgType::Float8,
        Datum::Text(_) | Datum::Null => PgType::Text,
    }
}
