use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use storage_core::{BlockId, PageError};
use thiserror::Error;

use crate::buffer_pool::{BufferPool, BufferPoolError};
use crate::disk::{ForkNum, RelFileNode};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum WalRecordKind {
    HeapInsert {
        rel: RelFileNode,
        block_id: u32,
        tuple_bytes: Vec<u8>,
    },
    HeapUpdateInPlace {
        rel: RelFileNode,
        block_id: u32,
        slot: u16,
        tuple_bytes: Vec<u8>,
    },
    Commit {
        xid: u32,
    },
    Abort {
        xid: u32,
    },
    Checkpoint,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WalRecord {
    pub lsn: u64,
    pub xid: u32,
    pub kind: WalRecordKind,
}

#[derive(Debug, Error)]
pub enum WalError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("buffer pool error: {0}")]
    BufferPool(#[from] BufferPoolError),
    #[error("page error: {0:?}")]
    Page(PageError),
}

impl From<PageError> for WalError {
    fn from(err: PageError) -> Self {
        WalError::Page(err)
    }
}

pub struct WalManager {
    path: PathBuf,
    next_lsn: u64,
}

impl WalManager {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self, WalError> {
        let wal_dir = data_dir.as_ref().join("pg_wal");
        std::fs::create_dir_all(&wal_dir)?;
        let path = wal_dir.join("wal.jsonl");

        let mut max_lsn = 0u64;
        if path.exists() {
            let file = File::open(&path)?;
            for line in BufReader::new(file).lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(rec) = serde_json::from_str::<WalRecord>(&line) {
                    max_lsn = max_lsn.max(rec.lsn);
                }
            }
        }

        Ok(Self {
            path,
            next_lsn: max_lsn + 1,
        })
    }

    pub fn append(&mut self, xid: u32, kind: WalRecordKind) -> Result<u64, WalError> {
        let lsn = self.next_lsn;
        self.next_lsn += 1;

        let record = WalRecord { lsn, xid, kind };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        serde_json::to_writer(&mut file, &record)?;
        file.write_all(b"\n")?;
        file.sync_data()?;
        Ok(lsn)
    }

    pub fn read_all(&self) -> Result<Vec<WalRecord>, WalError> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let file = File::open(&self.path)?;
        let mut records = Vec::new();
        for line in BufReader::new(file).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            records.push(serde_json::from_str(&line)?);
        }
        Ok(records)
    }

    /// Replays WAL records whose LSN is newer than the on-disk page LSN (redo recovery).
    pub fn recover(&self, pool: &mut BufferPool) -> Result<Vec<WalRecord>, WalError> {
        let records = self.read_all()?;
        for rec in &records {
            match &rec.kind {
                WalRecordKind::HeapInsert {
                    rel,
                    block_id,
                    tuple_bytes,
                } => {
                    let blk = BlockId(*block_id);
                    let num_blocks = pool.num_blocks(*rel, ForkNum::Main)?;
                    if *block_id >= num_blocks {
                        let (new_blk, page) = pool.new_page(*rel, ForkNum::Main)?;
                        if page.header()?.lsn < rec.lsn {
                            page.insert_tuple(tuple_bytes)?;
                            page.set_lsn(rec.lsn);
                        }
                        pool.unpin_page(*rel, ForkNum::Main, new_blk, true)?;
                    } else {
                        let page = pool.fetch_page(*rel, ForkNum::Main, blk)?;
                        if page.header()?.lsn < rec.lsn {
                            page.insert_tuple(tuple_bytes)?;
                            page.set_lsn(rec.lsn);
                            pool.unpin_page(*rel, ForkNum::Main, blk, true)?;
                        } else {
                            pool.unpin_page(*rel, ForkNum::Main, blk, false)?;
                        }
                    }
                }
                WalRecordKind::HeapUpdateInPlace {
                    rel,
                    block_id,
                    slot,
                    tuple_bytes,
                } => {
                    let blk = BlockId(*block_id);
                    if *block_id < pool.num_blocks(*rel, ForkNum::Main)? {
                        let page = pool.fetch_page(*rel, ForkNum::Main, blk)?;
                        if page.header()?.lsn < rec.lsn {
                            page.update_tuple_in_place(*slot, tuple_bytes)?;
                            page.set_lsn(rec.lsn);
                            pool.unpin_page(*rel, ForkNum::Main, blk, true)?;
                        } else {
                            pool.unpin_page(*rel, ForkNum::Main, blk, false)?;
                        }
                    }
                }
                WalRecordKind::Commit { .. } | WalRecordKind::Abort { .. } | WalRecordKind::Checkpoint => {}
            }
        }
        pool.flush_all()?;
        Ok(records)
    }
}
