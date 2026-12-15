pub const BLOCK_SIZE: usize = 8 * 1024; // 8192 = 8 bytes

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
