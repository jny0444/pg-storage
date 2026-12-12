pub const PG_PAGE_HEADER_SIZE: usize = 24; // 24 bytes?
pub const CUSTOM_HEADER_SIZE: usize = 8; // 8 bytes?
pub const PAGE_HEADER_SIZE: usize = PG_PAGE_HEADER_SIZE + CUSTOM_HEADER_SIZE; // 32 bytes

pub const SLOT_SIZE: usize = 4;

pub const PAGE_MAGIC: u32 = 0x5047_5345;
pub const FORMAT_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PageType {
    Heap = 1,
    FreeSpace = 2,
    Metadata = 3,
}

impl TryFrom<u8> for PageType {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Heap),
            2 => Ok(Self::FreeSpace),
            3 => Ok(Self::Metadata),
            _ => Err("unknown page type"),
        }
    }
}

// the custom header of 8 bytes
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageMetadata {
    pub version: u16,
    pub page_type: PageType,
    pub flags: u8,
}

impl PageMetadata {
    pub fn new(page_type: PageType) -> Self {
        Self {
            version: FORMAT_VERSION,
            page_type,
            flags: 0,
        }
    }

    pub fn encode(&self) -> [u8; CUSTOM_HEADER_SIZE] {
        let mut bytes = [0u8; CUSTOM_HEADER_SIZE];

        bytes[0..4].copy_from_slice(&PAGE_MAGIC.to_le_bytes());
        bytes[4..6].copy_from_slice(&self.version.to_le_bytes());
        bytes[6] = self.page_type as u8;
        bytes[7] = self.flags;

        bytes
    }

    pub fn decode(bytes: &[u8; CUSTOM_HEADER_SIZE]) -> Result<Self, &'static str> {
        let magic = u32::from_le_bytes(bytes[0..4].try_into().unwrap());

        if magic != PAGE_MAGIC {
            return Err("invalid page magic");
        }

        let version = u16::from_le_bytes(bytes[4..6].try_into().unwrap());

        if version != FORMAT_VERSION {
            return Err("unsupported page format");
        }

        Ok(Self {
            version,
            page_type: PageType::try_from(bytes[6])?,
            flags: bytes[7],
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotEntry {
    pub offset: u16,
    pub length: u16,
}

impl SlotEntry {
    pub fn encode(&self) -> [u8; SLOT_SIZE] {
        let mut bytes = [0u8; SLOT_SIZE];

        bytes[0..2].copy_from_slice(&self.offset.to_le_bytes());
        bytes[2..4].copy_from_slice(&self.length.to_le_bytes());

        bytes
    }

    pub fn decode(bytes: &[u8; SLOT_SIZE]) -> Self {
        Self {
            offset: u16::from_le_bytes([bytes[0], bytes[1]]),
            length: u16::from_le_bytes([bytes[2], bytes[3]]),
        }
    }

    pub fn is_unused(&self) -> bool {
        self.length == 0
    }

    pub fn end(&self) -> Option<u16> {
        self.offset.checked_add(self.length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_round_trip() {
        let metadata = PageMetadata {
            version: FORMAT_VERSION,
            page_type: PageType::Heap,
            flags: 0b0000_0011,
        };

        let encoded = metadata.encode();
        let decoded = PageMetadata::decode(&encoded).unwrap();

        assert_eq!(decoded, metadata);
    }

    #[test]
    fn metadata_rejects_invalid_magic() {
        let mut bytes = PageMetadata::new(PageType::Heap).encode();

        bytes[0..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());

        let result = PageMetadata::decode(&bytes);

        assert_eq!(result, Err("invalid page magic"));
    }

    #[test]
    fn metadata_rejects_invalid_version() {
        let mut bytes = PageMetadata::new(PageType::Heap).encode();

        bytes[4..6].copy_from_slice(&999u16.to_le_bytes());

        let result = PageMetadata::decode(&bytes);

        assert_eq!(result, Err("unsupported page format"));
    }

    #[test]
    fn metadata_rejects_invalid_page_type() {
        let mut bytes = PageMetadata::new(PageType::Heap).encode();

        bytes[6] = 255;

        let result = PageMetadata::decode(&bytes);

        assert_eq!(result, Err("unknown page type"));
    }

    #[test]
    fn slot_entry_round_trip() {
        let slot = SlotEntry {
            offset: 128,
            length: 512,
        };

        let encoded = slot.encode();
        let decoded = SlotEntry::decode(&encoded);

        assert_eq!(decoded, slot);
    }

    #[test]
    fn slot_entry_is_unused_when_length_is_zero() {
        let slot = SlotEntry {
            offset: 0,
            length: 0,
        };

        assert!(slot.is_unused());
    }

    #[test]
    fn slot_entry_is_not_unused_when_length_is_nonzero() {
        let slot = SlotEntry {
            offset: 128,
            length: 64,
        };

        assert!(!slot.is_unused());
    }

    #[test]
    fn slot_entry_end_calculation() {
        let slot = SlotEntry {
            offset: 128,
            length: 512,
        };

        assert_eq!(slot.end(), Some(640));
    }

    #[test]
    fn slot_entry_end_detects_overflow() {
        let slot = SlotEntry {
            offset: u16::MAX,
            length: 1,
        };

        assert_eq!(slot.end(), None);
    }

    #[test]
    fn zero_length_slot_end() {
        let slot = SlotEntry {
            offset: 100,
            length: 0,
        };

        assert_eq!(slot.end(), Some(100));
    }
}
