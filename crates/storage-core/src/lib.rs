pub mod block;
pub mod page;
pub mod slotted_page;

/*
 *
 *   pg header - 24 bytes
 *   custom header - 8 bytes
 *   slots - offset - 2 bytes
 *         - length - 2 bytes
 *   empty space
 *   tuple storage
 *
 *   all stored in 8192 bytes
 *
 */

pub use block::{BLOCK_SIZE, Block, BlockId};
pub use slotted_page::{PageError, SlottedPage};
