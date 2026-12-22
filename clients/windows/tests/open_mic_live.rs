//! The real audio devices, the badge and the mute watch for one second each.
//! Runs only with FREEFALL_WINDOWS_E2E=1. The microphone's samples are
//! counted and dropped, never kept or sent; the speaker plays a tone far below
//! hearing.
#![cfg(windows)]

use std::time::{Duration, Instant};

use freefall_client_core::live::Speaker;
use freefall_client_core::openmic::{Doing, MicState, OpenMicState};
use freefall_client_core::voice::Microphone;
use freefall_windows::{talk, win};

#[test]
fn the_devices_open_and_close() {
    if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
        return;
    }
    win::init().unwrap();
    let badge = win::overlay::Badge::start("Right Ctrl");
    let monitor = win::monitor::Monitor::start_with_talk(Some(0xA3)).unwrap();
    monitor.watch_mute();
    let mut state = OpenMicState {
        mic: MicState::Open { level: 2 },
        doing: Doing::Working,
        live: None,
    };
    badge.show_open(&state, talk::MUTE_KEY_NAME);

    let mut mic = win::mic::WinMic::default();
    mic.start().unwrap();
    assert!(mic.alive());
    std::thread::sleep(Duration::from_secs(1));
    let heard = mic.take().len();
    mic.stop();
    assert!(!mic.alive());
    assert!((12_000..36_000).contains(&heard), "about a second at 24 kHz: {heard}");
    state.mic = MicState::Muted;
    badge.show_open(&state, talk::MUTE_KEY_NAME);

    let mut speaker = win::speaker::WinSpeaker::start().unwrap();
    assert_eq!(speaker.level(), None, "silent before it plays");
    let tone: Vec<i16> = (0..48_000).map(|i| if i / 60 % 2 == 0 { 12 } else { -12 }).collect();
    speaker.play(&tone);
    let deadline = Instant::now() + Duration::from_secs(3);
    while speaker.level().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let level = speaker.level().expect("it plays");
    assert!((-75.0..-60.0).contains(&level), "{level} dB");
    speaker.flush();
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(speaker.level(), None, "an interruption is quiet at once");
    assert_eq!(monitor.mute_presses(), 0);
}
