//! Plays Live's spoken reply: WASAPI shared mode on the default output device,
//! 24 kHz mono (Windows converts). At most [`BUFFER_HNS`] is handed to Windows
//! ahead of time, so an interruption is quiet at once. Nothing is written to
//! disk.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::live::Speaker;
use freefall_client_core::vad::rms_db;
use freefall_client_core::voice::SAMPLE_RATE;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eConsole,
    eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

/// 100 ms, in 100 ns units.
const BUFFER_HNS: i64 = 1_000_000;
const POLL: Duration = Duration::from_millis(10);
const REOPEN: Duration = Duration::from_secs(2);
/// Unplayed audio kept (two minutes); more than that is dropped.
const KEEP: usize = SAMPLE_RATE as usize * 120;
/// How long a sound counts as audible after it was handed to Windows.
const AUDIBLE: Duration = Duration::from_millis(400);

#[derive(Default)]
struct Shared {
    queue: VecDeque<i16>,
    /// When each piece was handed over, and how loud it was.
    loud: VecDeque<(Instant, f32)>,
    flush: bool,
}

pub struct WinSpeaker {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
}

impl WinSpeaker {
    pub fn start() -> Result<Self, String> {
        let shared = Arc::<Mutex<Shared>>::default();
        let stop = Arc::<AtomicBool>::default();
        let (s, f) = (shared.clone(), stop.clone());
        std::thread::Builder::new()
            .name("freefall-speaker".into())
            .spawn(move || {
                if let Err(e) = super::init() {
                    eprintln!("speaker: {e}");
                    return;
                }
                let mut said = false;
                while !f.load(Ordering::SeqCst) {
                    if let Err(e) = open().and_then(|(client, render)| feed(&client, &render, &s, &f))
                        && !said
                    {
                        eprintln!("speaker: {e}; trying again");
                        said = true;
                    }
                    // Without a device the reply is dropped, not saved up.
                    if let Ok(mut s) = s.lock() {
                        s.queue.clear();
                        s.loud.clear();
                    }
                    let until = Instant::now() + REOPEN;
                    while Instant::now() < until && !f.load(Ordering::SeqCst) {
                        std::thread::sleep(POLL);
                    }
                }
            })
            .map_err(|e| format!("cannot start the speaker thread: {e}"))?;
        Ok(WinSpeaker { shared, stop })
    }
}

impl Speaker for WinSpeaker {
    fn play(&mut self, samples: &[i16]) {
        if let Ok(mut s) = self.shared.lock() {
            let room = KEEP.saturating_sub(s.queue.len());
            s.queue.extend(samples.iter().take(room));
        }
    }

    fn flush(&mut self) {
        if let Ok(mut s) = self.shared.lock() {
            s.queue.clear();
            s.loud.clear();
            s.flush = true;
        }
    }

    fn level(&mut self) -> Option<f32> {
        let mut s = self.shared.lock().ok()?;
        while s.loud.front().is_some_and(|(t, _)| t.elapsed() > AUDIBLE) {
            s.loud.pop_front();
        }
        s.loud.iter().map(|(_, db)| *db).reduce(f32::max)
    }
}

impl Drop for WinSpeaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn open() -> Result<(IAudioClient, IAudioRenderClient), String> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: COM is initialized on this thread; every pointer passed lives
    // for the call.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let device = devices
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| format!("no output device: {e}"))?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_HNS,
                0,
                &format,
                None,
            )
            .map_err(|e| e.to_string())?;
        let render: IAudioRenderClient = client.GetService().map_err(|e| e.to_string())?;
        client.Start().map_err(|e| e.to_string())?;
        Ok((client, render))
    }
}

/// Hand the queue to Windows until told to stop or the device goes away.
fn feed(
    client: &IAudioClient,
    render: &IAudioRenderClient,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let fail = |e: windows::core::Error| format!("output device: {e}");
    // SAFETY: the client and its render service belong to this thread.
    let size = unsafe { client.GetBufferSize() }.map_err(fail)?;
    while !stop.load(Ordering::SeqCst) {
        // SAFETY: as above.
        let waiting = unsafe { client.GetCurrentPadding() }.map_err(fail)?;
        let (samples, flush) = {
            let mut s = shared.lock().map_err(|_| "speaker: poisoned")?;
            let n = s.queue.len().min(size.saturating_sub(waiting) as usize);
            let samples: Vec<i16> = s.queue.drain(..n).collect();
            if !samples.is_empty() {
                s.loud.push_back((Instant::now(), rms_db(&samples)));
            }
            (samples, std::mem::take(&mut s.flush))
        };
        if flush {
            // SAFETY: Reset needs a stopped stream; it drops what is buffered.
            unsafe {
                client.Stop().map_err(fail)?;
                client.Reset().map_err(fail)?;
                client.Start().map_err(fail)?;
            }
        }
        if !samples.is_empty() {
            let n = samples.len() as u32;
            // SAFETY: GetBuffer gives room for n 2-byte frames until
            // ReleaseBuffer; exactly n are written.
            unsafe {
                let to = render.GetBuffer(n).map_err(fail)?;
                std::ptr::copy_nonoverlapping(samples.as_ptr().cast::<u8>(), to, samples.len() * 2);
                render.ReleaseBuffer(n, 0).map_err(fail)?;
            }
        }
        std::thread::sleep(POLL);
    }
    // SAFETY: as above.
    unsafe {
        let _ = client.Stop();
    }
    Ok(())
}
