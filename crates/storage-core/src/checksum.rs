use crate::{BLOCK_SIZE, BlockId};

const N_SUMS: usize = 32;
const FNV_PRIME: u32 = 16777619;

/// Base offsets (`checksumBaseOffsets[N_SUMS]`) from PostgreSQL's
/// `src/include/storage/checksum_impl.h`, used to initialize each of the
/// 32 parallel FNV-1a lanes into a distinct starting state.
/// Each constant is a `u32` (e.g. `0x5B1F36E9` = `1_528_772_329_u32`).
const CHECKSUM_INIT: [u32; N_SUMS] = [
    0x5B1F36E9, 0xB8525960, 0x02AB50AA, 0x1DE66D2A, 0x79FF467A, 0x9BB9F8A3, 0x217E7CD2, 0x83E13D2C,
    0xF8D4474F, 0xE39EB970, 0x42C6AE16, 0x993216FA, 0x7B093B5D, 0x98DAFF3C, 0xF718902A, 0x0B1C9CDB,
    0xE58F764B, 0x187636BC, 0x5D7B3BB1, 0xE73DE7DE, 0x92BEC979, 0xCCA6C0B2, 0x304A0979, 0x85AA43D4,
    0x783125BB, 0x6CA8EAA2, 0xE407EAC6, 0x4B5CFC3E, 0x9FBF8C76, 0x15CA20BE, 0xF2CA9FD3, 0x959BD756,
];

#[inline]
fn checksum_comp(checksum: u32, value: u32) -> u32 {
    let tmp = checksum ^ value;
    tmp.wrapping_mul(FNV_PRIME) ^ (tmp >> 17)
}

/// Computes the PostgreSQL 16-bit page checksum (`pg_checksum_page`).
///
/// The `pd_checksum` field (bytes `8..10`) is treated as zero during computation,
/// and `block_id` is mixed into the state so swapped blocks are detected.
pub fn compute_page_checksum(page: &[u8; BLOCK_SIZE], block_id: BlockId) -> u16 {
    let mut sums = CHECKSUM_INIT;

    let (chunks, _remainder) = page.as_chunks::<4>();

    for (idx, chunk) in chunks.iter().enumerate() {
        let mut word_bytes = [chunk[0], chunk[1], chunk[2], chunk[3]];
        // Bytes 8..10 hold pd_checksum (first two bytes of word index 2).
        if idx == 2 {
            word_bytes[0] = 0;
            word_bytes[1] = 0;
        }
        let word = u32::from_ne_bytes(word_bytes);
        let lane = idx % N_SUMS;
        sums[lane] = checksum_comp(sums[lane], word);
    }

    let mut result = 0u32;
    for sum in &mut sums {
        *sum = checksum_comp(*sum, 0);
        *sum = checksum_comp(*sum, 0);
        result ^= *sum;
    }

    // Mix in the block number after folding, matching pg_checksum_page().
    result ^= block_id.0;

    ((result % 65535) + 1) as u16
}

/// Computes and writes `pd_checksum` into bytes `8..10` of `page`.
pub fn set_page_checksum(page: &mut [u8; BLOCK_SIZE], block_id: BlockId) {
    let checksum = compute_page_checksum(page, block_id);
    page[8..10].copy_from_slice(&checksum.to_ne_bytes());
}

/// Verifies `pd_checksum` in `page` against `compute_page_checksum`.
pub fn verify_page_checksum(page: &[u8; BLOCK_SIZE], block_id: BlockId) -> bool {
    let stored = u16::from_ne_bytes([page[8], page[9]]);
    stored != 0 && stored == compute_page_checksum(page, block_id)
}
