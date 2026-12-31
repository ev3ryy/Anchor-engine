//! Bit-level writer and checked reader for replication payloads.

use crate::Error;

#[derive(Default)]
pub struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(bytes: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(bytes),
            bit_len: 0,
        }
    }

    pub fn bit_len(&self) -> usize {
        self.bit_len
    }

    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    fn ensure_current(&mut self) {
        if self.bit_len % 8 == 0 {
            self.bytes.push(0);
        }
    }

    pub fn write_bit(&mut self, value: bool) {
        self.ensure_current();
        let index = self.bit_len / 8;
        let bit = self.bit_len % 8;
        if value {
            self.bytes[index] |= 1 << bit;
        }
        self.bit_len += 1;
    }

    pub fn write_bits(&mut self, mut value: u64, mut bits: u8) -> Result<(), Error> {
        if bits > 64 {
            return Err(Error::Protocol("bit count exceeds 64"));
        }
        if bits < 64 {
            value &= (1u64 << bits) - 1;
        }
        while bits > 0 {
            let bit = (value & 1) != 0;
            self.write_bit(bit);
            value >>= 1;
            bits -= 1;
        }
        Ok(())
    }

    pub fn write_u8(&mut self, value: u8) -> Result<(), Error> {
        self.write_bits(u64::from(value), 8)
    }

    pub fn write_u16(&mut self, value: u16) -> Result<(), Error> {
        self.write_bits(u64::from(value), 16)
    }

    pub fn write_u32(&mut self, value: u32) -> Result<(), Error> {
        self.write_bits(u64::from(value), 32)
    }

    pub fn write_u64(&mut self, value: u64) -> Result<(), Error> {
        self.write_bits(value, 64)
    }

    pub fn write_bytes(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.bit_len % 8 == 0 {
            self.bytes.extend_from_slice(data);
            self.bit_len += data.len() * 8;
            return Ok(());
        }
        for byte in data {
            self.write_u8(*byte)?;
        }
        Ok(())
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
}

pub struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
    total_bits: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            bit_pos: 0,
            total_bits: data.len().saturating_mul(8),
        }
    }

    pub fn remaining_bits(&self) -> usize {
        self.total_bits.saturating_sub(self.bit_pos)
    }

    pub fn read_bit(&mut self) -> Result<bool, Error> {
        if self.bit_pos >= self.total_bits {
            return Err(Error::Protocol("truncated bit stream"));
        }
        let index = self.bit_pos / 8;
        let bit = self.bit_pos % 8;
        let byte = *self
            .data
            .get(index)
            .ok_or(Error::Protocol("truncated bit stream"))?;
        self.bit_pos += 1;
        Ok(byte & (1 << bit) != 0)
    }

    pub fn read_bits(&mut self, mut bits: u8) -> Result<u64, Error> {
        if bits > 64 {
            return Err(Error::Protocol("bit count exceeds 64"));
        }
        if self.remaining_bits() < usize::from(bits) {
            return Err(Error::Protocol("truncated bit stream"));
        }
        let mut out = 0u64;
        let mut shift = 0u8;
        while bits > 0 {
            if self.bit_pos % 8 == 0 && bits >= 8 {
                let index = self.bit_pos / 8;
                let byte = *self
                    .data
                    .get(index)
                    .ok_or(Error::Protocol("truncated bit stream"))?;
                out |= u64::from(byte) << shift;
                self.bit_pos += 8;
                shift += 8;
                bits -= 8;
            } else {
                let bit = self.read_bit()?;
                if bit {
                    out |= 1u64 << shift;
                }
                shift += 1;
                bits -= 1;
            }
        }
        Ok(out)
    }

    pub fn read_u8(&mut self) -> Result<u8, Error> {
        Ok(self.read_bits(8)? as u8)
    }

    pub fn read_u16(&mut self) -> Result<u16, Error> {
        Ok(self.read_bits(16)? as u16)
    }

    pub fn read_u32(&mut self) -> Result<u32, Error> {
        Ok(self.read_bits(32)? as u32)
    }

    pub fn read_u64(&mut self) -> Result<u64, Error> {
        self.read_bits(64)
    }

    pub fn read_bytes(&mut self, len: usize) -> Result<Vec<u8>, Error> {
        if self.bit_pos % 8 == 0 {
            let start = self.bit_pos / 8;
            let end = start
                .checked_add(len)
                .ok_or(Error::Protocol("length overflow"))?;
            if end * 8 > self.total_bits {
                return Err(Error::Protocol("truncated bit stream"));
            }
            let slice = self
                .data
                .get(start..end)
                .ok_or(Error::Protocol("truncated bit stream"))?;
            self.bit_pos += len * 8;
            return Ok(slice.to_vec());
        }
        let mut out = vec![0u8; len];
        for byte in &mut out {
            *byte = self.read_u8()?;
        }
        Ok(out)
    }

    /// Verifies that only zero padding bits remain in the last byte.
    pub fn finish(&mut self) -> Result<(), Error> {
        let remaining = self.remaining_bits();
        if remaining >= 8 {
            return Err(Error::Protocol("trailing data"));
        }
        if remaining > 0 && self.read_bits(remaining as u8)? != 0 {
            return Err(Error::Protocol("non-zero padding"));
        }
        Ok(())
    }
}
