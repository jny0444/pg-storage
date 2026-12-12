use crate::{
    BLOCK_SIZE, Block,
    page::{CUSTOM_HEADER_SIZE, PAGE_HEADER_SIZE, PageMetadata, SLOT_SIZE, SlotEntry},
};

const LOWER_OFFSET: usize = 12;
const UPPER_OFFSET: usize = 14;

///
/// pd_lower - first byte after slot dir
/// pd_upper - first byte of tuple-data region
///

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageError {
    InvalidHeader,
    InvalidMetadata(&'static str),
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
        let mut block = Block::new();

        let metadata = PageMetadata::new(crate::page::PageType::Heap); // custom header
        let encoded = metadata.encode();

        block.as_bytes_mut()[24..PAGE_HEADER_SIZE].copy_from_slice(&encoded);

        Self::write_u16(&mut block, LOWER_OFFSET, PAGE_HEADER_SIZE as u16);

        Self::write_u16(&mut block, UPPER_OFFSET, BLOCK_SIZE as u16);

        Self { block }
    }

    fn read_u16(block: &Block, offset: usize) -> u16 {
        u16::from_le_bytes([block.as_bytes()[offset], block.as_bytes()[offset + 1]])
    }

    fn write_u16(block: &mut Block, offset: usize, value: u16) {
        block.as_bytes_mut()[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    pub fn lower(&self) -> u16 {
        Self::read_u16(&self.block, LOWER_OFFSET)
    }

    pub fn upper(&self) -> u16 {
        Self::read_u16(&self.block, UPPER_OFFSET)
    }

    pub fn free_space(&self) -> Result<usize, PageError> {
        self.upper()
            .checked_sub(self.lower())
            .map(usize::from)
            .ok_or(PageError::InvalidPageLayout)
    }

    pub fn slot_count(&self) -> usize {
        (self.lower() as usize).saturating_sub(PAGE_HEADER_SIZE) / SLOT_SIZE
    }

    fn read_slot(&self, index: usize) -> Result<SlotEntry, PageError> {
        if index >= self.slot_count() {
            return Err(PageError::InvalidSlot);
        }

        let start = PAGE_HEADER_SIZE + index * SLOT_SIZE;

        let bytes: &[u8; SLOT_SIZE] = self.block.as_bytes()[start..start + 4].try_into().unwrap();

        Ok(SlotEntry::decode(bytes))
    }

    fn write_slot(&mut self, index: usize, slot: SlotEntry) {
        let start = PAGE_HEADER_SIZE + index * SLOT_SIZE;
        self.block.as_bytes_mut()[start..start + 4].copy_from_slice(&slot.encode());
    }

    pub fn validate(&self) -> Result<(), PageError> {
        let metadata_bytes: &[u8; CUSTOM_HEADER_SIZE] =
            self.block.as_bytes()[24..32].try_into().unwrap();

        PageMetadata::decode(metadata_bytes).map_err(PageError::InvalidMetadata)?;

        let lower = self.lower() as usize;
        let upper = self.upper() as usize;

        if lower < PAGE_HEADER_SIZE || lower > upper || upper > BLOCK_SIZE {
            return Err(PageError::InvalidHeader);
        }

        if !(lower - PAGE_HEADER_SIZE).is_multiple_of(SLOT_SIZE) {
            return Err(PageError::InvalidHeader);
        }

        let mut ranges = Vec::new();

        for index in 0..self.slot_count() {
            let slot = self.read_slot(index)?;

            if slot.is_unused() {
                continue;
            }

            let start = slot.offset as usize;
            let end = start + slot.length as usize;

            if start < upper || end > BLOCK_SIZE {
                return Err(PageError::CorruptSlot);
            }

            ranges.push((start, end));
        }

        ranges.sort_unstable();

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

        let required = tuple.len() + SLOT_SIZE;

        if upper - lower < required {
            return Err(PageError::PageFull);
        }

        let new_upper = upper - tuple.len();
        let new_lower = lower + SLOT_SIZE;

        let slot_index = self.slot_count();

        self.block.as_bytes_mut()[new_upper..upper].copy_from_slice(tuple);

        let slot = SlotEntry {
            offset: new_upper as u16,
            length: tuple.len() as u16,
        };

        self.write_slot(slot_index, slot);

        Self::write_u16(&mut self.block, LOWER_OFFSET, new_lower as u16);

        Self::write_u16(&mut self.block, UPPER_OFFSET, new_upper as u16);

        Ok((slot_index + 1) as u16)
    }

    pub fn get_tuple(&self, slot_index: u16) -> Result<Vec<u8>, PageError> {
        self.validate()?;

        let index = slot_index.checked_sub(1).ok_or(PageError::InvalidSlot)? as usize;
        let slot = self.read_slot(index)?;

        if slot.is_unused() {
            return Err(PageError::InvalidSlot);
        }

        let start = slot.offset as usize;
        let end = start + slot.length as usize;

        Ok(self.block.as_bytes()[start..end].to_vec())
    }
}

impl Default for SlottedPage {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_empty_page() {
        let page = SlottedPage::new();

        assert_eq!(page.lower() as usize, PAGE_HEADER_SIZE);
        assert_eq!(page.upper() as usize, BLOCK_SIZE);
        assert_eq!(page.slot_count(), 0);
        assert!(page.validate().is_ok());
    }

    #[test]
    fn initial_page_has_full_free_space() {
        let page = SlottedPage::new();

        assert_eq!(page.free_space().unwrap(), BLOCK_SIZE - PAGE_HEADER_SIZE);
    }

    #[test]
    fn insert_single_tuple() {
        let mut page = SlottedPage::new();

        let slot = page.insert_tuple(b"hello").unwrap();

        assert_eq!(slot, 1);
        assert_eq!(page.slot_count(), 1);
    }

    #[test]
    fn retrieve_inserted_tuple() {
        let mut page = SlottedPage::new();

        let slot = page.insert_tuple(b"hello world").unwrap();

        let tuple = page.get_tuple(slot).unwrap();

        assert_eq!(tuple, b"hello world");
    }

    #[test]
    fn insert_multiple_tuples() {
        let mut page = SlottedPage::new();

        let first = page.insert_tuple(b"first").unwrap();
        let second = page.insert_tuple(b"second").unwrap();
        let third = page.insert_tuple(b"third").unwrap();

        assert_eq!(first, 1);
        assert_eq!(second, 2);
        assert_eq!(third, 3);

        assert_eq!(page.get_tuple(first).unwrap(), b"first");
        assert_eq!(page.get_tuple(second).unwrap(), b"second");
        assert_eq!(page.get_tuple(third).unwrap(), b"third");
    }

    #[test]
    fn free_space_decreases_after_insertion() {
        let mut page = SlottedPage::new();

        let initial = page.free_space().unwrap();

        page.insert_tuple(b"hello").unwrap();

        assert_eq!(page.free_space().unwrap(), initial - 5 - SLOT_SIZE);
    }

    #[test]
    fn tuples_are_stored_backwards() {
        let mut page = SlottedPage::new();

        page.insert_tuple(b"first").unwrap();

        let first_upper = page.upper();

        page.insert_tuple(b"second").unwrap();

        let second_upper = page.upper();

        assert!(second_upper < first_upper);
    }

    #[test]
    fn reject_empty_tuple() {
        let mut page = SlottedPage::new();

        assert_eq!(page.insert_tuple(b""), Err(PageError::EmptyTuple));
    }

    #[test]
    fn reject_invalid_slot_zero() {
        let page = SlottedPage::new();

        assert_eq!(page.get_tuple(0), Err(PageError::InvalidSlot));
    }

    #[test]
    fn reject_nonexistent_slot() {
        let mut page = SlottedPage::new();

        page.insert_tuple(b"hello").unwrap();

        assert_eq!(page.get_tuple(2), Err(PageError::InvalidSlot));
    }

    #[test]
    fn page_remains_valid_after_multiple_insertions() {
        let mut page = SlottedPage::new();

        for i in 0..100 {
            let tuple = format!("tuple-{i}");
            page.insert_tuple(tuple.as_bytes()).unwrap();

            assert!(page.validate().is_ok());
        }
    }

    #[test]
    fn reject_tuple_when_page_is_full() {
        let mut page = SlottedPage::new();

        let tuple = vec![42u8; 4096];

        page.insert_tuple(&tuple).unwrap();

        let result = page.insert_tuple(&tuple);

        assert_eq!(result, Err(PageError::PageFull));
    }

    #[test]
    fn reject_corrupted_page_metadata() {
        let mut page = SlottedPage::new();

        page.block.as_bytes_mut()[24] = 0xFF;

        assert!(page.validate().is_err());
    }
}
