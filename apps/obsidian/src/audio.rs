//! Sound output: a small software mixer on the default output device.
//!
//! Plays decoded clips (see `obsidian_assets::sound`) with volume and pitch;
//! pitch is applied by resampling with linear interpolation. Not done yet:
//! positional audio (sounds play centred at their event volume), music,
//! ambience, and Bedrock's per-category volume settings.

use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use obsidian_assets::sound::Clip;

struct Voice {
    clip: Clip,
    /// Position in source frames.
    pos: f64,
    /// Source frames per output frame.
    step: f64,
    volume: f32,
}

pub struct Audio {
    voices: Arc<Mutex<Vec<Voice>>>,
    rate: u32,
    _stream: cpal::Stream,
}

impl Audio {
    pub fn open() -> Result<Self> {
        let host = cpal::default_host();
        let device = host.default_output_device().context("no audio output device")?;
        let config = device.default_output_config().context("audio output config")?;
        let channels = usize::from(config.channels());
        let rate = config.sample_rate();
        let voices: Arc<Mutex<Vec<Voice>>> = Arc::default();
        let mix = voices.clone();
        let stream = device
            .build_output_stream(
                config.into(),
                move |out: &mut [f32], _| {
                    out.fill(0.0);
                    let mut voices = mix.lock().unwrap();
                    for v in voices.iter_mut() {
                        let ch = usize::from(v.clip.channels.max(1));
                        let frames = v.clip.samples.len() / ch;
                        for frame in out.chunks_mut(channels) {
                            let i = v.pos as usize;
                            if i + 1 >= frames {
                                v.pos = frames as f64;
                                break;
                            }
                            let t = (v.pos - i as f64) as f32;
                            for (c, o) in frame.iter_mut().enumerate() {
                                let sc = c.min(ch - 1);
                                let a = f32::from(v.clip.samples[i * ch + sc]);
                                let b = f32::from(v.clip.samples[(i + 1) * ch + sc]);
                                *o += (a + (b - a) * t) / 32768.0 * v.volume;
                            }
                            v.pos += v.step;
                        }
                    }
                    voices.retain(|v| (v.pos as usize) + 1 < v.clip.samples.len() / usize::from(v.clip.channels.max(1)));
                    for s in out.iter_mut() {
                        *s = s.clamp(-1.0, 1.0);
                    }
                },
                |e| tracing::warn!("audio stream error: {e}"),
                None,
            )
            .context("open audio stream")?;
        stream.play().context("start audio stream")?;
        tracing::info!(rate, channels, "audio output open");
        Ok(Self { voices, rate, _stream: stream })
    }

    pub fn play(&self, clip: Clip, volume: f32, pitch: f32) {
        let step = f64::from(clip.rate) / f64::from(self.rate) * f64::from(pitch.max(0.05));
        let mut v = self.voices.lock().unwrap();
        if v.len() < 32 {
            v.push(Voice { clip, pos: 0.0, step, volume: volume.clamp(0.0, 2.0) });
        }
    }
}
