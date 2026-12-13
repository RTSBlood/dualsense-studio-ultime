//! Capture WASAPI Loopback du périphérique de rendu par défaut.
//!
//! Le flux loopback est prélevé dans le moteur audio de Windows avant l'atténuation
//! du volume maître du point de terminaison : changer le volume système ne modifie
//! donc pas l'intensité des vibrations. En revanche, la sourdine système remplit le
//! tampon de zéros ; on la détecte via `IAudioEndpointVolume::GetMute`.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::Sender;

use super::engine::HapticShared;
use super::AudioChunk;

#[cfg(windows)]
pub fn spawn(tx: Sender<AudioChunk>, shared: Arc<HapticShared>, stop: Arc<AtomicBool>) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("wasapi-loopback".into())
        .spawn(move || imp::run(tx, shared, stop))
        .ok()
}

#[cfg(not(windows))]
pub fn spawn(_tx: Sender<AudioChunk>, shared: Arc<HapticShared>, _stop: Arc<AtomicBool>) -> Option<JoinHandle<()>> {
    if let Ok(mut s) = shared.loopback_status.lock() {
        *s = "La capture WASAPI Loopback n'est disponible que sous Windows.".to_owned();
    }
    None
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use crossbeam_channel::Sender;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_SHAREMODE_SHARED,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
    };

    use super::super::engine::HapticShared;
    use super::super::AudioChunk;
    use crate::config::AudioSource;

    const AUDCLNT_STREAMFLAGS_LOOPBACK: u32 = 0x0002_0000;
    const AUDCLNT_BUFFERFLAGS_SILENT: u32 = 0x0000_0002;
    /// Durée du tampon partagé : 100 ms (unités de 100 ns).
    const BUFFER_DURATION_HNS: i64 = 1_000_000;

    fn set_status(shared: &HapticShared, s: impl Into<String>) {
        if let Ok(mut st) = shared.loopback_status.lock() {
            *st = s.into();
        }
    }

    pub fn run(tx: Sender<AudioChunk>, shared: Arc<HapticShared>, stop: Arc<AtomicBool>) {
        // SAFETY: initialisation COM propre à ce thread, appariée à CoUninitialize.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        while !stop.load(Ordering::SeqCst) {
            match capture_session(&tx, &shared, &stop) {
                Ok(()) => {}
                Err(e) => {
                    shared.loopback_running.store(false, Ordering::Relaxed);
                    set_status(&shared, format!("Capture WASAPI interrompue ({}), nouvelle tentative…", e.message()));
                    let until = Instant::now() + Duration::from_millis(1000);
                    while Instant::now() < until && !stop.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }
        shared.loopback_running.store(false, Ordering::Relaxed);
        if com_ok {
            // SAFETY: appariée au CoInitializeEx réussi ci-dessus.
            unsafe { CoUninitialize() };
        }
    }

    fn device_id(device: &IMMDevice) -> String {
        // SAFETY: GetId alloue une chaîne via CoTaskMemAlloc que l'on libère ensuite.
        unsafe {
            match device.GetId() {
                Ok(p) => {
                    let s = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const c_void));
                    s
                }
                Err(_) => String::new(),
            }
        }
    }

    fn default_device_id(enumerator: &IMMDeviceEnumerator) -> String {
        // SAFETY: appel COM sur une interface valide.
        unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map(|d| device_id(&d))
            .unwrap_or_default()
    }

    /// Retourne Ok(()) quand il faut redémarrer (changement de périphérique) ou s'arrêter.
    fn capture_session(
        tx: &Sender<AudioChunk>,
        shared: &HapticShared,
        stop: &AtomicBool,
    ) -> windows::core::Result<()> {
        // SAFETY: toutes les interfaces COM restent valides pendant la session ;
        // le format de mixage est libéré par CoTaskMemFree après Initialize.
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let current_id = device_id(&device);
            let endpoint_volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

            let fmt = client.GetMixFormat()?;
            let channels = (*fmt).nChannels;
            let sample_rate = (*fmt).nSamplesPerSec;
            let bits = (*fmt).wBitsPerSample;
            let init = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                BUFFER_DURATION_HNS,
                0,
                fmt,
                None,
            );
            CoTaskMemFree(Some(fmt as *const c_void));
            init?;

            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            shared.loopback_running.store(true, Ordering::Relaxed);
            set_status(
                shared,
                format!("Capture active : {} Hz, {} canaux, {} bits", sample_rate, channels, bits),
            );

            let mut last_mute_check = Instant::now();
            let mut first_mute_check = true;
            let mut last_device_check = Instant::now();
            let mut scratch: Vec<f32> = Vec::with_capacity(8192);

            let result = loop {
                if stop.load(Ordering::SeqCst) {
                    break Ok(());
                }
                if first_mute_check || last_mute_check.elapsed() >= Duration::from_millis(300) {
                    first_mute_check = false;
                    last_mute_check = Instant::now();
                    if let Ok(m) = endpoint_volume.GetMute() {
                        shared.windows_muted.store(m.as_bool(), Ordering::Relaxed);
                    }
                }
                if last_device_check.elapsed() >= Duration::from_secs(2) {
                    last_device_check = Instant::now();
                    if default_device_id(&enumerator) != current_id {
                        break Ok(()); // nouveau périphérique par défaut : on relance la session
                    }
                }

                let mut packet = match capture.GetNextPacketSize() {
                    Ok(p) => p,
                    Err(e) => break Err(e),
                };
                while packet > 0 {
                    let mut data: *mut u8 = std::ptr::null_mut();
                    let mut frames: u32 = 0;
                    let mut flags: u32 = 0;
                    if let Err(e) = capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) {
                        return finish(&client, shared, Err(e));
                    }
                    let n = frames as usize * channels as usize;
                    if shared.forward_loopback.load(Ordering::Relaxed) && n > 0 {
                        scratch.clear();
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT != 0 || data.is_null() {
                            scratch.resize(n, 0.0_f32);
                        } else if bits == 32 {
                            // Format de mixage partagé : IEEE float 32 bits.
                            scratch.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n));
                        } else if bits == 16 {
                            let s = std::slice::from_raw_parts(data as *const i16, n);
                            scratch.extend(s.iter().map(|&v| v as f32 / 32768.0_f32));
                        } else {
                            scratch.resize(n, 0.0_f32);
                        }
                        let _ = tx.try_send(AudioChunk {
                            samples: std::mem::take(&mut scratch),
                            channels,
                            sample_rate,
                            source: AudioSource::Loopback,
                        });
                        scratch = Vec::with_capacity(n.max(1024));
                    }
                    if let Err(e) = capture.ReleaseBuffer(frames) {
                        return finish(&client, shared, Err(e));
                    }
                    packet = match capture.GetNextPacketSize() {
                        Ok(p) => p,
                        Err(e) => return finish(&client, shared, Err(e)),
                    };
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            finish(&client, shared, result)
        }
    }

    fn finish(
        client: &IAudioClient,
        shared: &HapticShared,
        result: windows::core::Result<()>,
    ) -> windows::core::Result<()> {
        // SAFETY: arrêt d'un client démarré ; une erreur ici est sans conséquence.
        unsafe {
            let _ = client.Stop();
        }
        shared.loopback_running.store(false, Ordering::Relaxed);
        result
    }
}
