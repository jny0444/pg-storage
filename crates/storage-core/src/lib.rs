pub mod block;
pub mod checksum;
pub mod page;
pub mod slotted_page;
pub mod tuple;

/*
 *
 *   pg header (PageHeaderData) - 24 bytes
 *   line pointers (ItemIdData) - 4 bytes each (lp_off:15, lp_flags:2, lp_len:15)
 *   empty space
 *   tuple storage (8-byte MAXALIGNed)
 *   special space
 *
 *   all stored in 8192 bytes
 *
 */

pub use block::{BLOCK_SIZE, Block, BlockId};
pub use checksum::{compute_page_checksum, set_page_checksum, verify_page_checksum};
pub use page::{ItemId, ItemIdFlags, PageHeader};
pub use slotted_page::{PageError, SlottedPage};
pub use tuple::{
    Datum, HEAP_HASNULL, HEAP_HASVARWIDTH, HEAP_XMAX_COMMITTED, HEAP_XMAX_INVALID,
    HEAP_XMIN_COMMITTED, HEAP_XMIN_INVALID, HeapTupleHeader, ItemPointer, PgType,
    SIZEOF_HEAP_TUPLE_HEADER, TupleError, decode_heap_tuple, encode_heap_tuple,
};
