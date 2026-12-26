//! The room's inputs and outputs as JSON objects with a field `type`. Bytes
//! are base64url without padding, as everywhere in SPEC.md; fingerprints are
//! shown as SPEC.md §2.4 shows them.

use blindrtc_core::media::session::{Command, Signal};
use blindrtc_core::room::{End, Event, Input, Output};
use blindrtc_core::wire::encode;
use blindrtc_core::wire::{ErrorCode, IceCandidate, IceServer, Slot, Slots};
use blindrtc_core::{base64url, from_base64url, show_fingerprint};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum JsInput {
    Admit { applicant: String },
    Remove { leaf: u32 },
    SetAdmin { leaf: u32, admin: bool },
    Chat { text: String },
    Leave,
    Reconnected,
    Tick,
    App { app_type: String, data: String },
    Slots { slots: JsSlots },
    Signal { to: u32, signal: JsSignal },
    SfuOffer { sdp: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum JsSignal {
    Offer(String),
    Answer(String),
    Ice(Vec<JsCandidate>),
}

#[derive(Deserialize)]
struct JsSlots {
    camera: bool,
    screen: bool,
    mic: bool,
    screen_audio: bool,
}

/// `RTCIceCandidateInit`
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JsCandidate {
    candidate: String,
    sdp_mid: Option<String>,
    #[serde(rename = "sdpMLineIndex")]
    sdp_m_line_index: Option<u16>,
    username_fragment: Option<String>,
}

impl From<JsCandidate> for IceCandidate {
    fn from(candidate: JsCandidate) -> Self {
        Self {
            candidate: candidate.candidate,
            mid: candidate.sdp_mid,
            line: candidate.sdp_m_line_index,
            ufrag: candidate.username_fragment,
        }
    }
}

pub fn input(text: &str) -> Result<Input, String> {
    let input: JsInput = serde_json::from_str(text).map_err(|error| error.to_string())?;
    Ok(match input {
        JsInput::Admit { applicant } => {
            Input::Admit(from_base64url(&applicant).ok_or("the applicant is not base64url")?)
        }
        JsInput::Remove { leaf } => Input::Remove(leaf),
        JsInput::SetAdmin { leaf, admin } => Input::SetAdmin { leaf, admin },
        JsInput::Chat { text } => Input::Chat(text),
        JsInput::Leave => Input::Leave,
        JsInput::Reconnected => Input::Reconnected,
        JsInput::Tick => Input::Tick,
        JsInput::App { app_type, data } => Input::App {
            kind: app_type,
            data: from_base64url(&data).ok_or("the data is not base64url")?,
        },
        JsInput::Slots { slots } => Input::Slots(Slots {
            camera: slots.camera,
            screen: slots.screen,
            mic: slots.mic,
            screen_audio: slots.screen_audio,
        }),
        JsInput::Signal { to, signal } => Input::Signal {
            to,
            signal: match signal {
                JsSignal::Offer(sdp) => Signal::Offer(sdp),
                JsSignal::Answer(sdp) => Signal::Answer(sdp),
                JsSignal::Ice(candidates) => {
                    Signal::Ice(candidates.into_iter().map(Into::into).collect())
                }
            },
        },
        JsInput::SfuOffer { sdp } => Input::SfuOffer(sdp),
    })
}

/// The outputs, and the bytes of each `send` among them, in the same order.
pub fn outputs(outputs: Vec<Output>, messages: &mut VecDeque<Vec<u8>>) -> String {
    let list: Vec<Value> = outputs
        .into_iter()
        .filter_map(|output| self::output(output, messages))
        .collect();
    Value::Array(list).to_string()
}

fn output(output: Output, messages: &mut VecDeque<Vec<u8>>) -> Option<Value> {
    Some(match output {
        Output::Send(message) => {
            messages.push_back(encode(&message));
            json!({"type": "send"})
        }
        Output::IceServers(servers) => json!({
            "type": "ice_servers",
            "servers": servers.iter().map(ice_server).collect::<Vec<_>>(),
        }),
        Output::Close => json!({"type": "close"}),
        Output::Save(saved) => json!({"type": "save", "saved": saved}),
        Output::Forget => json!({"type": "forget"}),
        Output::Reconnect => json!({"type": "reconnect"}),
        Output::Event(event) => json!({"type": "event", "event": self::event(event)}),
        Output::Media(command) => json!({"type": "media", "command": self::command(command)?}),
    })
}

/// `RTCIceServer`
fn ice_server(server: &IceServer) -> Value {
    let mut json = json!({"urls": server.urls});
    if !server.username.is_empty() {
        json["username"] = server.username.as_str().into();
        json["credential"] = server.credential.as_str().into();
    }
    json
}

fn event(event: Event) -> Value {
    match event {
        Event::Knock {
            applicant,
            name,
            fingerprint,
        } => json!({
            "type": "knock",
            "applicant": base64url(&applicant),
            "name": name,
            "fingerprint": show_fingerprint(&fingerprint),
        }),
        Event::KnockGone { applicant } => {
            json!({"type": "knock_gone", "applicant": base64url(&applicant)})
        }
        Event::Epoch(epoch) => json!({
            "type": "epoch",
            "number": epoch.number,
            "leaf": epoch.leaf,
            "safety_code": epoch.safety_code,
            "members": epoch.members.iter().map(|member| json!({
                "leaf": member.leaf,
                "name": member.name,
                "fingerprint": show_fingerprint(&member.fingerprint),
                "admin": member.admin,
            })).collect::<Vec<_>>(),
        }),
        Event::Chat { leaf, id, text } => {
            json!({"type": "chat", "leaf": leaf, "id": base64url(&id), "text": text})
        }
        Event::App { leaf, kind, data } => {
            json!({"type": "app", "leaf": leaf, "app_type": kind, "data": base64url(&data)})
        }
        Event::ServerError(code) => json!({
            "type": "server_error",
            "code": match code {
                ErrorCode::Unsupported => "unsupported",
                ErrorCode::Exists => "exists",
                ErrorCode::NoRoom => "no_room",
                ErrorCode::Mismatch => "mismatch",
                ErrorCode::Full => "full",
                ErrorCode::Order => "order",
                ErrorCode::Denied => "denied",
            },
        }),
        Event::Ended(end) => json!({
            "type": "ended",
            "reason": match end {
                End::Left => "left",
                End::Removed => "removed",
                End::Replaced => "replaced",
                End::NoAnswer => "no_answer",
                End::Unsupported => "unsupported",
                End::Full => "full",
                End::Denied => "denied",
            },
        }),
    }
}

/// `send` never leaves the room: it goes out inside MLS.
fn command(command: Command) -> Option<Value> {
    Some(match command {
        Command::Send(_) | Command::Greet { .. } => return None,
        Command::Keys {
            epoch,
            base_key,
            leaf,
        } => {
            json!({"type": "keys", "epoch": epoch, "base_key": base64url(&base_key), "leaf": leaf})
        }
        Command::Open { leaf, offer } => json!({"type": "open", "leaf": leaf, "offer": offer}),
        Command::Close { leaf } => json!({"type": "close", "leaf": leaf}),
        Command::Signal { from, signal } => json!({
            "type": "signal",
            "from": from,
            "signal": match signal {
                Signal::Offer(sdp) => json!({"offer": sdp}),
                Signal::Answer(sdp) => json!({"answer": sdp}),
                Signal::Ice(candidates) => json!({
                    "ice": candidates.iter().map(|candidate| json!({
                        "candidate": candidate.candidate,
                        "sdpMid": candidate.mid,
                        "sdpMLineIndex": candidate.line,
                        "usernameFragment": candidate.ufrag,
                    })).collect::<Vec<_>>(),
                }),
            },
        }),
        Command::Slots { leaf, slots } => json!({
            "type": "slots",
            "leaf": leaf,
            "slots": {
                "camera": slots.camera,
                "screen": slots.screen,
                "mic": slots.mic,
                "screen_audio": slots.screen_audio,
            },
        }),
        Command::Left { leaf } => json!({"type": "left", "leaf": leaf}),
        Command::Tracks(tracks) => json!({
            "type": "tracks",
            "tracks": tracks.iter().map(|track| json!({
                "mid": track.mid,
                "leaf": track.leaf,
                "slot": match track.slot {
                    Slot::Camera => "camera",
                    Slot::Screen => "screen",
                    Slot::Mic => "mic",
                    Slot::ScreenAudio => "screen_audio",
                },
            })).collect::<Vec<_>>(),
        }),
        Command::OpenSfu => json!({"type": "sfu_open"}),
        Command::SfuAnswer { sdp } => json!({"type": "sfu_answer", "sdp": sdp}),
        Command::SfuRenegotiate { video, audio } => {
            json!({"type": "sfu_renegotiate", "video": video, "audio": audio})
        }
    })
}
