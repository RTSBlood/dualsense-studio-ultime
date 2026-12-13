//! Haptique HD en USB : la DualSense expose un périphérique audio à 4 voies dont
//! les voies 3 et 4 pilotent les actionneurs gauche et droit. On y écrit le signal
//! haptique ; les voies 1 et 2 (haut-parleur/casque) reçoivent le son si demandé.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use crossbeam_channel::bounded;

type Queue = Arc<Mutex<VecDeque<[f32; 2]>>>;

pub struct UsbHaptics {
    pub queue: Queue,
    pub speaker_queue: Queue,
    pub sample_rate: u32,
    pub device_name: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn is_dualsense(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("dualsense") || n.contains("wireless controller")
}

impl UsbHaptics {
    pub fn start() -> Result<Self, String> {
        let queue: Queue = Arc::new(Mutex::new(VecDeque::with_capacity(8192)));
        let speaker_queue: Queue = Arc::new(Mutex::new(VecDeque::with_capacity(8192)));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = bounded::<Result<(u32, String), String>>(1);
        let thread = {
            let queue = queue.clone();
            let speaker = speaker_queue.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("usb-haptics-out".into())
                .spawn(move || {
                    let host = cpal::default_host();
                    let devices = match host.output_devices() {
                        Ok(d) => d,
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("énumération audio impossible : {e}")));
                            return;
                        }
                    };
                    let Some(device) = devices.into_iter().find(|d| d.name().map(|n| is_dualsense(&n)).unwrap_or(false))
                    else {
                        let _ = ready_tx.send(Err(
                            "périphérique audio de la DualSense introuvable (sortie « Wireless Controller »)".to_owned(),
                        ));
                        return;
                    };
                    let name = device.name().unwrap_or_default();
                    let ranges: Vec<cpal::SupportedStreamConfigRange> = match device.supported_output_configs() {
                        Ok(r) => r.collect(),
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!("configurations audio indisponibles : {e}")));
                            return;
                        }
                    };
                    let Some(range) = ranges
                        .iter()
                        .filter(|r| r.channels() >= 4)
                        .max_by_key(|r| (r.sample_format() == cpal::SampleFormat::F32, r.channels() == 4))
                        .cloned()
                    else {
                        let _ = ready_tx.send(Err(format!(
                            "« {name} » n'expose que {} voies : réglez-le en 4 voies (Quadriphonie) dans les paramètres Son de Windows",
                            ranges.iter().map(|r| r.channels()).max().unwrap_or(0)
                        )));
                        return;
                    };
                    let rate = if range.min_sample_rate().0 <= 48_000 && range.max_sample_rate().0 >= 48_000 {
                        48_000
                    } else {
                        range.max_sample_rate().0
                    };
                    let supported = range.with_sample_rate(cpal::SampleRate(rate));
                    let fmt = supported.sample_format();
                    let config: cpal::StreamConfig = supported.config();
                    let built = match fmt {
                        cpal::SampleFormat::F32 => build::<f32>(&device, &config, queue, speaker),
                        cpal::SampleFormat::I16 => build::<i16>(&device, &config, queue, speaker),
                        cpal::SampleFormat::U16 => build::<u16>(&device, &config, queue, speaker),
                        cpal::SampleFormat::I32 => build::<i32>(&device, &config, queue, speaker),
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
                        let _ = ready_tx.send(Err(format!("démarrage du flux haptique impossible : {e}")));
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
            Ok(Ok((sample_rate, device_name))) => Ok(Self { queue, speaker_queue, sample_rate, device_name, stop, thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("délai dépassé à l'ouverture de la sortie haptique USB".to_owned())
            }
        }
    }

    /// Ajoute des échantillons haptiques ; limite la latence à ~60 ms.
    pub fn push(&self, samples: &[[f32; 2]]) {
        Self::push_to(&self.queue, samples, self.sample_rate);
    }

    /// Ajoute des échantillons pour le haut-parleur / casque de la manette.
    pub fn push_speaker(&self, samples: &[[f32; 2]]) {
        Self::push_to(&self.speaker_queue, samples, self.sample_rate);
    }

    fn push_to(queue: &Queue, samples: &[[f32; 2]], sample_rate: u32) {
        if let Ok(mut q) = queue.lock() {
            q.extend(samples.iter().copied());
            let max = (sample_rate as usize * 60) / 1000;
            if q.len() > max {
                let excess = q.len() - max / 2;
                q.drain(..excess);
            }
        }
    }
}

impl Drop for UsbHaptics {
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
    queue: Queue,
    speaker: Queue,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _info: &cpal::OutputCallbackInfo| {
                let mut q = match queue.lock() {
                    Ok(q) => q,
                    Err(p) => p.into_inner(),
                };
                let mut sp = match speaker.lock() {
                    Ok(q) => q,
                    Err(p) => p.into_inner(),
                };
                for frame in data.chunks_exact_mut(channels.max(1)) {
                    let [l, r] = q.pop_front().unwrap_or([0.0_f32, 0.0_f32]);
                    let [sl, sr] = sp.pop_front().unwrap_or([0.0_f32, 0.0_f32]);
                    for (c, s) in frame.iter_mut().enumerate() {
                        let v = match c {
                            0 => sl,
                            1 => sr,
                            2 => l,
                            3 => r,
                            _ => 0.0_f32,
                        };
                        *s = <T as Sample>::from_sample(v);
                    }
                }
            },
            |err| eprintln!("Erreur du flux haptique USB : {err}"),
            None,
        )
        .map_err(|e| format!("création du flux haptique USB impossible : {e}"))
}
