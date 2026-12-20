pub mod eq;
pub mod local;

use anyhow::{Context, Result};
use eq::TenBandEq;
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::models::EqSettings;

/// Shared real-time DSP parameters updated from UI thread without locking glitches.
#[derive(Debug, Clone)]
pub struct SharedDspState {
    pub eq_enabled: bool,
    pub bands_db: [f32; 10],
    /// Normalized RMS energy bars for minimalist visualizer (16 bars, 0.0..=1.0).
    pub spectrum: [f32; 16],
}

impl Default for SharedDspState {
    fn default() -> Self {
        Self {
            eq_enabled: false,
            bands_db: [0.0; 10],
            spectrum: [0.0; 16],
        }
    }
}

/// Log-spaced center frequencies (Hz) for the 16-bar Goertzel spectrum visualizer.
const SPECTRUM_FREQS_HZ: [f32; 16] = [
    50.0, 80.0, 125.0, 190.0, 280.0, 420.0, 620.0, 900.0, 1300.0, 1900.0, 2700.0, 3900.0, 5600.0,
    8000.0, 11200.0, 15000.0,
];
const SPECTRUM_BLOCK_FRAMES: usize = 256;

/// Rodio Source adapter that applies real-time 10-band biquad EQ & computes 16-band frequency spectrum.
struct EqSource<S> {
    inner: S,
    eq: TenBandEq,
    shared: Arc<Mutex<SharedDspState>>,
    channels: usize,
    sample_rate: f32,
    channel_idx: usize,
    frame_acc: f32,
    mono_buf: [f32; SPECTRUM_BLOCK_FRAMES],
    frame_count: usize,
    goertzel_coeff: [f32; 16],
}

fn compute_goertzel_coeffs(sample_rate: f32) -> [f32; 16] {
    let mut coeffs = [0.0_f32; 16];
    let sr = sample_rate.max(8000.0);
    for (i, &freq) in SPECTRUM_FREQS_HZ.iter().enumerate() {
        let clamped = freq.min(sr * 0.45);
        let omega = 2.0 * std::f32::consts::PI * clamped / sr;
        coeffs[i] = 2.0 * omega.cos();
    }
    coeffs
}

impl<S> EqSource<S>
where
    S: Source<Item = f32>,
{
    fn new(inner: S, shared: Arc<Mutex<SharedDspState>>) -> Self {
        let sr = inner.sample_rate() as f32;
        let ch = inner.channels().max(1) as usize;
        Self {
            inner,
            eq: TenBandEq::new(sr, ch),
            shared,
            channels: ch,
            sample_rate: sr,
            channel_idx: 0,
            frame_acc: 0.0,
            mono_buf: [0.0; SPECTRUM_BLOCK_FRAMES],
            frame_count: 0,
            goertzel_coeff: compute_goertzel_coeffs(sr),
        }
    }
}

impl<S> Iterator for EqSource<S>
where
    S: Source<Item = f32>,
{
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        let raw = self.inner.next()?;
        let ch = self.channel_idx;
        self.channel_idx += 1;

        let out = self.eq.process_sample(raw, ch);
        self.frame_acc += out;

        if self.channel_idx >= self.channels {
            self.channel_idx = 0;
            self.mono_buf[self.frame_count] = self.frame_acc / self.channels as f32;
            self.frame_acc = 0.0;
            self.frame_count += 1;

            if self.frame_count >= SPECTRUM_BLOCK_FRAMES {
                let sr = self.inner.sample_rate() as f32;
                if (sr - self.sample_rate).abs() >= 1.0 {
                    self.sample_rate = sr;
                    self.goertzel_coeff = compute_goertzel_coeffs(sr);
                }
                self.channels = self.inner.channels().max(1) as usize;

                // Zero-allocation 16-band Goertzel spectrum with Hann window.
                let mut updated = [0.0_f32; 16];
                let inv_n = 1.0 / SPECTRUM_BLOCK_FRAMES as f32;
                for (b, &coeff) in self.goertzel_coeff.iter().enumerate() {
                    let mut s1 = 0.0_f32;
                    let mut s2 = 0.0_f32;
                    for &x in &self.mono_buf {
                        let s0 = x + coeff * s1 - s2;
                        s2 = s1;
                        s1 = s0;
                    }
                    let power = (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0);
                    let mag = (power.sqrt() * inv_n * 6.5).powf(0.65);
                    updated[b] = mag.clamp(0.0, 1.0);
                }

                if let Ok(mut guard) = self.shared.try_lock() {
                    self.eq.update(guard.eq_enabled, guard.bands_db, sr);
                    for i in 0..16 {
                        // Fast attack, smooth release envelope.
                        let prev = guard.spectrum[i];
                        guard.spectrum[i] = if updated[i] > prev {
                            prev * 0.45 + updated[i] * 0.55
                        } else {
                            prev * 0.78 + updated[i] * 0.22
                        };
                    }
                }
                self.frame_count = 0;
            }
        }

        Some(out)
    }
}

impl<S> Source for EqSource<S>
where
    S: Source<Item = f32>,
{
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        let res = self.inner.try_seek(pos);
        if res.is_ok() {
            self.eq.reset();
            self.channel_idx = 0;
            self.frame_acc = 0.0;
            self.frame_count = 0;
        }
        res
    }
}

/// Real local audio engine using rodio + WASAPI (via cpal on Windows 11).
pub struct LocalAudioEngine {
    _stream: Option<OutputStream>,
    sink: Option<Sink>,
    shared_dsp: Arc<Mutex<SharedDspState>>,
    volume: f32,
    muted: bool,
    speed: f32,
    has_loaded_track: bool,
}

impl LocalAudioEngine {
    pub fn new(volume: f32, muted: bool, speed: f32, eq: &EqSettings) -> Self {
        let shared_dsp = Arc::new(Mutex::new(SharedDspState {
            eq_enabled: eq.enabled,
            bands_db: eq.bands_db,
            spectrum: [0.0; 16],
        }));

        let (stream, sink) = match OutputStreamBuilder::open_default_stream() {
            Ok(stream) => {
                let sink = Sink::connect_new(stream.mixer());
                sink.set_volume(if muted { 0.0 } else { volume });
                sink.set_speed(speed);
                (Some(stream), Some(sink))
            }
            Err(e) => {
                tracing::error!("Failed to open default audio output device: {e}");
                (None, None)
            }
        };

        Self {
            _stream: stream,
            sink,
            shared_dsp,
            volume,
            muted,
            speed,
            has_loaded_track: false,
        }
    }

    pub fn play_file(&mut self, path: &Path) -> Result<()> {
        if self.sink.is_none() {
            let stream = OutputStreamBuilder::open_default_stream()
                .context("No audio output device available")?;
            let sink = Sink::connect_new(stream.mixer());
            self._stream = Some(stream);
            self.sink = Some(sink);
        }

        let file = File::open(path)
            .with_context(|| format!("Failed to open audio file: {}", path.display()))?;
        let reader = BufReader::new(file);
        let source = Decoder::new(reader)
            .with_context(|| format!("Failed to decode audio file: {}", path.display()))?;

        let dsp_source = EqSource::new(source, Arc::clone(&self.shared_dsp));

        if let Some(sink) = &self.sink {
            sink.clear();
            sink.set_volume(if self.muted { 0.0 } else { self.volume });
            sink.set_speed(self.speed);
            sink.append(dsp_source);
            sink.play();
            self.has_loaded_track = true;
        }
        Ok(())
    }

    pub fn pause(&self) {
        if let Some(sink) = &self.sink {
            sink.pause();
        }
    }

    pub fn resume(&self) {
        if let Some(sink) = &self.sink {
            sink.play();
        }
    }

    pub fn stop(&mut self) {
        if let Some(sink) = &self.sink {
            sink.clear();
            sink.pause();
        }
        self.has_loaded_track = false;
        self.decay_spectrum();
    }

    pub fn seek(&self, pos: Duration) -> Result<()> {
        if let Some(sink) = &self.sink {
            sink.try_seek(pos)
                .map_err(|e| anyhow::anyhow!("Seek failed: {e}"))?;
        }
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f32, muted: bool) {
        self.volume = volume.clamp(0.0, 1.0);
        self.muted = muted;
        if let Some(sink) = &self.sink {
            sink.set_volume(if self.muted { 0.0 } else { self.volume });
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(0.5, 2.0);
        if let Some(sink) = &self.sink {
            sink.set_speed(self.speed);
        }
    }

    pub fn update_eq(&self, eq: &EqSettings) {
        if let Ok(mut guard) = self.shared_dsp.lock() {
            guard.eq_enabled = eq.enabled;
            guard.bands_db = eq.bands_db;
        }
    }

    pub fn position(&self) -> Duration {
        self.sink
            .as_ref()
            .map(|s| s.get_pos())
            .unwrap_or(Duration::ZERO)
    }

    #[allow(dead_code)]
    pub fn is_paused(&self) -> bool {
        self.sink.as_ref().map(|s| s.is_paused()).unwrap_or(true)
    }

    pub fn is_finished(&self) -> bool {
        self.has_loaded_track
            && self.sink.as_ref().map(|s| s.empty()).unwrap_or(false)
    }

    pub fn spectrum(&self) -> [f32; 16] {
        self.shared_dsp
            .try_lock()
            .map(|g| g.spectrum)
            .unwrap_or([0.0; 16])
    }

    pub fn decay_spectrum(&self) {
        if let Ok(mut g) = self.shared_dsp.try_lock() {
            for b in &mut g.spectrum {
                *b *= 0.80;
            }
        }
    }
}
