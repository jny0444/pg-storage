use crate::{
    BLOCK_SIZE, Block, BlockId,
    checksum::{set_page_checksum, verify_page_checksum},
    page::{
        ITEM_ID_SIZE, ItemId, ItemIdFlags, MAXALIGN, PAGE_HEADER_SIZE, PD_HAS_FREE_LINES,
        PD_VALID_FLAG_BITS, PG_PAGE_LAYOUT_VERSION, PageHeader, max_align,
    },
};

const LSN_OFFSET: usize = 0;
const FLAGS_OFFSET: usize = 10;
const LOWER_OFFSET: usize = 12;
const UPPER_OFFSET: usize = 14;
const SPECIAL_OFFSET: usize = 16;

///
/// pd_lower - first byte after line pointer array
/// pd_upper - first byte of tuple-data region
/// pd_special - first byte of special space
///

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    InvalidHeader,
    InvalidPageLayout,
    InvalidSlot,
    CorruptSlot,
    PageFull,
    SlotAlreadyDeleted,
    TupleTooLarge,
    EmptyTuple,
}

pub struct SlottedPage {
    block: Block,
}

impl SlottedPage {
    pub fn new() -> Self {
        Self::with_special_size(0).expect("zero special size is always valid")
    }

    pub fn with_special_size(special_size: usize) -> Result<Self, PageError> {
        let mut block = Block::new();
        let header =
            PageHeader::with_special_size(special_size).map_err(|_| PageError::InvalidHeader)?;

        block.as_bytes_mut()[0..PAGE_HEADER_SIZE].copy_from_slice(&header.encode());

        Ok(Self { block })
    }

    pub fn from_block(block: Block) -> Result<Self, PageError> {
        let page = Self { block };
        page.validate()?;
        Ok(page)
    }

    pub fn block(&self) -> &Block {
        &self.block
    }

    pub fn block_mut(&mut self) -> &mut Block {
        &mut self.block
    }

    pub fn special_area(&self) -> &[u8] {
        let special = self.special() as usize;
        &self.block.as_bytes()[special..BLOCK_SIZE]
    }

    pub fn special_area_mut(&mut self) -> &mut [u8] {
        let special = self.special() as usize;
        &mut self.block.as_bytes_mut()[special..BLOCK_SIZE]
    }

    pub fn set_lsn(&mut self, lsn: u64) {
        let xlogid = (lsn >> 32) as u32;
        let xrecoff = lsn as u32;
        let bytes = self.block.as_bytes_mut();
        bytes[LSN_OFFSET..LSN_OFFSET + 4].copy_from_slice(&xlogid.to_ne_bytes());
        bytes[LSN_OFFSET + 4..LSN_OFFSET + 8].copy_from_slice(&xrecoff.to_ne_bytes());
    }

    pub fn update_checksum(&mut self, block_id: BlockId) {
        set_page_checksum(self.block.as_bytes_mut(), block_id);
    }

    pub fn verify_checksum(&self, block_id: BlockId) -> bool {
        verify_page_checksum(self.block.as_bytes(), block_id)
    }

    pub fn header(&self) -> Result<PageHeader, PageError> {
        PageHeader::decode(&self.block.as_bytes()[0..PAGE_HEADER_SIZE])
            .map_err(|_| PageError::InvalidHeader)
    }

    fn read_u16(block: &Block, offset: usize) -> u16 {
        u16::from_ne_bytes([block.as_bytes()[offset], block.as_bytes()[offset + 1]])
    }

    fn write_u16(block: &mut Block, offset: usize, value: u16) {
        block.as_bytes_mut()[offset..offset + 2].copy_from_slice(&value.to_ne_bytes());
    }

    pub fn lower(&self) -> u16 {
        Self::read_u16(&self.block, LOWER_OFFSET)
    }

    pub fn upper(&self) -> u16 {
        Self::read_u16(&self.block, UPPER_OFFSET)
    }

    pub fn special(&self) -> u16 {
        Self::read_u16(&self.block, SPECIAL_OFFSET)
    }

    pub fn free_space(&self) -> Result<usize, PageError> {
        self.upper()
            .checked_sub(self.lower())
            .map(usize::from)
            .ok_or(PageError::InvalidPageLayout)
    }

    pub fn slot_count(&self) -> usize {
        (self.lower() as usize).saturating_sub(PAGE_HEADER_SIZE) / ITEM_ID_SIZE
    }

    fn read_slot(&self, index: usize) -> Result<ItemId, PageError> {
        if index >= self.slot_count() {
            return Err(PageError::InvalidSlot);
        }

        let start = PAGE_HEADER_SIZE + index * ITEM_ID_SIZE;

        let bytes: &[u8; ITEM_ID_SIZE] = self.block.as_bytes()[start..start + ITEM_ID_SIZE]
            .try_into()
            .unwrap();

        Ok(ItemId::decode(bytes))
    }

    fn write_slot(&mut self, index: usize, slot: ItemId) {
        let start = PAGE_HEADER_SIZE + index * ITEM_ID_SIZE;
        self.block.as_bytes_mut()[start..start + ITEM_ID_SIZE].copy_from_slice(&slot.encode());
    }

    pub fn validate(&self) -> Result<(), PageError> {
        let header = self.header()?;

        if header.page_size() as usize != BLOCK_SIZE
            || header.layout_version() != PG_PAGE_LAYOUT_VERSION
            || (header.flags & !PD_VALID_FLAG_BITS) != 0
        {
            return Err(PageError::InvalidHeader);
        }

        let lower = header.lower as usize;
        let upper = header.upper as usize;
        let special = header.special as usize;

        if lower < PAGE_HEADER_SIZE || lower > upper || upper > special || special > BLOCK_SIZE {
            return Err(PageError::InvalidHeader);
        }

        if !(lower - PAGE_HEADER_SIZE).is_multiple_of(ITEM_ID_SIZE)
            || !upper.is_multiple_of(MAXALIGN)
            || !special.is_multiple_of(MAXALIGN)
        {
            return Err(PageError::InvalidHeader);
        }

        let slot_count = self.slot_count();
        let mut ranges = Vec::new();

        for index in 0..slot_count {
            let slot = self.read_slot(index)?;

            match slot.flags {
                ItemIdFlags::Unused => {
                    if slot.offset != 0 || slot.length != 0 {
                        return Err(PageError::CorruptSlot);
                    }
                }
                ItemIdFlags::Redirect => {
                    if slot.length != 0 || slot.offset == 0 || (slot.offset as usize) > slot_count {
                        return Err(PageError::CorruptSlot);
                    }
                }
                ItemIdFlags::Normal | ItemIdFlags::Dead => {
                    if slot.is_normal() && slot.length == 0 {
                        return Err(PageError::CorruptSlot);
                    }

                    if !slot.has_storage() {
                        continue;
                    }

                    let start = slot.offset as usize;
                    let end = start + slot.length as usize;

                    if !start.is_multiple_of(MAXALIGN) || start < upper || end > special {
                        return Err(PageError::CorruptSlot);
                    }

                    ranges.push((start, end));
                }
            }
        }

        ranges.sort_unstable();

        // check for overlappings
        for pair in ranges.windows(2) {
            if pair[0].1 > pair[1].0 {
                return Err(PageError::CorruptSlot);
            }
        }

        Ok(())
    }

    pub fn insert_tuple(&mut self, tuple: &[u8]) -> Result<u16, PageError> {
        self.validate()?;

        if tuple.is_empty() {
            return Err(PageError::EmptyTuple);
        }

        if tuple.len() > u16::MAX as usize {
            return Err(PageError::TupleTooLarge);
        }

        let lower = self.lower() as usize;
        let upper = self.upper() as usize;
        let aligned_len = max_align(tuple.len());
        let flags = Self::read_u16(&self.block, FLAGS_OFFSET);

        let mut reuse_slot = None;
        let mut has_more_free = false;
        if (flags & PD_HAS_FREE_LINES) != 0 {
            for idx in 0..self.slot_count() {
                if self.read_slot(idx)?.is_unused() {
                    if reuse_slot.is_none() {
                        reuse_slot = Some(idx);
                    } else {
                        has_more_free = true;
                        break;
                    }
                }
            }
        }

        let (slot_index, new_lower, required) = match reuse_slot {
            Some(idx) => (idx, lower, aligned_len),
            None => (
                self.slot_count(),
                lower + ITEM_ID_SIZE,
                aligned_len + ITEM_ID_SIZE,
            ),
        };

        if upper - lower < required {
            return Err(PageError::PageFull);
        }

        let new_upper = upper - aligned_len;

        self.block.as_bytes_mut()[new_upper..upper].fill(0);
        self.block.as_bytes_mut()[new_upper..new_upper + tuple.len()].copy_from_slice(tuple);

        let slot = ItemId::normal(new_upper as u16, tuple.len() as u16);

        self.write_slot(slot_index, slot);

        Self::write_u16(&mut self.block, LOWER_OFFSET, new_lower as u16);
        Self::write_u16(&mut self.block, UPPER_OFFSET, new_upper as u16);
        if (flags & PD_HAS_FREE_LINES) != 0 && !has_more_free {
            Self::write_u16(&mut self.block, FLAGS_OFFSET, flags & !PD_HAS_FREE_LINES);
        }

        Ok((slot_index + 1) as u16)
    }

    pub fn get_tuple(&self, slot_index: u16) -> Result<Vec<u8>, PageError> {
        self.validate()?;

        let index = slot_index.checked_sub(1).ok_or(PageError::InvalidSlot)? as usize;
        let slot = self.read_slot(index)?;

        if !slot.is_normal() {
            return Err(PageError::InvalidSlot);
        }

        let start = slot.offset as usize;
        let end = start + slot.length as usize;

        Ok(self.block.as_bytes()[start..end].to_vec())
    }

    /// Overwrites the raw bytes of an existing `Normal` tuple in-place (must be the same length).
    pub fn update_tuple_in_place(
        &mut self,
        slot_index: u16,
        tuple: &[u8],
    ) -> Result<(), PageError> {
        self.validate()?;

        let index = slot_index.checked_sub(1).ok_or(PageError::InvalidSlot)? as usize;
        let slot = self.read_slot(index)?;
        if !slot.is_normal() {
            return Err(PageError::InvalidSlot);
        }
        if tuple.len() != slot.length as usize {
            return Err(PageError::TupleTooLarge);
        }

        let start = slot.offset as usize;
        let end = start + slot.length as usize;
        self.block.as_bytes_mut()[start..end].copy_from_slice(tuple);
        Ok(())
    }

    pub fn mark_dead(&mut self, slot_index: u16) -> Result<(), PageError> {
        self.validate()?;

        let index = slot_index.checked_sub(1).ok_or(PageError::InvalidSlot)? as usize;
        let mut slot = self.read_slot(index)?;
        if slot.is_unused() {
            return Err(PageError::SlotAlreadyDeleted);
        }

        slot.flags = ItemIdFlags::Dead;
        self.write_slot(index, slot);
        Ok(())
    }

    pub fn delete_tuple(&mut self, slot_index: u16) -> Result<(), PageError> {
        self.validate()?;

        let index = slot_index.checked_sub(1).ok_or(PageError::InvalidSlot)? as usize;

        let slot = self.read_slot(index)?;

        if slot.is_unused() {
            return Err(PageError::SlotAlreadyDeleted);
        }

        self.write_slot(index, ItemId::unused());

        let flags = Self::read_u16(&self.block, FLAGS_OFFSET) | PD_HAS_FREE_LINES;
        Self::write_u16(&mut self.block, FLAGS_OFFSET, flags);

        Ok(())
    }

    pub fn compact(&mut self) -> Result<(), PageError> {
        self.validate()?;

        let lower = self.lower() as usize;
        let special = self.special() as usize;
        let mut slots = Vec::new();

        for slot_index in 0..self.slot_count() {
            let slot = self.read_slot(slot_index)?;

            if !slot.has_storage() {
                continue;
            }

            let start = slot.offset as usize;
            let end = start + slot.length as usize;
            slots.push((
                slot_index,
                slot.flags,
                self.block.as_bytes()[start..end].to_vec(),
            ));
        }

        let mut new_block = self.block.clone();
        new_block.as_bytes_mut()[lower..special].fill(0);
        let mut new_upper = special;

        for (slot_index, flags, tuple) in slots {
            let tuple_len = tuple.len();
            let aligned_len = max_align(tuple_len);

            new_upper = new_upper
                .checked_sub(aligned_len)
                .ok_or(PageError::InvalidPageLayout)?;

            let new_offset = u16::try_from(new_upper).map_err(|_| PageError::InvalidPageLayout)?;

            new_block.as_bytes_mut()[new_upper..new_upper + tuple_len].copy_from_slice(&tuple);

            let new_slot = ItemId {
                offset: new_offset,
                flags,
                length: u16::try_from(tuple_len).map_err(|_| PageError::TupleTooLarge)?,
            };

            let slot_offset = PAGE_HEADER_SIZE + slot_index * ITEM_ID_SIZE;

            new_block.as_bytes_mut()[slot_offset..slot_offset + ITEM_ID_SIZE]
                .copy_from_slice(&new_slot.encode());
        }

        Self::write_u16(
            &mut new_block,
            UPPER_OFFSET,
            u16::try_from(new_upper).map_err(|_| PageError::InvalidPageLayout)?,
        );

        let rebuilt_page = SlottedPage { block: new_block };

        rebuilt_page.validate()?;

        self.block = rebuilt_page.block;

        Ok(())
    }
}

impl Default for SlottedPage {
    fn default() -> Self {
        Self::new()
    }
}
