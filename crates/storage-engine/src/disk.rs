use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use storage_core::{BLOCK_SIZE, Block, BlockId};
use thiserror::Error;

/// OIDs related to files
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct RelFileNode {
    pub spc_oid: u32, // tablespace
    pub db_oid: u32,  // database
    pub rel_oid: u32, // relation
}

/// 3 types of files: Main, Free Space Map, Visibility Map
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ForkNum {
    Main,
    // maps free pages with enough space
    Fsm,
    // tracks visible and frozen pages
    Vm,
}

impl ForkNum {
    fn suffix(self) -> &'static str {
        match self {
            ForkNum::Main => "",
            ForkNum::Fsm => "_fsm",
            ForkNum::Vm => "_vm",
        }
    }
}

#[derive(Debug, Error)]
pub enum DiskError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("block {0} out of bounds")]
    BlockOutOfBounds(u32),
    #[error("invalid block data: {0}")]
    InvalidBlock(String),
}

pub struct DiskManager {
    data_dir: PathBuf,
}

impl DiskManager {
    pub fn new(data_dir: impl AsRef<Path>) -> Result<Self, DiskError> {
        let data_dir = data_dir.as_ref().to_path_buf();
        fs::create_dir_all(data_dir.join("base"))?;
        fs::create_dir_all(data_dir.join("global"))?;
        fs::create_dir_all(data_dir.join("pg_wal"))?;
        Ok(Self { data_dir })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn rel_path(&self, rel: RelFileNode, fork: ForkNum) -> PathBuf {
        self.data_dir
            .join("base")
            .join(rel.db_oid.to_string())
            .join(format!("{}{}", rel.rel_oid, fork.suffix()))
    }

    fn open_rel_file(
        &self,
        rel: RelFileNode,
        fork: ForkNum,
        create: bool,
    ) -> Result<File, DiskError> {
        let path = self.rel_path(rel, fork);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        Ok(OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .open(path)?)
    }

    pub fn num_blocks(&self, rel: RelFileNode, fork: ForkNum) -> Result<u32, DiskError> {
        let path = self.rel_path(rel, fork);
        if !path.exists() {
            return Ok(0);
        }
        let len = fs::metadata(path)?.len();
        Ok((len / BLOCK_SIZE as u64) as u32)
    }

    pub fn read_block(
        &self,
        rel: RelFileNode,
        fork: ForkNum,
        block_id: BlockId,
    ) -> Result<Block, DiskError> {
        let mut file = self.open_rel_file(rel, fork, false)?;
        let offset = (block_id.0 as u64) * (BLOCK_SIZE as u64);
        let len = file.metadata()?.len();
        if offset + (BLOCK_SIZE as u64) > len {
            return Err(DiskError::BlockOutOfBounds(block_id.0));
        }

        file.seek(SeekFrom::Start(offset))?;
        let mut buf = [0u8; BLOCK_SIZE];
        file.read_exact(&mut buf)?;
        Block::from_bytes(&buf).map_err(DiskError::InvalidBlock)
    }

    pub fn write_block(
        &self,
        rel: RelFileNode,
        fork: ForkNum,
        block_id: BlockId,
        block: &Block,
    ) -> Result<(), DiskError> {
        let mut file = self.open_rel_file(rel, fork, true)?;
        let offset = (block_id.0 as u64) * (BLOCK_SIZE as u64);
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(block.as_bytes())?;
        file.sync_data()?;
        Ok(())
    }

    /// cleanup function
    pub fn remove_relation(&self, rel: RelFileNode) -> Result<(), DiskError> {
        for fork in [ForkNum::Main, ForkNum::Fsm, ForkNum::Vm] {
            let path = self.rel_path(rel, fork);
            if path.exists() {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }
}
