//! Server identity, signed Noise static key and client pins (TOFU).

use std::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::Error;
use crate::handshake;
use crate::wire::{IDENTITY_PUB_LEN, SIGNATURE_LEN, fingerprint_from_pub};

pub const PROOF_LEN: usize = IDENTITY_PUB_LEN + 32 + SIGNATURE_LEN;
const PROOF_DOMAIN: &[u8] = b"anchor-net-server-static-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IdentityFingerprint(pub [u8; 32]);

impl fmt::Display for IdentityFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl IdentityFingerprint {
    pub fn of_public_key(pubkey: &[u8; 32]) -> Self {
        fingerprint_from_pub(pubkey)
    }
}

/// Long-term server identity plus the Noise static key signed by it.
pub struct ServerIdentity {
    proving: VerifyingKey,
    static_private: [u8; 32],
    static_public: [u8; 32],
    signature: [u8; SIGNATURE_LEN],
    fingerprint: IdentityFingerprint,
}

impl fmt::Debug for ServerIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerIdentity")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

impl ServerIdentity {
    pub fn generate() -> Result<Self, Error> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|_| Error::Crypto("system randomness failed"))?;
        let params = handshake::noise_params(handshake::Mode::Xx)?;
        let keys = snow::Builder::new(params)
            .generate_keypair()
            .map_err(|_| Error::Crypto("static key generation failed"))?;
        if keys.private.len() != 32 || keys.public.len() != 32 {
            return Err(Error::Crypto("unexpected static key size"));
        }
        let mut static_private = [0u8; 32];
        let mut static_public = [0u8; 32];
        static_private.copy_from_slice(&keys.private);
        static_public.copy_from_slice(&keys.public);
        Self::from_parts(seed, static_private, static_public)
    }

    fn from_parts(
        seed: [u8; 32],
        static_private: [u8; 32],
        static_public: [u8; 32],
    ) -> Result<Self, Error> {
        let signing = SigningKey::from_bytes(&seed);
        let proving = signing.verifying_key();
        let signature = signing.sign(&proof_message(&static_public)).to_bytes();
        let fingerprint = IdentityFingerprint::of_public_key(&proving.to_bytes());
        Ok(Self {
            proving,
            static_private,
            static_public,
            signature,
            fingerprint,
        })
    }

    pub fn fingerprint(&self) -> IdentityFingerprint {
        self.fingerprint
    }

    pub fn identity_public(&self) -> [u8; 32] {
        self.proving.to_bytes()
    }

    pub fn static_public(&self) -> [u8; 32] {
        self.static_public
    }

    pub fn static_private(&self) -> &[u8; 32] {
        &self.static_private
    }

    /// The signed proof sent inside the server's final Noise handshake message.
    pub fn proof(&self) -> [u8; PROOF_LEN] {
        let mut out = [0u8; PROOF_LEN];
        out[..32].copy_from_slice(&self.identity_public());
        out[32..64].copy_from_slice(&self.static_public);
        out[64..].copy_from_slice(&self.signature);
        out
    }
}

fn proof_message(static_public: &[u8; 32]) -> [u8; 32 + PROOF_DOMAIN.len()] {
    let mut msg = [0u8; 32 + PROOF_DOMAIN.len()];
    msg[..PROOF_DOMAIN.len()].copy_from_slice(PROOF_DOMAIN);
    msg[PROOF_DOMAIN.len()..].copy_from_slice(static_public);
    msg
}

/// Verifies the server proof and checks that the signed key matches the Noise transcript key.
pub fn verify_proof(
    proof: &[u8],
    remote_static: &[u8; 32],
) -> Result<([u8; 32], IdentityFingerprint), Error> {
    if proof.len() != PROOF_LEN {
        return Err(Error::Crypto("bad identity proof length"));
    }
    let mut identity_pub = [0u8; 32];
    identity_pub.copy_from_slice(&proof[..32]);
    let mut static_pub = [0u8; 32];
    static_pub.copy_from_slice(&proof[32..64]);
    if &static_pub != remote_static {
        return Err(Error::Crypto("static key is not signed by proof"));
    }
    let mut signature_bytes = [0u8; SIGNATURE_LEN];
    signature_bytes.copy_from_slice(&proof[64..]);
    let signature = Signature::from_bytes(&signature_bytes);
    let key = VerifyingKey::from_bytes(&identity_pub)
        .map_err(|_| Error::Crypto("invalid identity public key"))?;
    key.verify_strict(&proof_message(&static_pub), &signature)
        .map_err(|_| Error::Crypto("identity proof signature invalid"))?;
    let fingerprint = IdentityFingerprint::of_public_key(&identity_pub);
    Ok((identity_pub, fingerprint))
}

/// Client's remembered server identity. Presence of `static_key` enables the one-round-trip IK
/// mode; without it the client uses XX and TOFU-learns the identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerPin {
    pub identity_public: [u8; 32],
    pub static_key: Option<[u8; 32]>,
}

impl ServerPin {
    pub fn identity_only(identity_public: [u8; 32]) -> Self {
        Self {
            identity_public,
            static_key: None,
        }
    }

    pub fn with_static(identity_public: [u8; 32], static_key: [u8; 32]) -> Self {
        Self {
            identity_public,
            static_key: Some(static_key),
        }
    }

    pub fn fingerprint(&self) -> IdentityFingerprint {
        IdentityFingerprint::of_public_key(&self.identity_public)
    }
}
