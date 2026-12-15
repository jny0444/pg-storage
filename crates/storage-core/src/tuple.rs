use crate::page::{align_up, max_align};

pub const SIZEOF_HEAP_TUPLE_HEADER: usize = 23;

pub const HEAP_HASNULL: u16 = 0x0001; // 1 (u16, 0b0000_0000_0000_0001)
pub const HEAP_HASVARWIDTH: u16 = 0x0002; // 2 (u16, 0b0000_0000_0000_0010)
pub const HEAP_XMIN_COMMITTED: u16 = 0x0100; // 256 (u16, 0b0000_0001_0000_0000)
pub const HEAP_XMIN_INVALID: u16 = 0x0200; // 512 (u16, 0b0000_0010_0000_0000)
pub const HEAP_XMAX_COMMITTED: u16 = 0x0400; // 1024 (u16, 0b0000_0100_0000_0000)
pub const HEAP_XMAX_INVALID: u16 = 0x0800; // 2048 (u16, 0b0000_1000_0000_0000)
pub const HEAP_NATTS_MASK: u16 = 0x07FF; // 2047 (u16, 0b0000_0111_1111_1111)

pub const INVALID_TRANSACTION_ID: u32 = 0;
pub const FIRST_NORMAL_TRANSACTION_ID: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgType {
    Bool,
    Int4,
    Int8,
    Float8,
    Text,
    Varchar,
}

impl PgType {
    pub fn oid(self) -> u32 {
        match self {
            PgType::Bool => 16,
            PgType::Int8 => 20,
            PgType::Int4 => 23,
            PgType::Text => 25,
            PgType::Float8 => 701,
            PgType::Varchar => 1043,
        }
    }

    pub fn from_oid(oid: u32) -> Option<Self> {
        match oid {
            16 => Some(PgType::Bool),
            20 => Some(PgType::Int8),
            23 => Some(PgType::Int4),
            25 => Some(PgType::Text),
            701 => Some(PgType::Float8),
            1043 => Some(PgType::Varchar),
            _ => None,
        }
    }

    pub fn type_name(self) -> &'static str {
        match self {
            PgType::Bool => "bool",
            PgType::Int4 => "int4",
            PgType::Int8 => "int8",
            PgType::Float8 => "float8",
            PgType::Text => "text",
            PgType::Varchar => "varchar",
        }
    }
}

/// single column or a field value in a row
#[derive(Debug, Clone, PartialEq)]
pub enum Datum {
    Null,
    Bool(bool),
    Int4(i32),
    Int8(i64),
    Float8(f64),
    Text(String),
}

/// locates tuples
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemPointer {
    pub block_id: u32,
    pub offset: u16,
}

impl ItemPointer {
    pub const SIZE: usize = 6; // 6 bytes

    pub const fn new(block_id: u32, offset: u16) -> Self {
        Self { block_id, offset }
    }

    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        bytes[0..4].copy_from_slice(&self.block_id.to_ne_bytes());
        bytes[4..6].copy_from_slice(&self.offset.to_ne_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TupleError> {
        if bytes.len() < Self::SIZE {
            return Err(TupleError::InvalidTuple);
        }
        Ok(Self {
            block_id: u32::from_ne_bytes(bytes[0..4].try_into().unwrap()),
            offset: u16::from_ne_bytes(bytes[4..6].try_into().unwrap()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TupleError {
    InvalidTuple,
    ColumnCountMismatch { expected: usize, actual: usize },
    TypeMismatch,
    InvalidUtf8,
}

/// PostgreSQL `HeapTupleHeaderData` (23 bytes fixed header + optional null bitmap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeapTupleHeader {
    pub t_xmin: u32,
    pub t_xmax: u32,
    pub t_cid: u32,
    pub t_ctid: ItemPointer,
    pub t_infomask2: u16,
    pub t_infomask: u16,
    pub t_hoff: u8, // optional null bitmap
}

impl HeapTupleHeader {
    pub fn new(
        xmin: u32,
        cid: u32,
        ctid: ItemPointer,
        natts: u16,
        has_nulls: bool,
        has_varwidth: bool,
    ) -> Self {
        let bitmap_bytes = if has_nulls {
            (natts as usize).div_ceil(8)
        } else {
            0
        };
        let t_hoff = max_align(SIZEOF_HEAP_TUPLE_HEADER + bitmap_bytes) as u8;
        let mut t_infomask = HEAP_XMAX_INVALID;
        if has_nulls {
            t_infomask |= HEAP_HASNULL;
        }
        if has_varwidth {
            t_infomask |= HEAP_HASVARWIDTH;
        }

        Self {
            t_xmin: xmin,
            t_xmax: INVALID_TRANSACTION_ID,
            t_cid: cid,
            t_ctid: ctid,
            t_infomask2: natts & HEAP_NATTS_MASK,
            t_infomask,
            t_hoff,
        }
    }

    pub fn natts(&self) -> usize {
        (self.t_infomask2 & HEAP_NATTS_MASK) as usize
    }

    pub fn has_nulls(&self) -> bool {
        (self.t_infomask & HEAP_HASNULL) != 0
    }

    pub fn encode(&self) -> [u8; SIZEOF_HEAP_TUPLE_HEADER] {
        let mut bytes = [0u8; SIZEOF_HEAP_TUPLE_HEADER];
        bytes[0..4].copy_from_slice(&self.t_xmin.to_ne_bytes());
        bytes[4..8].copy_from_slice(&self.t_xmax.to_ne_bytes());
        bytes[8..12].copy_from_slice(&self.t_cid.to_ne_bytes());
        bytes[12..18].copy_from_slice(&self.t_ctid.encode());
        bytes[18..20].copy_from_slice(&self.t_infomask2.to_ne_bytes());
        bytes[20..22].copy_from_slice(&self.t_infomask.to_ne_bytes());
        bytes[22] = self.t_hoff;
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TupleError> {
        if bytes.len() < SIZEOF_HEAP_TUPLE_HEADER {
            return Err(TupleError::InvalidTuple);
        }
        Ok(Self {
            t_xmin: u32::from_ne_bytes(bytes[0..4].try_into().unwrap()),
            t_xmax: u32::from_ne_bytes(bytes[4..8].try_into().unwrap()),
            t_cid: u32::from_ne_bytes(bytes[8..12].try_into().unwrap()),
            t_ctid: ItemPointer::decode(&bytes[12..18])?,
            t_infomask2: u16::from_ne_bytes(bytes[18..20].try_into().unwrap()),
            t_infomask: u16::from_ne_bytes(bytes[20..22].try_into().unwrap()),
            t_hoff: bytes[22],
        })
    }
}

/// Encodes a `HeapTupleHeader` and slice of `Datum`s into PostgreSQL heap tuple bytes.
pub fn encode_heap_tuple(xmin: u32, cid: u32, ctid: ItemPointer, datums: &[Datum]) -> Vec<u8> {
    let has_nulls = datums.iter().any(|d| matches!(d, Datum::Null));
    let has_varwidth = datums.iter().any(|d| matches!(d, Datum::Text(_)));
    let header = HeapTupleHeader::new(
        xmin,
        cid,
        ctid,
        datums.len() as u16,
        has_nulls,
        has_varwidth,
    );

    let mut buf = Vec::with_capacity(header.t_hoff as usize + datums.len() * 8);
    buf.extend_from_slice(&header.encode());

    if has_nulls {
        let bitmap_len = datums.len().div_ceil(8);
        let mut bitmap = vec![0u8; bitmap_len];
        for (i, datum) in datums.iter().enumerate() {
            // In PostgreSQL, bit=1 means NOT NULL, bit=0 means NULL.
            if !matches!(datum, Datum::Null) {
                bitmap[i / 8] |= 1 << (i % 8);
            }
        }
        buf.extend_from_slice(&bitmap);
    }

    buf.resize(header.t_hoff as usize, 0);

    for datum in datums {
        match datum {
            Datum::Null => {}
            Datum::Bool(v) => {
                buf.push(u8::from(*v));
            }
            Datum::Int4(v) => {
                let aligned = align_up(buf.len(), 4);
                buf.resize(aligned, 0);
                buf.extend_from_slice(&v.to_ne_bytes());
            }
            Datum::Int8(v) => {
                let aligned = align_up(buf.len(), 8);
                buf.resize(aligned, 0);
                buf.extend_from_slice(&v.to_ne_bytes());
            }
            Datum::Float8(v) => {
                let aligned = align_up(buf.len(), 8);
                buf.resize(aligned, 0);
                buf.extend_from_slice(&v.to_ne_bytes());
            }
            Datum::Text(s) => {
                let aligned = align_up(buf.len(), 4);
                buf.resize(aligned, 0);
                let raw = s.as_bytes();
                // 4-byte uncompressed PostgreSQL varlena header: (len + 4) << 2
                let varlena_hdr = ((raw.len() + 4) as u32) << 2;
                buf.extend_from_slice(&varlena_hdr.to_ne_bytes());
                buf.extend_from_slice(raw);
            }
        }
    }

    buf
}

/// Decodes a PostgreSQL heap tuple into `(HeapTupleHeader, Vec<Datum>)`.
pub fn decode_heap_tuple(
    bytes: &[u8],
    types: &[PgType],
) -> Result<(HeapTupleHeader, Vec<Datum>), TupleError> {
    let header = HeapTupleHeader::decode(bytes)?;
    let natts = header.natts();
    if natts != types.len() {
        return Err(TupleError::ColumnCountMismatch {
            expected: types.len(),
            actual: natts,
        });
    }

    let hoff = header.t_hoff as usize;
    if hoff > bytes.len() || hoff < SIZEOF_HEAP_TUPLE_HEADER {
        return Err(TupleError::InvalidTuple);
    }

    let has_nulls = header.has_nulls();
    let bitmap = if has_nulls {
        let bitmap_len = natts.div_ceil(8);
        if SIZEOF_HEAP_TUPLE_HEADER + bitmap_len > hoff {
            return Err(TupleError::InvalidTuple);
        }
        &bytes[SIZEOF_HEAP_TUPLE_HEADER..SIZEOF_HEAP_TUPLE_HEADER + bitmap_len]
    } else {
        &[]
    };

    let mut offset = hoff;
    let mut datums = Vec::with_capacity(natts);

    for (i, ty) in types.iter().enumerate() {
        if has_nulls && (bitmap[i / 8] & (1 << (i % 8))) == 0 {
            datums.push(Datum::Null);
            continue;
        }

        match ty {
            PgType::Bool => {
                if offset + 1 > bytes.len() {
                    return Err(TupleError::InvalidTuple);
                }
                datums.push(Datum::Bool(bytes[offset] != 0));
                offset += 1;
            }
            PgType::Int4 => {
                offset = align_up(offset, 4);
                if offset + 4 > bytes.len() {
                    return Err(TupleError::InvalidTuple);
                }
                let val = i32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
                datums.push(Datum::Int4(val));
                offset += 4;
            }
            PgType::Int8 => {
                offset = align_up(offset, 8);
                if offset + 8 > bytes.len() {
                    return Err(TupleError::InvalidTuple);
                }
                let val = i64::from_ne_bytes(bytes[offset..offset + 8].try_into().unwrap());
                datums.push(Datum::Int8(val));
                offset += 8;
            }
            PgType::Float8 => {
                offset = align_up(offset, 8);
                if offset + 8 > bytes.len() {
                    return Err(TupleError::InvalidTuple);
                }
                let val = f64::from_ne_bytes(bytes[offset..offset + 8].try_into().unwrap());
                datums.push(Datum::Float8(val));
                offset += 8;
            }
            PgType::Text | PgType::Varchar => {
                offset = align_up(offset, 4);
                if offset + 4 > bytes.len() {
                    return Err(TupleError::InvalidTuple);
                }
                let hdr = u32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
                let total_len = (hdr >> 2) as usize;
                if total_len < 4 || offset + total_len > bytes.len() {
                    return Err(TupleError::InvalidTuple);
                }
                let str_bytes = &bytes[offset + 4..offset + total_len];
                let s = std::str::from_utf8(str_bytes).map_err(|_| TupleError::InvalidUtf8)?;
                datums.push(Datum::Text(s.to_string()));
                offset += total_len;
            }
        }
    }

    Ok((header, datums))
}
