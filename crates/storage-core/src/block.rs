pub const BLOCK_SIZE: usize = 8 * 1024; // 8 bytes

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    bytes: Box<[u8; BLOCK_SIZE]>,
}

impl Block {
    pub fn new() -> Self {
        Self {
            bytes: Box::new([0; BLOCK_SIZE]),
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() != BLOCK_SIZE {
            return Err("invalid block size".to_string());
        }

        let mut block = Self::new();
        block.bytes.copy_from_slice(bytes);

        Ok(block)
    }

    pub fn as_bytes(&self) -> &[u8; BLOCK_SIZE] {
        &self.bytes
    }

    pub fn as_bytes_mut(&mut self) -> &mut [u8; BLOCK_SIZE] {
        &mut self.bytes
    }
}

impl Default for Block {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
