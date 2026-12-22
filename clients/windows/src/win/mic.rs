//! The microphone: WASAPI shared mode on the default capture device. Push to
//! talk opens it when the key goes down and closes it when it comes up; the
//! open-microphone modes close it when muted. Windows converts to the brain's
//! format itself (AUTOCONVERTPCM: 24 kHz mono PCM16), so no resampler lives here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use freefall_client_core::voice::{Microphone, SAMPLE_RATE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

/// WASAPI's own buffer (100 ns units): 200 ms, drained every 10 ms.
const BUFFER_HNS: i64 = 2_000_000;
const POLL: Duration = Duration::from_millis(10);
const E_ACCESSDENIED: u32 = 0x8007_0005;
const E_NOTFOUND: u32 = 0x8007_0490;

/// One recording at a time: a capture thread between `start` and `stop`.
#[derive(Default)]
pub struct WinMic {
    running: Option<Running>,
}

struct Running {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    rx: Receiver<Vec<i16>>,
}

impl Microphone for WinMic {
    fn start(&mut self) -> Result<(), String> {
        if self.running.is_some() {
            return Ok(());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel::<Result<(), String>>();
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("freefall-microphone".into())
            .spawn(move || {
                let opened = super::init().and_then(|()| open());
                let (client, capture) = match opened {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                // A device error mid-way ends the recording early: what was
                // captured is still sent, and the release line shows the length.
                while let Ok(samples) = drain(&capture) {
                    if !samples.is_empty() && tx.send(samples).is_err() {
                        break;
                    }
                    if flag.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(POLL);
                }
                // SAFETY: the client was started on this thread.
                unsafe {
                    let _ = client.Stop();
                }
            })
            .map_err(|e| format!("cannot start the microphone thread: {e}"))?;
        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(())) => {
                self.running = Some(Running { stop, thread, rx });
                Ok(())
            }
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("the microphone did not open within 3 s".into())
            }
        }
    }

    fn take(&mut self) -> Vec<i16> {
        self.running
            .as_ref()
            .map(|r| r.rx.try_iter().flatten().collect())
            .unwrap_or_default()
    }

    fn stop(&mut self) -> Vec<i16> {
        let Some(r) = self.running.take() else {
            return Vec::new();
        };
        r.stop.store(true, Ordering::SeqCst);
        let _ = r.thread.join();
        r.rx.try_iter().flatten().collect()
    }

    fn alive(&self) -> bool {
        self.running()
    }
}

impl WinMic {
    fn running(&self) -> bool {
        self.running.as_ref().is_some_and(|r| !r.thread.is_finished())
    }
}

impl Drop for WinMic {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The default capture device, started, in the brain's format.
fn open() -> Result<(IAudioClient, IAudioCaptureClient), String> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: COM is initialized on this thread (win::init); every pointer
    // passed lives for the call.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| explain("audio devices", &e))?;
        let device = devices
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .map_err(|e| explain("default microphone", &e))?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| explain("microphone", &e))?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_HNS,
                0,
                &format,
                None,
            )
            .map_err(|e| explain("microphone", &e))?;
        let capture: IAudioCaptureClient = client.GetService().map_err(|e| explain("microphone", &e))?;
        client.Start().map_err(|e| explain("microphone", &e))?;
        Ok((client, capture))
    }
}

/// Every packet waiting in WASAPI's buffer.
fn drain(capture: &IAudioCaptureClient) -> Result<Vec<i16>, String> {
    let mut out = Vec::new();
    // SAFETY: GetBuffer's pointer is valid for `frames` 2-byte frames until
    // ReleaseBuffer; the bytes are copied out before that.
    unsafe {
        while capture.GetNextPacketSize().map_err(|e| e.to_string())? > 0 {
            let mut data = std::ptr::null_mut();
            let (mut frames, mut flags) = (0u32, 0u32);
            capture
                .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                .map_err(|e| e.to_string())?;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.extend(std::iter::repeat_n(0, frames as usize));
            } else {
                let bytes = std::slice::from_raw_parts(data, frames as usize * 2);
                out.extend(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            }
            capture.ReleaseBuffer(frames).map_err(|e| e.to_string())?;
        }
    }
    Ok(out)
}

fn explain(what: &str, e: &windows::core::Error) -> String {
    match e.code().0 as u32 {
        E_ACCESSDENIED => "Windows blocked the microphone: turn on Settings > Privacy & security > Microphone > \
             Let desktop apps access your microphone"
            .into(),
        E_NOTFOUND => "no microphone found: plug one in or pick a default in Settings > System > Sound".into(),
        _ => format!("{what}: {e}"),
    }
}
