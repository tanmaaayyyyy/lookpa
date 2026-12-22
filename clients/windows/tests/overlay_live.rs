//! Live check of the drawing overlay on a real desktop, with a scripted brain
//! (no planner, no model, nothing sent anywhere) and our own test window as
//! the target. It draws through a whole client session in Guide mode, then
//! compares the overlay's own picture with where the test window really is.
//! It never captures the screen (the overlay keeps its last picture in
//! memory) and it only clicks on its own Stop button.
//!
//! Runs only with FREEFALL_OVERLAY_LIVE=1, after 2 minutes without user input.
#![cfg(windows)]

use std::time::Duration;

use freefall_client_core::draw::{BLUE, Drawing, Op, Overlay, Rect, Shape};
use freefall_client_core::fakes;
use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::UserEventKind;
use freefall_client_core::transport::{Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use freefall_windows::win;
use freefall_windows::win::ink::{self, Ink};
use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Media::timeGetTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, INPUT, INPUT_0, INPUT_MOUSE, LASTINPUTINFO, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
    SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, FindWindowW, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, IsWindowVisible, SetCursorPos, WS_BORDER, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

fn idle_seconds() -> f64 {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: plain query with a valid out-parameter.
    unsafe {
        let _ = GetLastInputInfo(&mut info);
        timeGetTime().wrapping_sub(info.dwTime) as f64 / 1000.0
    }
}

fn say(t: &mut impl Transport, kind: &str, data: &str) {
    let env = format!(r#"{{"type":"{kind}","id":"evt_b","session":"s_1","ts":1.0,"data":{data}}}"#);
    t.send_text(env).unwrap();
}

/// (x0, y0, x1, y1) of the pixels that are not fully transparent.
fn ink_bounds(px: &[u32], w: usize) -> Option<(i64, i64, i64, i64)> {
    let mut b: Option<(i64, i64, i64, i64)> = None;
    for (i, p) in px.iter().enumerate() {
        if p >> 24 != 0 {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            b = Some(match b {
                None => (x, y, x, y),
                Some((a, bb, c, d)) => (a.min(x), bb.min(y), c.max(x), d.max(y)),
            });
        }
    }
    b
}

fn click_at(x: i32, y: i32) {
    // SAFETY: moves the cursor and sends one left click: only over our own Stop button.
    unsafe {
        let _ = SetCursorPos(x, y);
        let mouse = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        let inputs = [mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

#[test]
fn drawings_land_on_the_target_window_and_the_stop_button_ignores_injected_clicks() {
    if std::env::var("FREEFALL_OVERLAY_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set FREEFALL_OVERLAY_LIVE=1");
        return;
    }
    let idle = idle_seconds();
    if idle < 120.0 {
        eprintln!("skipped: the user was active {idle:.0} s ago (needs 120 s of no input)");
        return;
    }
    win::init().unwrap();
    // Our own test window: a bordered popup at a known place on the primary monitor.
    let (tx, ty, tw, th) = (300, 200, 400, 260);
    // SAFETY: a plain STATIC window owned by this thread, destroyed at the end.
    let target = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!("Freefall overlay test target"),
            WS_POPUP | WS_VISIBLE | WS_BORDER,
            tx,
            ty,
            tw,
            th,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };
    std::thread::sleep(Duration::from_millis(300));
    let mut r = RECT::default();
    // SAFETY: valid window, valid out-parameter.
    unsafe { GetWindowRect(target, &mut r).unwrap() };
    assert_eq!((r.left, r.top, r.right, r.bottom), (tx, ty, tx + tw, ty + th));

    let monitor = win::monitor::Monitor::start().unwrap();
    let mut ink = Ink::start_with_snapshots().expect("the overlay starts");
    let monitors = ink.monitors();
    eprintln!("monitors: {monitors:?}");
    // The fake display is 1280x800 at (0,0) and the frame 1280x800: a frame pixel is a global
    // pixel on the primary monitor, so the window's rectangle is also its frame rectangle.
    let primary = monitors
        .iter()
        .position(|m| m.x == 0.0 && m.y == 0.0)
        .expect("a monitor at the origin");
    assert!(
        monitors[primary].w >= 1280.0 && monitors[primary].h >= 800.0,
        "{monitors:?}"
    );

    // Every monitor: a box at its own place (global coordinates) shows up there, in that
    // monitor's own pixels, also when the monitor is left of or above the primary one.
    for (i, m) in monitors.iter().enumerate() {
        let (gx, gy) = (m.x + 100.0, m.y + 100.0);
        let shape = Shape::Box {
            rect: Rect::new(gx, gy, 200.0, 120.0),
            label: None,
        };
        ink.apply(Op::Add(Drawing {
            id: Some("m".into()),
            keep: false,
            color: BLUE,
            width: 4.0,
            shape,
        }))
        .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let snap = ink::snapshot(i).expect("a picture of each monitor");
        let (x0, y0, x1, y1) = ink_bounds(&snap.px, snap.w).expect("drawn on this monitor");
        eprintln!("monitor {i} {m:?}: drawn {x0},{y0}..{x1},{y1} (expected 100,100..300,220)");
        assert!((x0 - 100).abs() <= 3 && (y0 - 100).abs() <= 3 && (x1 - 300).abs() <= 3 && (y1 - 220).abs() <= 3);
        for (j, other) in monitors.iter().enumerate().filter(|(j, _)| *j != i) {
            let o = ink::snapshot(j).unwrap();
            assert!(
                ink_bounds(&o.px, o.w.max(1)).is_none(),
                "monitor {j} {other:?} stays empty"
            );
        }
        ink.apply(Op::Clear).unwrap();
    }

    let (client_end, mut brain) = mem_pair();
    let mut cfg = ClientConfig::new("freefall-live/0.1");
    cfg.mode = Mode::Guide;
    say(&mut brain, "session.created", r#"{"session":"s_1","brain":"scripted"}"#);
    let mut c = Client::new(cfg, client_end, fakes::backends(None).0);
    c.set_overlay(Box::new(ink));
    c.start(Duration::from_secs(1)).unwrap();
    assert!(c.capture_once().unwrap());
    // SAFETY: plain query.
    let foreground = unsafe { GetForegroundWindow() };

    say(
        &mut brain,
        "computer.commands",
        &format!(
            r#"{{"cmds":[{{"cmd_id":"c1","line":"box {tx} {ty} {tw} {th} \"the target\" @t keep","frame_seq":1}},{{"cmd_id":"c2","line":"click 500 300","frame_seq":1}}]}}"#
        ),
    );
    c.pump(Duration::from_millis(200)).unwrap();
    std::thread::sleep(Duration::from_millis(500));

    // 1. Where the drawing is, compared with where the window is.
    let snap = ink::snapshot(primary).expect("a picture of the primary monitor");
    let (x0, y0, x1, y1) = ink_bounds(&snap.px, snap.w).expect("something was drawn");
    eprintln!("window {tx},{ty} {tw}x{th}; drawn {x0},{y0}..{x1},{y1}");
    // The outline is 4 px wide and centred on the window's edge; the label pill sits above the box.
    assert!((x0 - tx as i64).abs() <= 3, "left edge: drawn {x0}, window {tx}");
    assert!(
        (x1 - (tx + tw) as i64).abs() <= 3,
        "right edge: drawn {x1}, window {}",
        tx + tw
    );
    assert!(
        (y1 - (ty + th) as i64).abs() <= 3,
        "bottom edge: drawn {y1}, window {}",
        ty + th
    );
    assert!(
        y0 < ty as i64 && y0 > ty as i64 - 80,
        "the label is just above the top: {y0}"
    );

    // 2. The overlay window: shown, click-through, never active, and focus did not move.
    // SAFETY: plain queries on windows of this process.
    unsafe {
        let ink_win = FindWindowW(w!("FreefallInk"), None).unwrap();
        assert!(IsWindowVisible(ink_win).as_bool());
        let ex = GetWindowLongPtrW(ink_win, GWL_EXSTYLE) as u32;
        assert!(ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_NOACTIVATE.0 != 0, "{ex:x}");
        assert_eq!(GetForegroundWindow(), foreground, "drawing never takes focus");
    }

    // 3. Guide never acted: the acting line was refused (and a kept box is still there).
    assert!(c.results.iter().any(|r| r.cmd_id == "c1" && r.ok));
    let refused = c.results.iter().find(|r| r.cmd_id == "c2").unwrap();
    assert!(!refused.ok && refused.error.as_deref() == Some("bad_command: guide mode never acts"));

    // 4. The Stop button shows while a task runs, and an injected click does not stop it.
    let _ = monitor.drain();
    say(&mut brain, "computer.label.updated", r#"{"label":"Working"}"#);
    c.pump(Duration::from_millis(200)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let b = win::stopbtn::rect();
    assert!(b[2] > b[0] && b[3] > b[1], "the Stop button is shown: {b:?}");
    let mut saved = POINT::default();
    // SAFETY: plain query.
    unsafe {
        let _ = GetCursorPos(&mut saved);
    }
    click_at((b[0] + b[2]) / 2, (b[1] + b[3]) / 2);
    std::thread::sleep(Duration::from_millis(300));
    let events = monitor.drain();
    // SAFETY: puts the cursor back.
    unsafe {
        let _ = SetCursorPos(saved.x, saved.y);
    }
    assert!(
        events.iter().all(|e| e.kind != UserEventKind::StopButton),
        "an injected click must not stop: {events:?}"
    );
    assert!(!c.stopped());

    // 5. The end of the task clears everything and hides the button.
    say(&mut brain, "computer.label.updated", r#"{"label":"Paused"}"#);
    c.pump(Duration::from_millis(200)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let snap = ink::snapshot(primary).unwrap();
    assert!(
        snap.px.is_empty() || ink_bounds(&snap.px, snap.w).is_none(),
        "cleared at the end of the task"
    );
    assert_eq!(win::stopbtn::rect(), [0; 4], "the button is hidden");
    drop(c);

    // SAFETY: our own window.
    unsafe {
        let _ = DestroyWindow(target);
    }
}
