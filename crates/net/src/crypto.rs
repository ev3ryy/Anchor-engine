//! Directional AEAD state over the cipher keys split from a Noise handshake.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

use crate::Error;

pub fn encrypt(key: &[u8; 32], nonce: u64, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    let nonce = make_nonce(nonce);
    cipher
        .encrypt(
            &Nonce::from(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("encrypt failed"))
}

pub fn decrypt(
    key: &[u8; 32],
    nonce: u64,
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, Error> {
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    let nonce = make_nonce(nonce);
    cipher
        .decrypt(
            &Nonce::from(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| Error::Crypto("decrypt failed"))
}

fn make_nonce(packet_number: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&packet_number.to_le_bytes());
    nonce
}

/// Noise `REKEY`: encrypt 32 zero bytes at the maximum nonce and take the ciphertext as the key.
pub fn rekey(key: &[u8; 32]) -> [u8; 32] {
    let cipher = ChaCha20Poly1305::new(&Key::from(*key));
    let mut nonce = [0u8; 12];
    nonce[..8].copy_from_slice(&u64::MAX.to_le_bytes());
    if let Ok(out) = cipher.encrypt(&Nonce::from(nonce), [0u8; 32].as_ref()) {
        let mut next = [0u8; 32];
        next.copy_from_slice(&out[..32]);
        next
    } else {
        [0u8; 32]
    }
}

pub struct SendKeys {
    key: [u8; 32],
    generation: u16,
    packets_in_generation: u64,
    generation_started_ms: u64,
    rekey_after_packets: u64,
    rekey_after_ms: u64,
    rekeys: u64,
}

impl SendKeys {
    pub fn new(key: [u8; 32], now_ms: u64, rekey_after_packets: u64, rekey_after_ms: u64) -> Self {
        Self {
            key,
            generation: 0,
            packets_in_generation: 0,
            generation_started_ms: now_ms,
            rekey_after_packets,
            rekey_after_ms,
            rekeys: 0,
        }
    }

    pub fn generation(&self) -> u16 {
        self.generation
    }

    pub fn rekeys(&self) -> u64 {
        self.rekeys
    }

    /// Rotates to the next key generation when a packet/age limit is reached and returns the
    /// generation that the next [`Self::seal`] will use. Call only when a packet is actually sent.
    pub fn begin_packet(&mut self, now_ms: u64) -> u16 {
        if self.packets_in_generation >= self.rekey_after_packets
            || now_ms.saturating_sub(self.generation_started_ms) >= self.rekey_after_ms
        {
            let next = rekey(&self.key);
            self.key = next;
            self.generation = self.generation.wrapping_add(1);
            self.packets_in_generation = 0;
            self.generation_started_ms = now_ms;
            self.rekeys += 1;
        }
        self.generation
    }

    pub fn seal(
        &mut self,
        packet_number: u64,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let ciphertext = encrypt(&self.key, packet_number, aad, plaintext)?;
        self.packets_in_generation += 1;
        Ok(ciphertext)
    }
}

pub struct RecvKeys {
    generation: u16,
    current: [u8; 32],
    previous: Option<(u16, [u8; 32])>,
    next: (u16, [u8; 32]),
}

impl RecvKeys {
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            generation: 0,
            current: key,
            previous: None,
            next: (1, rekey(&key)),
        }
    }

    pub fn generation(&self) -> u16 {
        self.generation
    }

    /// Decrypts with the key matching the packet's generation and promotes the next key on first
    /// successful use. Old generations are kept for reordered datagrams.
    pub fn open(
        &mut self,
        generation: u16,
        packet_number: u64,
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, Error> {
        if generation == self.generation {
            return decrypt(&self.current, packet_number, aad, ciphertext);
        }
        if let Some((previous_generation, key)) = &self.previous {
            if generation == *previous_generation {
                return decrypt(key, packet_number, aad, ciphertext);
            }
        }
        if generation == self.next.0 {
            let plaintext = decrypt(&self.next.1, packet_number, aad, ciphertext)?;
            let promoted = self.next.1;
            let promoted_gen = self.next.0;
            self.previous = Some((self.generation, self.current));
            self.current = promoted;
            self.generation = promoted_gen;
            self.next = (promoted_gen.wrapping_add(1), rekey(&promoted));
            return Ok(plaintext);
        }
        Err(Error::Crypto("unknown key generation"))
    }
}
