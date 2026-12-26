//! SPEC.md §3.2 and §3.3: SFrame keys and frames.

use blindrtc_core::media::frames::{Frames, key_id};
use blindrtc_wire::Slot;

const BASE: [u8; 32] = [7; 32];
const OTHER_BASE: [u8; 32] = [8; 32];

fn member(epoch: u64, leaf: u32) -> Frames {
    let mut frames = Frames::default();
    assert!(frames.set_epoch(epoch, BASE, leaf));
    frames
}

fn vp8_key_frame() -> Vec<u8> {
    let mut frame = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
    frame.extend((0..500u32).map(|i| (i * 7) as u8));
    frame
}

fn vp8_delta_frame() -> Vec<u8> {
    let mut frame = vec![0x31];
    frame.extend((0..200u32).map(|i| (i * 3) as u8));
    frame
}

fn opus_frame() -> Vec<u8> {
    (0..120u32).map(|i| (i * 5 + 1) as u8).collect()
}

#[test]
fn the_key_id_is_the_slot_then_the_leaf_then_the_low_byte_of_the_epoch() {
    assert_eq!(
        key_id(Slot::Mic, 0x1234, 5),
        Some((2 << 16) | (5 << 8) | 0x34)
    );
    assert_eq!(key_id(Slot::Camera, 3, 0), Some(3));
    assert_eq!(key_id(Slot::Camera, 0, 256), None, "the leaf has 8 bits");
}

#[test]
fn bob_decrypts_what_alice_encrypts_on_every_slot() {
    let mut alice = member(4, 0);
    let mut bob = member(4, 1);
    for (slot, frame) in [
        (Slot::Camera, vp8_key_frame()),
        (Slot::Screen, vp8_delta_frame()),
        (Slot::Mic, opus_frame()),
        (Slot::ScreenAudio, opus_frame()),
    ] {
        let encrypted = alice.encrypt(slot, &frame).unwrap();
        assert_ne!(encrypted, frame);
        assert_eq!(bob.decrypt(0, slot, &encrypted), Some(frame), "{slot:?}");
    }
}

#[test]
fn a_vp8_frame_keeps_its_header_clear_and_audio_keeps_nothing() {
    let mut alice = member(4, 0);
    let key = vp8_key_frame();
    let encrypted = alice.encrypt(Slot::Camera, &key).unwrap();
    assert_eq!(encrypted[..10], key[..10]);
    assert_ne!(encrypted[10..20], key[10..20]);

    let delta = vp8_delta_frame();
    let encrypted = alice.encrypt(Slot::Camera, &delta).unwrap();
    assert_eq!(encrypted[0], delta[0]);
    assert_ne!(encrypted[1..10], delta[1..10]);

    let audio = opus_frame();
    let encrypted = alice.encrypt(Slot::Mic, &audio).unwrap();
    assert!(!encrypted.windows(16).any(|window| window == &audio[..16]));
}

#[test]
fn the_clear_bytes_are_authenticated() {
    let mut alice = member(4, 0);
    let mut bob = member(4, 1);
    let mut encrypted = alice.encrypt(Slot::Camera, &vp8_key_frame()).unwrap();
    encrypted[6] ^= 1;
    assert_eq!(bob.decrypt(0, Slot::Camera, &encrypted), None);
}

#[test]
fn a_frame_relabelled_to_another_leaf_or_slot_is_refused() {
    let mut alice = member(4, 0);
    let mut bob = member(4, 1);
    let encrypted = alice.encrypt(Slot::Camera, &vp8_key_frame()).unwrap();
    assert_eq!(
        bob.decrypt(2, Slot::Camera, &encrypted),
        None,
        "another leaf"
    );
    assert_eq!(
        bob.decrypt(0, Slot::Screen, &encrypted),
        None,
        "another slot"
    );
    assert!(bob.decrypt(0, Slot::Camera, &encrypted).is_some());
}

#[test]
fn a_frame_of_the_previous_epoch_still_decrypts_but_not_older() {
    let mut alice = member(4, 0);
    let mut bob = member(4, 1);
    let of_four = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    bob.set_epoch(5, OTHER_BASE, 1);
    assert_eq!(bob.decrypt(0, Slot::Mic, &of_four), Some(opus_frame()));
    bob.set_epoch(6, [9; 32], 1);
    assert_eq!(bob.decrypt(0, Slot::Mic, &of_four), None);
}

#[test]
fn an_epoch_with_the_same_low_byte_replaces_the_old_one() {
    let mut alice = member(1, 0);
    let mut bob = member(1, 1);
    let of_one = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    bob.set_epoch(257, OTHER_BASE, 1);
    assert_eq!(bob.decrypt(0, Slot::Mic, &of_one), None);
}

#[test]
fn a_frame_of_another_group_is_refused() {
    let mut alice = member(4, 0);
    let mut stranger = Frames::default();
    stranger.set_epoch(4, OTHER_BASE, 1);
    let encrypted = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    assert_eq!(stranger.decrypt(0, Slot::Mic, &encrypted), None);
}

#[test]
fn nothing_is_sent_before_an_epoch_or_from_a_leaf_too_large() {
    let mut frames = Frames::default();
    assert_eq!(frames.encrypt(Slot::Mic, &opus_frame()), None);
    assert!(!frames.set_epoch(1, BASE, 300));
    assert_eq!(frames.encrypt(Slot::Mic, &opus_frame()), None);
}

#[test]
fn every_frame_gets_a_new_counter() {
    let mut alice = member(4, 0);
    let first = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    let second = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    assert_ne!(first, second);
}

/// The server cannot read a frame, but it can keep one and send it again.
#[test]
fn a_frame_is_taken_once_and_one_out_of_order_still_is() {
    let mut alice = member(4, 0);
    let mut bob = member(4, 1);
    let frames: Vec<_> = (0..1100)
        .map(|_| alice.encrypt(Slot::Mic, &opus_frame()).unwrap())
        .collect();
    let mut takes = |index: usize| bob.decrypt(0, Slot::Mic, &frames[index]).is_some();

    assert!(takes(0));
    assert!(takes(2));
    assert!(takes(1), "late, but new");
    for index in 0..3 {
        assert!(!takes(index), "frame {index} again");
    }
    assert!(takes(1099));
    assert!(takes(1099 - 1023), "as late as SPEC.md §3.3 allows");
    assert!(!takes(1099 - 1024), "later than that");
}

#[test]
fn a_forged_frame_does_not_keep_the_real_ones_out() {
    let mut alice = member(4, 0);
    let mut bob = member(4, 1);
    let real = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    for _ in 0..2000 {
        alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    }
    let mut forged = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    *forged.last_mut().unwrap() ^= 1;

    assert_eq!(bob.decrypt(0, Slot::Mic, &forged), None);
    assert!(bob.decrypt(0, Slot::Mic, &real).is_some());
}

#[test]
fn a_room_made_again_starts_its_epochs_anew_with_other_keys() {
    let mut bob = member(1, 1);
    let mut alice = member(1, 0);
    let before = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    assert!(bob.decrypt(0, Slot::Mic, &before).is_some());

    let mut alice = Frames::default();
    alice.set_epoch(1, OTHER_BASE, 0);
    bob.set_epoch(0, [9; 32], 1);
    bob.set_epoch(1, OTHER_BASE, 1);
    let after = alice.encrypt(Slot::Mic, &opus_frame()).unwrap();
    assert!(bob.decrypt(0, Slot::Mic, &after).is_some());
}

/// SPEC.md Appendix B.6
#[test]
fn a_frame_as_bytes() {
    let mut frames = Frames::default();
    frames.set_epoch(5, std::array::from_fn(|index| index as u8), 2);
    let mut encrypted = |slot, frame: &[u8]| {
        let bytes = frames.encrypt(slot, frame).unwrap();
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    assert_eq!(
        encrypted(Slot::Mic, b"opus"),
        "a0020205274d38fcc0cb80e1bf95ad762ec554eb4e73ee94"
    );
    assert_eq!(
        encrypted(Slot::Mic, b"opus"),
        "a10202057324420d69390102b2037277e32697d33eb06a18"
    );
    assert_eq!(
        encrypted(Slot::Camera, b"\x31vp8"),
        "319002051bd26d15fb1f34821741854994eb5955abd040"
    );
}
