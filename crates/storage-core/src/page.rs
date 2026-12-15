use crate::block::BLOCK_SIZE;

pub const PG_PAGE_HEADER_SIZE: usize = 24; // 24 bytes
pub const PAGE_HEADER_SIZE: usize = PG_PAGE_HEADER_SIZE; // 24 bytes
pub const ITEM_ID_SIZE: usize = 4; // 4 bytes
pub const MAXALIGN: usize = 8; // 8 bytes

pub const PG_PAGE_LAYOUT_VERSION: u16 = 4;

pub const PD_HAS_FREE_LINES: u16 = 0x0001; // 1 (u16, 0b0000_0000_0000_0001)
pub const PD_PAGE_FULL: u16 = 0x0002; // 2 (u16, 0b0000_0000_0000_0010)
pub const PD_ALL_VISIBLE: u16 = 0x0004; // 4 (u16, 0b0000_0000_0000_0100)
pub const PD_VALID_FLAG_BITS: u16 = 0x0007; // 7 (u16, 0b0000_0000_0000_0111)

// Aligns `offset` up to `align` (must be a power of two).
pub const fn align_up(offset: usize, align: usize) -> usize {
    (offset + (align - 1)) & !(align - 1)
}

// gives you the maximum safe align
pub const fn max_align(len: usize) -> usize {
    align_up(len, MAXALIGN)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageHeader {
    /// 0xaaaaaaaabbbbbbbb;
    /// aaaaaaaa -> xlogid (u32)
    /// bbbbbbbb -> xrecoff (u32)
    pub lsn: u64,
    pub checksum: u16,
    pub flags: u16,
    pub lower: u16,
    pub upper: u16,
    pub special: u16,
    /// 0xaabb; aa -> page size high byte (e.g. 0x20 for 8192), bb -> layout version (e.g. 0x04)
    pub pagesize_version: u16,
    pub prune_xid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageHeaderError {
    InvalidSize { actual: usize },
    InvalidSpecialSize { size: usize },
}

impl PageHeader {
    pub fn new() -> Self {
        Self::with_special_size(0).expect("zero special size is always valid")
    }

    /// Initializes a PostgreSQL page header with `special_size` bytes reserved at the end of the page.
    pub fn with_special_size(special_size: usize) -> Result<Self, PageHeaderError> {
        let aligned_special = max_align(special_size);
        if aligned_special > BLOCK_SIZE - PG_PAGE_HEADER_SIZE {
            return Err(PageHeaderError::InvalidSpecialSize { size: special_size });
        }

        let block_size = BLOCK_SIZE as u16;
        let special = (BLOCK_SIZE - aligned_special) as u16;

        Ok(Self {
            lsn: 0,
            checksum: 0,
            flags: 0,
            lower: PG_PAGE_HEADER_SIZE as u16,
            upper: special,
            special,
            pagesize_version: block_size | PG_PAGE_LAYOUT_VERSION,
            prune_xid: 0,
        })
    }

    pub fn page_size(&self) -> u16 {
        self.pagesize_version & 0xFF00 // 65280 (u16, 0b1111_1111_0000_0000)
    }

    pub fn layout_version(&self) -> u16 {
        self.pagesize_version & 0x00FF // 255 (u16, 0b0000_0000_1111_1111)
    }

    pub fn encode(&self) -> [u8; PG_PAGE_HEADER_SIZE] {
        let mut bytes = [0u8; PG_PAGE_HEADER_SIZE];
        let xlogid = (self.lsn >> 32) as u32;
        let xrecoff = self.lsn as u32;

        bytes[0..4].copy_from_slice(&xlogid.to_ne_bytes());
        bytes[4..8].copy_from_slice(&xrecoff.to_ne_bytes());
        bytes[8..10].copy_from_slice(&self.checksum.to_ne_bytes());
        bytes[10..12].copy_from_slice(&self.flags.to_ne_bytes());
        bytes[12..14].copy_from_slice(&self.lower.to_ne_bytes());
        bytes[14..16].copy_from_slice(&self.upper.to_ne_bytes());
        bytes[16..18].copy_from_slice(&self.special.to_ne_bytes());
        bytes[18..20].copy_from_slice(&self.pagesize_version.to_ne_bytes());
        bytes[20..24].copy_from_slice(&self.prune_xid.to_ne_bytes());

        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PageHeaderError> {
        if bytes.len() != PG_PAGE_HEADER_SIZE {
            return Err(PageHeaderError::InvalidSize {
                actual: bytes.len(),
            });
        }

        let xlogid = u32::from_ne_bytes(bytes[0..4].try_into().unwrap());
        let xrecoff = u32::from_ne_bytes(bytes[4..8].try_into().unwrap());

        Ok(Self {
            lsn: ((xlogid as u64) << 32) | (xrecoff as u64),
            checksum: u16::from_ne_bytes(bytes[8..10].try_into().unwrap()),
            flags: u16::from_ne_bytes(bytes[10..12].try_into().unwrap()),
            lower: u16::from_ne_bytes(bytes[12..14].try_into().unwrap()),
            upper: u16::from_ne_bytes(bytes[14..16].try_into().unwrap()),
            special: u16::from_ne_bytes(bytes[16..18].try_into().unwrap()),
            pagesize_version: u16::from_ne_bytes(bytes[18..20].try_into().unwrap()),
            prune_xid: u32::from_ne_bytes(bytes[20..24].try_into().unwrap()),
        })
    }
}

impl Default for PageHeader {
    fn default() -> Self {
        Self::new()
    }
}

/// PostgreSQL line pointer state (`lp_flags`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ItemIdFlags {
    Unused = 0,
    Normal = 1,
    Redirect = 2,
    Dead = 3,
}

impl ItemIdFlags {
    fn from_bits(bits: u32) -> Self {
        match bits & 0x03 { // 3 (u32, 0b11)
            0 => Self::Unused,
            1 => Self::Normal,
            2 => Self::Redirect,
            _ => Self::Dead,
        }
    }
}

/// PostgreSQL `ItemIdData`: 15-bit `lp_off`, 2-bit `lp_flags`, 15-bit `lp_len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemId {
    pub offset: u16,
    pub flags: ItemIdFlags,
    pub length: u16,
}

impl ItemId {
    pub const fn unused() -> Self {
        Self {
            offset: 0,
            flags: ItemIdFlags::Unused,
            length: 0,
        }
    }

    pub const fn normal(offset: u16, length: u16) -> Self {
        Self {
            offset,
            flags: ItemIdFlags::Normal,
            length,
        }
    }

    pub const fn is_unused(&self) -> bool {
        matches!(self.flags, ItemIdFlags::Unused)
    }

    pub const fn is_normal(&self) -> bool {
        matches!(self.flags, ItemIdFlags::Normal)
    }

    pub const fn has_storage(&self) -> bool {
        matches!(self.flags, ItemIdFlags::Normal | ItemIdFlags::Dead) && self.length > 0
    }

    pub const fn end(&self) -> Option<u16> {
        self.offset.checked_add(self.length)
    }

    pub fn encode(&self) -> [u8; ITEM_ID_SIZE] {
        let off = (self.offset as u32) & 0x7FFF; // 32767 (u32, 0b0111_1111_1111_1111)
        let flags = (self.flags as u32) & 0x03; // 3 (u32, 0b11)
        let len = (self.length as u32) & 0x7FFF; // 32767 (u32, 0b0111_1111_1111_1111)

        ((len << 17) | (flags << 15) | off).to_ne_bytes()
    }

    pub fn decode(bytes: &[u8; ITEM_ID_SIZE]) -> Self {
        let raw = u32::from_ne_bytes(*bytes);

        Self {
            offset: (raw & 0x7FFF) as u16, // 32767 (u32, 0b0111_1111_1111_1111)
            flags: ItemIdFlags::from_bits((raw >> 15) & 0x03), // 3 (u32, 0b11)
            length: ((raw >> 17) & 0x7FFF) as u16, // 32767 (u32, 0b0111_1111_1111_1111)
        }
    }
}
