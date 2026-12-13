//! Son vers le haut-parleur de la manette en Bluetooth : encodage Opus par
//! `ffmpeg.exe` (libopus, paramètres de `encodeOpusFrames` : 48 kHz nominal,
//! stéréo, 160 kb/s CBR, trames de 10 ms, application « lowdelay »).
//!
//! Comme dans `btAudioStream.ts`, le PCM est rééchantillonné à 45 kHz puis
//! présenté comme du 48 kHz : la manette consomme ~45 kHz, chaque trame couvre
//! donc ≈ 10,67 ms, exactement la cadence des rapports 0x36 (32 échantillons à 3 kHz).

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::hid::protocol::OPUS_FRAME_BYTES;
use crate::hid::worker::HidShared;
use crate::media::ffmpeg::command;

pub struct BtSpeakerEncoder {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: Option<JoinHandle<()>>,
    bytes: Vec<u8>,
}

impl BtSpeakerEncoder {
    pub fn start(ffmpeg: &Path, hid: Arc<HidShared>) -> Result<Self, String> {
        let mut child = command(ffmpeg)
            .args(["-hide_banner", "-nostdin", "-loglevel", "error"])
            .args(["-probesize", "32", "-analyzeduration", "0"])
            .args(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"])
            .args(["-c:a", "libopus", "-b:a", "160k", "-vbr", "off", "-application", "lowdelay"])
            .args(["-frame_duration", "10", "-compression_level", "1"])
            .args(["-flush_packets", "1", "-page_duration", "10000", "-f", "ogg", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("lancement de ffmpeg (encodeur Opus) impossible : {e}"))?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| "sortie de ffmpeg indisponible".to_owned())?;
        let reader = std::thread::Builder::new()
            .name("bt-speaker-ogg".into())
            .spawn(move || {
                read_ogg_packets(stdout, |f| {
                    if let Ok(mut q) = hid.opus_queue.lock() {
                        q.push_back(f);
                        // Latence bornée (~50 ms) : on jette les trames les plus anciennes.
                        if q.len() > 10 {
                            let excess = q.len() - 5;
                            q.drain(..excess);
                        }
                    }
                })
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { child, stdin, reader: Some(reader), bytes: Vec::with_capacity(8192) })
    }

    /// PCM stéréo déjà rééchantillonné à 45 kHz.
    pub fn push(&mut self, samples: &[[f32; 2]]) -> bool {
        self.bytes.clear();
        for s in samples {
            for v in s {
                let i = (v.clamp(-1.0_f32, 1.0_f32) * 32767.0_f32).round() as i16;
                self.bytes.extend_from_slice(&i.to_le_bytes());
            }
        }
        match self.stdin.as_mut() {
            Some(w) => w.write_all(&self.bytes).is_ok(),
            None => false,
        }
    }
}

impl Drop for BtSpeakerEncoder {
    fn drop(&mut self) {
        self.stdin = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

/// Démultiplexage Ogg minimal : reconstitue les paquets et ne garde que l'audio.
fn read_ogg_packets(mut src: impl Read, mut emit: impl FnMut([u8; OPUS_FRAME_BYTES])) {
    let mut packet: Vec<u8> = Vec::with_capacity(512);
    let mut header = [0u8; 27];
    loop {
        if src.read_exact(&mut header).is_err() || &header[0..4] != b"OggS" {
            return;
        }
        let nseg = header[26] as usize;
        let mut lacing = vec![0u8; nseg];
        if src.read_exact(&mut lacing).is_err() {
            return;
        }
        for &len in &lacing {
            let start = packet.len();
            packet.resize(start + len as usize, 0);
            if src.read_exact(&mut packet[start..]).is_err() {
                return;
            }
            if len < 255 {
                if !packet.starts_with(b"OpusHead") && !packet.starts_with(b"OpusTags") && !packet.is_empty() {
                    let mut f = [0u8; OPUS_FRAME_BYTES];
                    let n = packet.len().min(OPUS_FRAME_BYTES);
                    f[..n].copy_from_slice(&packet[..n]);
                    emit(f);
                }
                packet.clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ogg_demux() {
        // Deux pages : OpusHead puis un paquet audio de 300 octets (255 + 45).
        let mut data = Vec::new();
        let page = |segs: &[u8], body: &[u8]| {
            let mut p = b"OggS".to_vec();
            p.extend_from_slice(&[0u8; 22]);
            p.push(segs.len() as u8);
            p.extend_from_slice(segs);
            p.extend_from_slice(body);
            p
        };
        let mut head = b"OpusHead".to_vec();
        head.resize(19, 0);
        data.extend(page(&[19], &head));
        let audio = vec![0xAB; 300];
        data.extend(page(&[255, 45], &audio));
        let mut q = Vec::new();
        read_ogg_packets(&data[..], |f| q.push(f));
        assert_eq!(q.len(), 1);
        assert_eq!(q[0][199], 0xAB);
    }
}
