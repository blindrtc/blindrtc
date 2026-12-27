//! The core for the browser. The SDK speaks JSON with a room, which keeps this
//! boundary small. What crosses the network is bytes, and so are frames.

mod json;

use blindrtc_core::link::{Link, LinkError, Mode};
use blindrtc_core::media::frames::Frames;
use blindrtc_core::room::{Input, Output, Room};
use blindrtc_core::wire::{Slot, decode};
use std::collections::VecDeque;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct WasmRoom {
    room: Room,
    first: Vec<Output>,
    messages: VecDeque<Vec<u8>>,
}

#[wasm_bindgen]
impl WasmRoom {
    /// `mode` is `"p2p"` or `"sfu"`.
    pub fn create(name: &str, mode: &str, password: &str) -> Result<WasmRoom, JsError> {
        let mode = match mode {
            "p2p" => Mode::P2P,
            "sfu" => Mode::SFU,
            _ => return Err(JsError::new("the mode is p2p or sfu")),
        };
        Ok(Self::from(Room::create(name, mode, password)))
    }

    /// `link` is the part of the room link after `#`.
    pub fn join(link: &str, name: &str) -> Result<WasmRoom, JsError> {
        match Link::parse(link) {
            Ok(link) => Ok(Self::from(Room::join(link, name))),
            Err(LinkError::Unsupported(version)) => Err(JsError::new(&format!(
                "the link is for version {version}, which this client does not support"
            ))),
            Err(LinkError::Invalid) => Err(JsError::new("the link is not valid")),
        }
    }

    /// What a `save` output held. Nothing if it cannot be read.
    pub fn restore(saved: &str) -> Option<WasmRoom> {
        Room::restore(saved).map(Self::from)
    }

    /// The outputs of creating, joining or restoring, as a JSON list.
    pub fn start(&mut self) -> String {
        let first = std::mem::take(&mut self.first);
        json::outputs(first, &mut self.messages)
    }

    /// An input as JSON; returns the outputs as a JSON list. `now` is in
    /// milliseconds from any fixed start.
    pub fn handle(&mut self, input: &str, now: f64) -> Result<String, JsError> {
        let input = json::input(input).map_err(|error| JsError::new(&error))?;
        if input.is_too_large() {
            return Err(JsError::new("the message is too large"));
        }
        let outputs = self.room.handle(input, now as u64);
        Ok(json::outputs(outputs, &mut self.messages))
    }

    /// A message from the server, as the WebSocket delivered it. One that
    /// cannot be read is ignored.
    pub fn server(&mut self, bytes: &[u8], now: f64) -> String {
        let outputs = match decode(bytes) {
            Some(message) => self.room.handle(Input::Server(message), now as u64),
            None => Vec::new(),
        };
        json::outputs(outputs, &mut self.messages)
    }

    /// What the next `send` output sends: take one for each, in order.
    pub fn next_message(&mut self) -> Option<Vec<u8>> {
        self.messages.pop_front()
    }

    /// When to send a `tick`, if ever.
    pub fn next_deadline(&self) -> Option<f64> {
        self.room.next_deadline().map(|deadline| deadline as f64)
    }

    /// The part of the room link after `#`.
    pub fn link(&self) -> String {
        self.room.link().token()
    }

    /// The room id of SPEC.md §4.1, as 32 hex digits.
    pub fn id(&self) -> String {
        let id = u128::from_be_bytes(self.room.link().room_id());
        format!("{id:032x}")
    }

    /// `"p2p"` or `"sfu"`, from the link.
    pub fn mode(&self) -> String {
        match self.room.link().mode {
            Mode::P2P => "p2p".to_owned(),
            Mode::SFU => "sfu".to_owned(),
        }
    }

    /// This member's fingerprint as SPEC.md §2.4 shows it.
    pub fn fingerprint(&self) -> String {
        blindrtc_core::show_fingerprint(&self.room.fingerprint())
    }
}

impl From<(Room, Vec<Output>)> for WasmRoom {
    fn from((room, first): (Room, Vec<Output>)) -> Self {
        Self {
            room,
            first,
            messages: VecDeque::new(),
        }
    }
}

/// The frame transforms' half of the media layer (SPEC.md §3.2, §3.3). Slots
/// are numbered as their SFrame context ids: camera 0, screen 1, mic 2,
/// screen audio 3.
#[wasm_bindgen]
#[derive(Default)]
pub struct WasmFrames {
    frames: Frames,
}

#[wasm_bindgen]
impl WasmFrames {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// The `keys` media command. False if this member cannot send.
    pub fn set_epoch(&mut self, epoch: f64, base_key: &[u8], leaf: u32) -> bool {
        let Ok(base_key) = base_key.try_into() else {
            return false;
        };
        self.frames.set_epoch(epoch as u64, base_key, leaf)
    }

    pub fn encrypt(&mut self, slot: u8, frame: &[u8]) -> Option<Vec<u8>> {
        self.frames.encrypt(slot_of(slot)?, frame)
    }

    /// Nothing if the frame is not from `leaf` on `slot`, or does not decrypt.
    pub fn decrypt(&mut self, leaf: u32, slot: u8, frame: &[u8]) -> Option<Vec<u8>> {
        self.frames.decrypt(leaf, slot_of(slot)?, frame)
    }
}

fn slot_of(index: u8) -> Option<Slot> {
    Slot::ALL.get(usize::from(index)).copied()
}
