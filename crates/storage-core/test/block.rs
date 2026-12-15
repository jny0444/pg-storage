use storage_core::{BLOCK_SIZE, Block};

#[test]
fn test_new_block_is_zeroed() {
    let block = Block::new();

    assert!(block.as_bytes().iter().all(|&b| b == 0));
}

#[test]
fn block_has_exact_size() {
    let block = Block::new();

    assert_eq!(block.as_bytes().len(), BLOCK_SIZE);
}

#[test]
fn block_round_trip() {
    let mut original = Block::new();

    original.as_bytes_mut()[100] = 42;
    original.as_bytes_mut()[8191] = 99;

    let restored = Block::from_bytes(original.as_bytes()).unwrap();

    assert_eq!(original, restored);
}

#[test]
fn reject_invalid_block_size() {
    let bytes = [0u8; 100];

    let result = Block::from_bytes(&bytes);

    assert_eq!(result.unwrap_err(), "invalid block size".to_string());
}
