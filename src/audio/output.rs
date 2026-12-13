//! Sortie audio du lecteur intégré (cpal / WASAPI partagé). L'horloge maîtresse
//! de lecture est le nombre de trames effectivement consommées par le callback.
//! Le PCM est copié vers le moteur haptique *avant* volume et sourdine du lecteur.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use crossbeam_channel::{bounded, Sender};

use super::engine::{AtomicF32, HapticShared};
use super::AudioChunk;
use crate::config::AudioSource;

pub struct PlaybackShared {
    /// PCM stéréo entrelacé f32 en attente de lecture.
    pub queue: Mutex<VecDeque<f32>>,
    /// Trames lues depuis la dernière remise à zéro (début de pipeline).
    pub played_frames: AtomicU64,
    pub paused: AtomicBool,
    pub volume: AtomicF32,
    pub muted: AtomicBool,
}

impl PlaybackShared {
    pub fn reset(&self) {
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
        self.played_frames.store(0, Ordering::SeqCst);
    }

    pub fn queued_frames(&self) -> usize {
        self.queue.lock().map(|q| q.len() / 2).unwrap_or(0)
    }
}

pub struct AudioOutput {
    pub shared: Arc<PlaybackShared>,
    pub sample_rate: u32,
    pub device_name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AudioOutput {
    pub fn start(haptic_tx: Sender<AudioChunk>, haptic: Arc<HapticShared>) -> Result<Self, String> {
        let shared = Arc::new(PlaybackShared {
            queue: Mutex::new(VecDeque::with_capacity(48_000 * 2)),
            played_frames: AtomicU64::new(0),
            paused: AtomicBool::new(true),
            volume: AtomicF32::new(0.8_f32),
            muted: AtomicBool::new(false),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = bounded::<Result<(u32, String), String>>(1);

        // Le flux cpal n'est pas `Send` : il vit et meurt dans ce thread dédié.
        let thread = {
            let shared = shared.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("player-audio-out".into())
                .spawn(move || {
                    let host = cpal::default_host();
                    let Some(device) = host.default_output_device() else {
                        let _ = ready_tx.send(Err("aucun périphérique de sortie audio".to_owned()));
                        return;
                    };
                    let name = device.name().unwrap_or_else(|_| "Sortie par défaut".to_owned());
                    let supported = match device.default_output_config() {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("configuration audio indisponible : {e}")));
                            return;
                        }
                    };
                    let rate = supported.sample_rate().0;
                    let config: cpal::StreamConfig = supported.config();
                    let fmt = supported.sample_format();
                    let built = match fmt {
                        cpal::SampleFormat::F32 => build::<f32>(&device, &config, shared, haptic_tx, haptic, rate),
                        cpal::SampleFormat::I16 => build::<i16>(&device, &config, shared, haptic_tx, haptic, rate),
                        cpal::SampleFormat::U16 => build::<u16>(&device, &config, shared, haptic_tx, haptic, rate),
                        cpal::SampleFormat::I32 => build::<i32>(&device, &config, shared, haptic_tx, haptic, rate),
                        other => Err(format!("format d'échantillon non pris en charge : {other:?}")),
                    };
                    let stream = match built {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    if let Err(e) = stream.play() {
                        let _ = ready_tx.send(Err(format!("démarrage du flux audio impossible : {e}")));
                        return;
                    }
                    let _ = ready_tx.send(Ok((rate, name)));
                    while !stop.load(Ordering::SeqCst) {
                        std::thread::park_timeout(Duration::from_millis(100));
                    }
                    drop(stream);
                })
                .map_err(|e| e.to_string())?
        };

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok((sample_rate, device_name))) => {
                Ok(Self { shared, sample_rate, device_name, stop, thread: Some(thread) })
            }
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("délai dépassé à l'ouverture de la sortie audio".to_owned())
            }
        }
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: Arc<PlaybackShared>,
    haptic_tx: Sender<AudioChunk>,
    haptic: Arc<HapticShared>,
    rate: u32,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let mut tap: Vec<f32> = Vec::with_capacity(8192);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels.max(1);
                let paused = shared.paused.load(Ordering::Relaxed);
                let gain = if shared.muted.load(Ordering::Relaxed) { 0.0_f32 } else { shared.volume.load() };
                let forward = haptic.forward_player.load(Ordering::Relaxed);
                let mut consumed: u64 = 0;
                {
                    let mut q = match shared.queue.lock() {
                        Ok(q) => q,
                        Err(p) => p.into_inner(),
                    };
                    for f in 0..frames {
                        let (l, r) = if !paused && q.len() >= 2 {
                            consumed += 1;
                            (q.pop_front().unwrap_or(0.0_f32), q.pop_front().unwrap_or(0.0_f32))
                        } else {
                            (0.0_f32, 0.0_f32)
                        };
                        if forward && !paused {
                            tap.push(l);
                            tap.push(r);
                        }
                        let frame = &mut data[f * channels..(f + 1) * channels];
                        if channels == 1 {
                            frame[0] = <T as Sample>::from_sample(0.5_f32 * (l + r) * gain);
                        } else {
                            for (c, s) in frame.iter_mut().enumerate() {
                                let v = match c {
                                    0 => l,
                                    1 => r,
                                    _ => 0.0_f32,
                                };
                                *s = <T as Sample>::from_sample(v * gain);
                            }
                        }
                    }
                }
                shared.played_frames.fetch_add(consumed, Ordering::Relaxed);
                if !tap.is_empty() && consumed > 0 {
                    let chunk = AudioChunk {
                        samples: std::mem::replace(&mut tap, Vec::with_capacity(8192)),
                        channels: 2,
                        sample_rate: rate,
                        source: AudioSource::Player,
                    };
                    let _ = haptic_tx.try_send(chunk);
                } else {
                    tap.clear();
                }
            },
            |err| eprintln!("Erreur du flux audio : {err}"),
            None,
        )
        .map_err(|e| format!("création du flux audio impossible : {e}"))
}
