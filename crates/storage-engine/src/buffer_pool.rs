use std::collections::HashMap;
use storage_core::{Block, BlockId, PageError, SlottedPage};
use thiserror::Error;

use crate::disk::{DiskError, DiskManager, ForkNum, RelFileNode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferTag {
    pub rel: RelFileNode,
    pub fork: ForkNum,
    pub block_id: BlockId,
}

struct Frame {
    // Some(...) -> occupied frame, None -> free frame
    tag: Option<BufferTag>,
    page: SlottedPage,
    dirty: bool,
    pin_count: usize,
    ref_bit: bool,
}

#[derive(Debug, Error)]
pub enum BufferPoolError {
    #[error("disk error: {0}")]
    Disk(#[from] DiskError),
    #[error("page error: {0:?}")]
    Page(PageError),
    #[error("all buffer frames are pinned")]
    NoFreeFrames,
    #[error("buffer tag not found")]
    NotPinned,
}

impl From<PageError> for BufferPoolError {
    fn from(err: PageError) -> Self {
        BufferPoolError::Page(err)
    }
}

pub struct BufferPool {
    frames: Vec<Frame>,
    page_table: HashMap<BufferTag, usize>,
    clock_hand: usize,
    disk: DiskManager,
}

impl BufferPool {
    pub fn new(capacity: usize, disk: DiskManager) -> Self {
        let mut frames = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            frames.push(Frame {
                tag: None,
                page: SlottedPage::new(),
                dirty: false,
                pin_count: 0,
                ref_bit: false,
            });
        }
        Self {
            frames,
            page_table: HashMap::new(),
            clock_hand: 0,
            disk,
        }
    }

    pub fn disk(&self) -> &DiskManager {
        &self.disk
    }

    fn evict_frame(&mut self) -> Result<usize, BufferPoolError> {
        let n = self.frames.len();
        for _ in 0..(n * 2) {
            let idx = self.clock_hand;
            self.clock_hand = (self.clock_hand + 1) % n;

            let frame = &mut self.frames[idx];
            if frame.pin_count > 0 {
                continue;
            }
            if frame.ref_bit {
                frame.ref_bit = false;
                continue;
            }

            if let Some(old_tag) = frame.tag.take() {
                if frame.dirty {
                    frame.page.update_checksum(old_tag.block_id);
                    self.disk.write_block(
                        old_tag.rel,
                        old_tag.fork,
                        old_tag.block_id,
                        frame.page.block(),
                    )?;
                    frame.dirty = false;
                }
                self.page_table.remove(&old_tag);
            }
            return Ok(idx);
        }
        Err(BufferPoolError::NoFreeFrames)
    }

    pub fn num_blocks(&self, rel: RelFileNode, fork: ForkNum) -> Result<u32, BufferPoolError> {
        let disk_blocks = self.disk.num_blocks(rel, fork)?;
        let mem_max = self
            .page_table
            .keys()
            .filter(|t| t.rel == rel && t.fork == fork)
            .map(|t| t.block_id.0 + 1)
            .max()
            .unwrap_or(0);
        Ok(disk_blocks.max(mem_max))
    }

    pub fn fetch_page(
        &mut self,
        rel: RelFileNode,
        fork: ForkNum,
        block_id: BlockId,
    ) -> Result<&mut SlottedPage, BufferPoolError> {
        let tag = BufferTag {
            rel,
            fork,
            block_id,
        };
        let frame_idx = if let Some(&idx) = self.page_table.get(&tag) {
            idx
        } else {
            let idx = self.evict_frame()?;
            let block = self.disk.read_block(rel, fork, block_id)?;
            let page = SlottedPage::from_block(block)?;
            self.frames[idx] = Frame {
                tag: Some(tag),
                page,
                dirty: false,
                pin_count: 0,
                ref_bit: true,
            };
            self.page_table.insert(tag, idx);
            idx
        };

        let frame = &mut self.frames[frame_idx];
        frame.pin_count += 1;
        frame.ref_bit = true;
        Ok(&mut frame.page)
    }

    pub fn new_page(
        &mut self,
        rel: RelFileNode,
        fork: ForkNum,
    ) -> Result<(BlockId, &mut SlottedPage), BufferPoolError> {
        let next_id = BlockId(self.num_blocks(rel, fork)?);
        let tag = BufferTag {
            rel,
            fork,
            block_id: next_id,
        };
        let idx = self.evict_frame()?;
        let mut page = SlottedPage::new();
        page.update_checksum(next_id);
        self.disk.write_block(rel, fork, next_id, page.block())?;

        self.frames[idx] = Frame {
            tag: Some(tag),
            page,
            dirty: false,
            pin_count: 1,
            ref_bit: true,
        };
        self.page_table.insert(tag, idx);
        Ok((next_id, &mut self.frames[idx].page))
    }

    pub fn unpin_page(
        &mut self,
        rel: RelFileNode,
        fork: ForkNum,
        block_id: BlockId,
        is_dirty: bool,
    ) -> Result<(), BufferPoolError> {
        let tag = BufferTag {
            rel,
            fork,
            block_id,
        };
        let &idx = self
            .page_table
            .get(&tag)
            .ok_or(BufferPoolError::NotPinned)?;
        let frame = &mut self.frames[idx];
        if frame.pin_count == 0 {
            return Err(BufferPoolError::NotPinned);
        }
        frame.pin_count -= 1;
        if is_dirty {
            frame.dirty = true;
        }
        Ok(())
    }

    pub fn flush_all(&mut self) -> Result<(), BufferPoolError> {
        for frame in &mut self.frames {
            if frame.dirty
                && let Some(tag) = frame.tag
            {
                frame.page.update_checksum(tag.block_id);
                self.disk
                    .write_block(tag.rel, tag.fork, tag.block_id, frame.page.block())?;
                frame.dirty = false;
            }
        }
        Ok(())
    }

    pub fn drop_relation(&mut self, rel: RelFileNode) -> Result<(), BufferPoolError> {
        let tags: Vec<BufferTag> = self
            .page_table
            .keys()
            .filter(|t| t.rel == rel)
            .copied()
            .collect();
        for tag in tags {
            if let Some(idx) = self.page_table.remove(&tag) {
                self.frames[idx].tag = None;
                self.frames[idx].dirty = false;
                self.frames[idx].pin_count = 0;
                self.frames[idx].page = SlottedPage::from_block(Block::new())?;
            }
        }
        self.disk.remove_relation(rel)?;
        Ok(())
    }
}
