//! Sounds: Bedrock's sound tables and its FMOD sample banks.
//!
//! * `blocks.json` gives each block a sound group (`"sound": "stone"`).
//! * `sounds.json` (`block_sounds`) maps group + event (`break`, `place`,
//!   `hit`, ...) to a sound event name with volume and pitch (`dig.stone`).
//! * `sounds/sound_definitions.json` maps an event name to its variants
//!   (`sounds/dig/stone1` ...).
//! * Each variant is an FSB5 bank (`.fsb`). The vanilla pack's banks hold
//!   FADPCM, FMOD's 4-bit ADPCM, decoded here. Banks in other codecs (Vorbis,
//!   PCM) and the `.ogg` files some packs ship are not decoded yet; such
//!   sounds are reported missing instead of playing anything else.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::PackStack;

/// Decoded mono or interleaved 16-bit audio.
#[derive(Clone, Debug)]
pub struct Clip {
    pub rate: u32,
    pub channels: u16,
    pub samples: Arc<[i16]>,
}

#[derive(Debug, thiserror::Error)]
pub enum FsbError {
    #[error("not an FSB5 bank")]
    NotFsb5,
    #[error("FSB5 bank truncated")]
    Truncated,
    #[error("FSB5 codec {0} is not decoded yet")]
    Codec(u32),
}

fn u32le(d: &[u8], at: usize) -> Result<u32, FsbError> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or(FsbError::Truncated)
}

/// FSB5 codec number for FMOD ADPCM.
const MODE_FADPCM: u32 = 16;
const MODE_PCM16: u32 = 2;

/// Decodes the first sample of an FSB5 bank.
pub fn decode_fsb5(d: &[u8]) -> Result<Clip, FsbError> {
    if d.get(..4) != Some(b"FSB5") {
        return Err(FsbError::NotFsb5);
    }
    let version = u32le(d, 4)?;
    let count = u32le(d, 8)?;
    let headers = u32le(d, 12)? as usize;
    let names = u32le(d, 16)? as usize;
    let data_size = u32le(d, 20)? as usize;
    let mode = u32le(d, 24)?;
    let header_len = if version == 0 { 0x40 } else { 0x3c };
    if count == 0 {
        return Err(FsbError::Truncated);
    }
    let mut at = header_len;
    let bits = d.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).ok_or(FsbError::Truncated)?;
    at += 8;
    let mut rate = match (bits >> 1) & 0xf {
        1 => 8000,
        2 => 11000,
        3 => 11025,
        4 => 16000,
        5 => 22050,
        6 => 24000,
        7 => 32000,
        8 => 44100,
        9 => 48000,
        10 => 96000,
        _ => 44100,
    };
    let channels: u16 = if (bits >> 5) & 1 == 1 { 2 } else { 1 };
    let offset = ((bits >> 6) & 0x0fff_ffff) as usize * 16;
    let frames = (bits >> 34) as usize;
    // Extra chunks: bit 0 = another follows, bits 1..25 size, 25.. type.
    let mut more = bits & 1 == 1;
    while more {
        let c = u32le(d, at)?;
        more = c & 1 == 1;
        let size = ((c >> 1) & 0x00ff_ffff) as usize;
        let kind = c >> 25;
        if kind == 2 {
            rate = u32le(d, at + 4)?;
        }
        at += 4 + size;
    }
    // Data of the first sample runs to the next sample's offset or the end.
    let next = if count > 1 {
        let b = d.get(header_len + 8..).ok_or(FsbError::Truncated)?;
        // The next header follows this one's chunks; offsets are relative.
        let nb = u64::from_le_bytes(b.get(at - header_len - 8..at - header_len).ok_or(FsbError::Truncated)?.try_into().unwrap());
        ((nb >> 6) & 0x0fff_ffff) as usize * 16
    } else {
        data_size
    };
    let base = header_len + headers + names;
    let data = d.get(base + offset..base + next.max(offset).min(data_size)).ok_or(FsbError::Truncated)?;
    let samples: Vec<i16> = match mode {
        MODE_FADPCM => decode_fadpcm(data, channels as usize, frames),
        MODE_PCM16 => data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).take(frames * channels as usize).collect(),
        m => return Err(FsbError::Codec(m)),
    };
    Ok(Clip { rate, channels, samples: samples.into() })
}

const FADPCM_COEFS: [[i32; 2]; 8] = [[0, 0], [60, 0], [122, 60], [115, 52], [98, 55], [0, 0], [0, 0], [0, 0]];
const FADPCM_FRAME: usize = 0x8c;

/// FMOD ADPCM: 0x8c-byte frames of 256 samples per channel. Each frame has
/// 8 predictor indices and 8 shifts (a nibble per 32-sample group), two
/// history samples, then 0x80 bytes of 4-bit residuals. Stereo interleaves
/// whole frames.
pub fn decode_fadpcm(data: &[u8], channels: usize, frames: usize) -> Vec<i16> {
    let channels = channels.max(1);
    let mut out = vec![0i16; frames * channels];
    let blocks = data.len() / (FADPCM_FRAME * channels);
    for block in 0..blocks {
        for ch in 0..channels {
            let f = &data[(block * channels + ch) * FADPCM_FRAME..][..FADPCM_FRAME];
            let coefs = u32::from_le_bytes(f[0..4].try_into().unwrap());
            let shifts = u32::from_le_bytes(f[4..8].try_into().unwrap());
            let mut hist1 = i32::from(i16::from_le_bytes([f[8], f[9]]));
            let mut hist2 = i32::from(i16::from_le_bytes([f[10], f[11]]));
            for group in 0..8 {
                let index = ((coefs >> (group * 4)) & 0x7) as usize;
                let shift = 22 - ((shifts >> (group * 4)) & 0xf) as i32;
                let [c1, c2] = FADPCM_COEFS[index];
                for word in 0..4 {
                    let at = 12 + group * 16 + word * 4;
                    let nibbles = u32::from_le_bytes(f[at..at + 4].try_into().unwrap());
                    for k in 0..8 {
                        let n = ((nibbles >> (k * 4)) & 0xf) as i32;
                        let mut s = (n << 28) >> shift;
                        s = (s - hist2 * c2 + hist1 * c1) >> 6;
                        let s = s.clamp(-32768, 32767);
                        let i = block * 256 + group * 32 + word * 8 + k;
                        if i < frames {
                            out[i * channels + ch] = s as i16;
                        }
                        hist2 = hist1;
                        hist1 = s;
                    }
                }
            }
        }
    }
    out
}

/// One playable event: variants plus volume and pitch range.
#[derive(Clone, Debug)]
pub struct SoundEvent {
    pub variants: Vec<String>,
    pub volume: f32,
    pub pitch: (f32, f32),
}

/// Block sound events from the pack stack, with decoded clips cached.
pub struct SoundTable {
    stack: Option<PackStack>,
    block_group: HashMap<String, String>,
    block_sounds: serde_json::Map<String, Value>,
    definitions: serde_json::Map<String, Value>,
    clips: Mutex<HashMap<String, Option<Clip>>>,
}

fn deep_merge(into: &mut serde_json::Map<String, Value>, from: &serde_json::Map<String, Value>) {
    for (k, v) in from {
        match (into.get_mut(k), v) {
            (Some(Value::Object(a)), Value::Object(b)) => deep_merge(a, b),
            _ => {
                into.insert(k.clone(), v.clone());
            }
        }
    }
}

fn pitch_of(v: Option<&Value>) -> (f32, f32) {
    match v {
        Some(Value::Number(n)) => {
            let p = n.as_f64().unwrap_or(1.0) as f32;
            (p, p)
        }
        Some(Value::Array(a)) if a.len() == 2 => (a[0].as_f64().unwrap_or(1.0) as f32, a[1].as_f64().unwrap_or(1.0) as f32),
        _ => (1.0, 1.0),
    }
}

impl SoundTable {
    pub fn empty() -> Self {
        Self { stack: None, block_group: HashMap::new(), block_sounds: Default::default(), definitions: Default::default(), clips: Mutex::new(HashMap::new()) }
    }

    pub fn from_stack(stack: PackStack) -> crate::Result<Self> {
        let blocks = stack.merged_entries("blocks.json", None)?;
        let block_group = blocks.iter().filter_map(|(k, v)| Some((k.clone(), v.get("sound")?.as_str()?.to_string()))).collect();
        // Delta packs patch single events (`stone.events.place` only), so
        // merge recursively.
        let mut block_sounds = serde_json::Map::new();
        for layer in stack.json_layers("sounds.json")? {
            if let Some(Value::Object(o)) = layer.get("block_sounds") {
                deep_merge(&mut block_sounds, o);
            }
        }
        let definitions = stack.merged_object("sounds/sound_definitions.json", Some("sound_definitions"))?;
        tracing::info!(groups = block_sounds.len(), definitions = definitions.len(), "loaded sound tables");
        Ok(Self { stack: Some(stack), block_group, block_sounds, definitions, clips: Mutex::new(HashMap::new()) })
    }

    /// The event a block plays (`break`, `place`, `hit`, ...).
    pub fn block_event(&self, block: &str, event: &str) -> Option<SoundEvent> {
        let short = block.trim_start_matches("minecraft:");
        let group = self.block_group.get(short).map_or("stone", String::as_str);
        let g = self.block_sounds.get(group)?;
        let e = g.get("events")?.get(event)?;
        let name = e.get("sound")?.as_str().filter(|s| !s.is_empty())?;
        let base_volume = g.get("volume").and_then(Value::as_f64).unwrap_or(1.0) as f32;
        let volume = e.get("volume").and_then(Value::as_f64).unwrap_or(1.0) as f32 * base_volume;
        let pitch = if e.get("pitch").is_some() { pitch_of(e.get("pitch")) } else { pitch_of(g.get("pitch")) };
        let def = self.definitions.get(name)?;
        let variants = def
            .get("sounds")?
            .as_array()?
            .iter()
            .filter_map(|s| match s {
                Value::String(p) => Some(p.clone()),
                Value::Object(o) => o.get("name")?.as_str().map(str::to_string),
                _ => None,
            })
            .collect::<Vec<_>>();
        (!variants.is_empty()).then_some(SoundEvent { variants, volume, pitch })
    }

    /// Decoded audio for a variant path (`sounds/dig/stone1`), cached.
    pub fn clip(&self, path: &str) -> Option<Clip> {
        if let Some(c) = self.clips.lock().unwrap().get(path) {
            return c.clone();
        }
        let stack = self.stack.as_ref()?;
        let clip = match stack.read(&format!("{path}.fsb")) {
            Ok(Some(bytes)) => match decode_fsb5(&bytes) {
                Ok(c) => Some(c),
                Err(e) => {
                    tracing::warn!(path, "sound not decoded: {e}");
                    None
                }
            },
            _ => {
                tracing::warn!(path, "sound file missing or not FSB (.ogg is not decoded yet)");
                None
            }
        };
        self.clips.lock().unwrap().insert(path.to_string(), clip.clone());
        clip
    }
}

/// Frames whose stored history is close to the previous frame's last two
/// decoded samples. The encoder seeds each frame with its *input* samples,
/// so a correct decoder lands within quantisation error of them, while a
/// wrong one is off by thousands.
pub fn fadpcm_consistency(data: &[u8], frames: usize) -> (usize, usize) {
    let out = decode_fadpcm(data, 1, frames);
    let blocks = (data.len() / FADPCM_FRAME).min(frames / 256);
    let mut ok = 0;
    for b in 1..blocks {
        let f = &data[b * FADPCM_FRAME..];
        let h1 = i16::from_le_bytes([f[8], f[9]]);
        let h2 = i16::from_le_bytes([f[10], f[11]]);
        // Quantisation step of the previous frame's last group: 2^shift.
        let prev = &data[(b - 1) * FADPCM_FRAME..];
        let shift = (u32::from_le_bytes(prev[4..8].try_into().unwrap()) >> 28) & 0xf;
        let tolerance = 256.max(16 << shift);
        let near = |a: i16, b: i16| (i32::from(a) - i32::from(b)).abs() <= tolerance;
        if near(out[b * 256 - 1], h1) && near(out[b * 256 - 2], h2) {
            ok += 1;
        }
    }
    (ok, blocks.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fadpcm_silence_stays_silent() {
        let mut frame = vec![0u8; FADPCM_FRAME];
        frame[0..4].copy_from_slice(&0x1111_1111u32.to_le_bytes());
        let out = decode_fadpcm(&frame, 1, 256);
        assert_eq!(out.len(), 256);
        assert!(out.iter().all(|&s| s == 0));
    }

    #[test]
    fn fadpcm_nibbles_are_signed_and_scaled() {
        // Predictor 0 (no history), shift nibble 0 -> scale 22: a nibble n
        // gives (n << 28 >> 22) >> 6 = n (sign-extended).
        let mut frame = vec![0u8; FADPCM_FRAME];
        frame[12] = 0x7f; // first two samples: 0xf (-1) then 0x7 (+7)
        let out = decode_fadpcm(&frame, 1, 2);
        assert_eq!(out, [-1, 7]);
    }
}
