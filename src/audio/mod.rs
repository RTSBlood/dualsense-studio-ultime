pub mod bt_speaker;
pub mod dsp;
pub mod engine;
pub mod haptic_pcm;
pub mod loopback;
pub mod output;
pub mod usb_haptics;

use crate::config::AudioSource;

/// Bloc PCM entrelacé (f32) transmis au moteur haptique.
pub struct AudioChunk {
    pub samples: Vec<f32>,
    pub channels: u16,
    pub sample_rate: u32,
    pub source: AudioSource,
}
