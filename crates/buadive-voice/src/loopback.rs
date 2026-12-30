//! What the speakers are playing, captured through WASAPI loopback.
//!
//! Mirrors `raw_mic.rs` but taps the default render endpoint: every app's
//! mixed output (videos, music, our own TTS) becomes the echo reference the
//! AEC needs on Windows, where there is no system voice-processing unit.
use anyhow::{Context, Result};
use std::{
    sync::{atomic::{AtomicBool, Ordering}, Arc},
    thread::JoinHandle,
    time::Duration,
};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    Media::Audio::{
        eConsole, eRender, AudioCategory_Other, AudioClientProperties, IAudioCaptureClient,
        IAudioClient2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
    },
    System::{
        Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
            COINIT_MULTITHREADED,
        },
        Threading::{CreateEventW, WaitForSingleObject},
    },
};

const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// 200 ms, in units of 100 ns.
const BUFFER: i64 = 2_000_000;

/// Records the render mix until it is dropped. Interleaved f32 at the
/// endpoint's mix format; the caller resamples/downmixes.
pub struct Loopback {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub sample_rate: u32,
    pub channels: usize,
}

impl Loopback {
    /// Opens the default render endpoint's loopback tap and hands its
    /// interleaved samples to the function that `on_format` returns.
    pub fn open<F>(on_format: impl FnOnce(u32, usize) -> F + Send + 'static) -> Result<Self>
    where
        F: FnMut(&[f32]) + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, opened) = std::sync::mpsc::channel();
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("audio-loopback".into())
            .spawn(move || {
                // SAFETY: this thread owns every COM object it makes and drops
                // them before uninitializing.
                unsafe {
                    if let Err(e) = CoInitializeEx(None, COINIT_MULTITHREADED).ok() {
                        let _ = ready.send(Err(anyhow::anyhow!(e)));
                        return;
                    }
                    match Capture::start() {
                        Ok(capture) => {
                            let _ = ready.send(Ok((capture.sample_rate, capture.channels)));
                            let mut on_audio = on_format(capture.sample_rate, capture.channels);
                            if let Err(e) = capture.run(&stopped, &mut on_audio) {
                                tracing::warn!("Loopback capture stopped: {e:#}");
                            }
                        }
                        Err(e) => {
                            let _ = ready.send(Err(e));
                        }
                    }
                    CoUninitialize();
                }
            })?;
        let (sample_rate, channels) = opened.recv().context("the loopback thread ended")??;
        Ok(Self { stop, thread: Some(thread), sample_rate, channels })
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateEventW and is closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

struct Capture {
    client: IAudioClient2,
    packets: IAudioCaptureClient,
    filled: Event,
    sample_rate: u32,
    channels: usize,
}

impl Capture {
    unsafe fn start() -> Result<Self> { unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device: IMMDevice = all.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient2 = device.Activate(CLSCTX_ALL, None)?;
        client
            .SetClientProperties(&AudioClientProperties {
                cbSize: size_of::<AudioClientProperties>() as u32,
                bIsOffload: false.into(),
                eCategory: AudioCategory_Other,
                Options: windows::Win32::Media::Audio::AUDCLNT_STREAMOPTIONS(0),
            })
            .context("loopback client properties")?;
        let format = client.GetMixFormat()?;
        let (tag, bits, sample_rate, channels) =
            ((*format).wFormatTag, (*format).wBitsPerSample, (*format).nSamplesPerSec, usize::from((*format).nChannels));
        let started = client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_LOOPBACK,
            BUFFER,
            0,
            format,
            None,
        );
        CoTaskMemFree(Some(format.cast_const().cast()));
        started.context("WASAPI loopback initialize")?;
        // Windows mixes shared sound as 32-bit float.
        anyhow::ensure!(bits == 32 && channels > 0 && [WAVE_FORMAT_IEEE_FLOAT, WAVE_FORMAT_EXTENSIBLE].contains(&tag),
            "unexpected render format {tag} with {bits} bits");
        let filled = Event(CreateEventW(None, false, false, None)?);
        client.SetEventHandle(filled.0)?;
        let packets = client.GetService()?;
        client.Start()?;
        Ok(Self { client, packets, filled, sample_rate, channels })
    }}

    unsafe fn run(&self, stop: &AtomicBool, on_audio: &mut impl FnMut(&[f32])) -> Result<()> { unsafe {
        let mut silence = Vec::new();
        while !stop.load(Ordering::Acquire) {
            WaitForSingleObject(self.filled.0, Duration::from_millis(200).as_millis() as u32);
            while self.packets.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.packets.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let len = frames as usize * self.channels;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    silence.resize(len, 0.0);
                    on_audio(&silence[..len]);
                } else {
                    on_audio(std::slice::from_raw_parts(data.cast::<f32>(), len));
                }
                self.packets.ReleaseBuffer(frames)?;
            }
        }
        self.client.Stop()?;
        Ok(())
    }}
}

#[test]
#[ignore = "requires a working audio endpoint; run manually to verify loopback"]
fn loopback_receives_frames() {
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};
    let frames = std::sync::Arc::new(AtomicUsize::new(0));
    let f2 = frames.clone();
    let lb = Loopback::open(move |rate, ch| {
        eprintln!("loopback format: {rate}Hz {ch}ch");
        let mut n = 0usize;
        move |data: &[f32]| {
            n += data.len();
            if n >= rate as usize * ch / 2 {
                f2.fetch_add(1, AOrd::Relaxed);
                n = 0;
            }
        }
    })
    .expect("loopback open");
    std::thread::sleep(Duration::from_millis(1200));
    drop(lb);
    assert!(frames.load(AOrd::Relaxed) >= 2, "no audio packets in 1.2s");
}
