//! SPEC.md §3.2 and §3.3: the SFrame keys of each epoch, and the frames they
//! encrypt. A frame on the wire is its clear bytes followed by the SFrame
//! ciphertext; the clear bytes are SFrame's metadata, so they are
//! authenticated.

use blindrtc_wire::Slot;
use sframe::CipherSuite;
use sframe::frame::validation::{ReplayAttackProtectionStore, Tolerance};
use sframe::frame::{EncryptedFrame, MediaFrame, MonotonicCounter};
use sframe::key::{DecryptionKey, EncryptionKey};
use sframe::mls::{MlsKeyId, MlsKeyIdBitRange};
use std::collections::HashMap;

const SUITE: CipherSuite = CipherSuite::AesGcm256Sha512;
/// `E` of [RFC9605] §5.2: the low bits of the epoch in a key id.
const EPOCH_BITS: u8 = 8;
/// `S` of [RFC9605] §5.2: the bits of the sender's leaf index in a key id.
const LEAF_BITS: u8 = 8;
/// How many frames late a frame may come.
const LATE_FRAMES: usize = 1024;
/// Bytes a VP8 frame keeps clear so the browser can packetize it.
const VP8_KEY_FRAME_CLEAR: usize = 10;
const VP8_DELTA_FRAME_CLEAR: usize = 1;

/// The key id of [RFC9605] §5.2, with the slot as its context.
pub fn key_id(slot: Slot, epoch: u64, leaf: u32) -> Option<u64> {
    MlsKeyId::try_new(slot as u8, epoch, leaf, bit_range())
        .ok()
        .map(u64::from)
}

fn bit_range() -> MlsKeyIdBitRange {
    MlsKeyIdBitRange::new(EPOCH_BITS, LEAF_BITS)
}

pub struct Frames {
    sending: Option<Sending>,
    /// The current epoch last, and the one before it.
    epochs: Vec<Epoch>,
    keys: HashMap<u64, DecryptionKey>,
    /// Which frames of each key came already.
    seen: ReplayAttackProtectionStore,
}

impl Default for Frames {
    fn default() -> Self {
        Self {
            sending: None,
            epochs: Vec::new(),
            keys: HashMap::new(),
            seen: ReplayAttackProtectionStore::new(Tolerance::new(LATE_FRAMES)),
        }
    }
}

struct Sending {
    keys: Vec<EncryptionKey>,
    counters: Vec<MonotonicCounter>,
}

struct Epoch {
    number: u64,
    base_key: [u8; 32],
}

impl Frames {
    /// The host's epoch (SPEC.md §3.1): its number, the base key exported
    /// from it, and this member's leaf. False if the leaf does not fit a key
    /// id; this member then cannot send.
    pub fn set_epoch(&mut self, number: u64, base_key: [u8; 32], leaf: u32) -> bool {
        let low = |epoch: u64| epoch % (1 << EPOCH_BITS);
        self.epochs.retain(|epoch| low(epoch.number) != low(number));
        self.epochs.push(Epoch { number, base_key });
        if self.epochs.len() > 2 {
            self.epochs.remove(0);
        }
        // Keys that look like the new epoch's are of another: 256 epochs ago, or
        // before the room was made again.
        let recent: Vec<u64> = self.epochs.iter().map(|epoch| low(epoch.number)).collect();
        let is_kept = |id: u64| {
            let epoch = MlsKeyId::from_key_id(id, bit_range()).epoch_lsb();
            epoch != low(number) && recent.contains(&epoch)
        };
        self.keys.retain(|&id, _| is_kept(id));
        self.seen.retain(is_kept);

        let keys: Option<Vec<EncryptionKey>> = Slot::ALL
            .iter()
            .map(|&slot| {
                let id = key_id(slot, number, leaf)?;
                EncryptionKey::derive_from(SUITE, id, base_key).ok()
            })
            .collect();
        self.sending = keys.map(|keys| Sending {
            counters: keys.iter().map(|_| MonotonicCounter::default()).collect(),
            keys,
        });
        self.sending.is_some()
    }

    pub fn encrypt(&mut self, slot: Slot, frame: &[u8]) -> Option<Vec<u8>> {
        let sending = self.sending.as_mut()?;
        let index = slot as usize;
        let clear = clear_bytes(slot, frame);
        let media = MediaFrame::try_with_meta_data(
            &mut sending.counters[index],
            &frame[clear..],
            &frame[..clear],
        )
        .ok()?;
        let encrypted = media.encrypt(&sending.keys[index]).ok()?;
        Some(encrypted.as_ref().to_vec())
    }

    /// Decrypts a frame that came from `leaf` on `slot`. A frame whose key id
    /// names another leaf or slot is refused: in SFU mode this is what stops
    /// the SFU relabelling media (SPEC.md §3.6). So is one that came before.
    pub fn decrypt(&mut self, leaf: u32, slot: Slot, frame: &[u8]) -> Option<Vec<u8>> {
        let clear = clear_bytes(slot, frame);
        let encrypted =
            EncryptedFrame::try_with_meta_data(&frame[clear..], &frame[..clear]).ok()?;
        let id = encrypted.header().key_id();
        let named = MlsKeyId::from_key_id(id, bit_range());
        if named.context_id() != slot as u64 || named.member_index() != u64::from(leaf) {
            return None;
        }
        if !self.keys.contains_key(&id) {
            let epoch = self
                .epochs
                .iter()
                .find(|epoch| epoch.number % (1 << EPOCH_BITS) == named.epoch_lsb())?;
            let key = DecryptionKey::derive_from(SUITE, id, epoch.base_key).ok()?;
            self.keys.insert(id, key);
        }
        let media = encrypted
            .validated_decrypt(&self.keys[&id], &mut self.seen)
            .ok()?;
        Some([media.meta_data(), media.payload()].concat())
    }
}

/// SPEC.md §3.3. Bit 0 of a VP8 frame is clear on key frames.
fn clear_bytes(slot: Slot, frame: &[u8]) -> usize {
    let wanted = match frame.first() {
        Some(_) if !slot.is_video() => 0,
        Some(tag) if tag & 1 == 0 => VP8_KEY_FRAME_CLEAR,
        Some(_) => VP8_DELTA_FRAME_CLEAR,
        None => 0,
    };
    wanted.min(frame.len())
}
