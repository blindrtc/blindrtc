// The JSON of crates/blindrtc-wasm/src/json.rs.

export type Mode = "p2p" | "sfu";
export type Slot = "camera" | "screen" | "mic" | "screen_audio";

export interface Slots {
  camera: boolean;
  screen: boolean;
  mic: boolean;
  screen_audio: boolean;
}

export interface Member {
  leaf: number;
  name: string;
  fingerprint: string;
  admin: boolean;
}

export type RoomEvent =
  | { type: "knock"; applicant: string; name: string; fingerprint: string }
  /** The applicant no longer waits: it was let in, went away or knocked anew. */
  | { type: "knock_gone"; applicant: string }
  | { type: "epoch"; number: number; leaf: number; safety_code: string; members: Member[] }
  | { type: "chat"; leaf: number; id: string; text: string }
  /** What a member sent with `Room.sendApp`. */
  | { type: "app"; leaf: number; app_type: string; data: Uint8Array }
  | { type: "server_error"; code: string }
  | { type: "ended"; reason: "left" | "removed" | "replaced" | "no_answer" | "unsupported" | "full" | "denied" };

export type Signal = { offer: string } | { answer: string } | { ice: RTCIceCandidateInit[] };

export interface RemoteTrack {
  mid: string;
  leaf: number;
  slot: Slot;
}

export type MediaCommand =
  | { type: "keys"; epoch: number; base_key: string; leaf: number }
  | { type: "open"; leaf: number; offer: boolean }
  | { type: "close"; leaf: number }
  | { type: "signal"; from: number; signal: Signal }
  | { type: "slots"; leaf: number; slots: Slots }
  | { type: "left"; leaf: number }
  | { type: "tracks"; tracks: RemoteTrack[] }
  | { type: "sfu_open" }
  | { type: "sfu_answer"; sdp: string }
  | { type: "sfu_renegotiate"; video: number; audio: number };

export type Input =
  | { type: "admit"; applicant: string }
  | { type: "remove"; leaf: number }
  | { type: "set_admin"; leaf: number; admin: boolean }
  | { type: "chat"; text: string }
  | { type: "app"; app_type: string; data: string }
  | { type: "leave" }
  | { type: "reconnected" }
  | { type: "tick" }
  | { type: "slots"; slots: Slots }
  | { type: "signal"; to: number; signal: Signal }
  | { type: "sfu_offer"; sdp: string };

export type Output =
  /** The bytes are in `next_message`, one for each `send`, in the same order. */
  | { type: "send" }
  | { type: "ice_servers"; servers: RTCIceServer[] }
  | { type: "close" }
  | { type: "save"; saved: string }
  | { type: "forget" }
  | { type: "reconnect" }
  | { type: "event"; event: JsonEvent }
  | { type: "media"; command: MediaCommand };

/** As the core gives it, with bytes in base64url. */
export type JsonEvent =
  | Exclude<RoomEvent, { type: "app" }>
  | { type: "app"; leaf: number; app_type: string; data: string };
