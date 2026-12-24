//! Fake OS backends: a fixture frame, a scripted accessibility tree, an input
//! recorder. They run on any OS and never touch the real screen, pointer or
//! keyboard, so the whole client is testable on a Mac.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::backend::{Accessibility, AxAction, Backends, Capture, Frame, Input};
use crate::plan::{Held, PlannedEvent};
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// 1280x800 JPEG: white, a blue button-sized block in the middle.
pub const FIXTURE_JPEG: &[u8] = include_bytes!("../fixtures/frame.jpg");
pub const FIXTURE_SIZE: [u32; 2] = [1280, 800];

pub struct FakeCapture {
    pub display: DisplayInfo,
    pub windows: Vec<WindowInfo>,
    /// The owner the next frames report (Private mode). None = full screen.
    pub owner: Option<TargetBinding>,
    pub grabs: Rc<RefCell<u32>>,
}

impl FakeCapture {
    pub fn new() -> Self {
        FakeCapture {
            display: DisplayInfo {
                id: 1,
                width_pt: 1280.0,
                height_pt: 800.0,
                scale: 1.0,
                origin: [0.0, 0.0],
            },
            windows: Vec::new(),
            owner: None,
            grabs: Rc::new(RefCell::new(0)),
        }
    }
}

impl Default for FakeCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Capture for FakeCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        vec![self.display.clone()]
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        (display == self.display.id).then_some([
            self.display.origin[0],
            self.display.origin[1],
            self.display.width_pt,
            self.display.height_pt,
        ])
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.windows.clone()
    }
    fn grab(&mut self, _display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        *self.grabs.borrow_mut() += 1;
        // The fixture stands in for whatever the plan allows; Private-mode
        // frames report the owner the test set.
        let owner = if plan.keep.is_some() { self.owner } else { None };
        Ok(Frame {
            jpeg: FIXTURE_JPEG.to_vec(),
            width: FIXTURE_SIZE[0],
            height: FIXTURE_SIZE[1],
            owner,
        })
    }
}

/// Where a probe looked: a point, or None for the focused element.
pub type ProbePoint = Option<(f64, f64)>;

#[derive(Default)]
pub struct FakeAccessibility {
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub reads: Rc<RefCell<Vec<TargetBinding>>>,
    /// The element `probe` names; None: this fake cannot probe.
    pub probed: Rc<RefCell<Option<AxElement>>>,
    /// Where each probe looked (None: keyboard focus).
    pub probes: Rc<RefCell<Vec<ProbePoint>>>,
}

impl Accessibility for FakeAccessibility {
    fn can_probe(&self) -> bool {
        self.probed.borrow().is_some()
    }
    fn probe(&mut self, at: Option<(f64, f64)>) -> Option<AxElement> {
        self.probes.borrow_mut().push(at);
        self.probed.borrow().clone()
    }
    fn tree(&mut self, target: TargetBinding, _region: [f64; 4], _frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        Ok(self.tree.borrow().clone())
    }
    fn act(&mut self, _target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let name = element.title.clone().or(element.label.clone()).unwrap_or_default();
        self.acted.borrow_mut().push((name, action.clone()));
        Ok(match action {
            AxAction::Press => "ax-press",
            AxAction::Focus => "ax-focus",
            AxAction::Insert(_) => "ax-insert",
        })
    }
}

/// Records what would be posted and what the agent would hold. `fail_after`
/// makes the next post stop after that many events, like a SendInput call
/// that Windows cuts short; the fake then releases, as a real backend must.
#[derive(Default)]
pub struct FakeInput {
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Held>>,
    /// Every release, with what it let go of.
    pub released: Rc<RefCell<Vec<Vec<String>>>>,
    pub fail_after: Rc<RefCell<Option<usize>>>,
    /// Where the fake says keys land (role, title); None = unknown.
    pub key_focus: Rc<RefCell<Option<(String, String)>>>,
}

impl Input for FakeInput {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        assert!(
            !mode.posts_nothing(),
            "dry-run and guide must never reach an input backend"
        );
        let cut = self.fail_after.borrow_mut().take();
        for e in events.iter().take(cut.unwrap_or(usize::MAX)) {
            self.posted.borrow_mut().push((mode, e.clone()));
            self.held.borrow_mut().apply(e);
        }
        if cut.is_some_and(|n| n < events.len()) {
            self.release_all()?;
            return Err("input: blocked part way (fake)".into());
        }
        Ok(if mode == Mode::Background && target.is_some() {
            "pid-events"
        } else {
            "hid-events"
        })
    }
    fn key_focus(&mut self, _target: TargetBinding) -> Option<(String, String)> {
        self.key_focus.borrow().clone()
    }
    fn held(&self) -> Vec<String> {
        self.held.borrow().names()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        let ups = self.held.borrow().release_events();
        self.release_with(ups)
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        let ups = self.held.borrow().let_go_events();
        self.release_with(ups)
    }
}

impl FakeInput {
    fn release_with(&mut self, ups: Vec<PlannedEvent>) -> Result<Vec<String>, String> {
        let names = self.held.borrow().names();
        let mode = self.posted.borrow().last().map(|(m, _)| *m).unwrap_or(Mode::Drive);
        self.posted.borrow_mut().extend(ups.into_iter().map(|e| (mode, e)));
        self.held.borrow_mut().clear();
        self.released.borrow_mut().push(names.clone());
        Ok(names)
    }
}

#[derive(Default, Clone)]
pub struct FakeProbe {
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
}

impl ProcessProbe for FakeProbe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        self.alive.borrow().get(&pid).copied()
    }
}

/// Handles to inspect the fakes after they are boxed into `Backends`.
pub struct FakeHandles {
    pub grabs: Rc<RefCell<u32>>,
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub ax_reads: Rc<RefCell<Vec<TargetBinding>>>,
    pub probed: Rc<RefCell<Option<AxElement>>>,
    pub probes: Rc<RefCell<Vec<ProbePoint>>>,
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Held>>,
    pub released: Rc<RefCell<Vec<Vec<String>>>>,
    pub fail_after: Rc<RefCell<Option<usize>>>,
    pub key_focus: Rc<RefCell<Option<(String, String)>>>,
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
}

/// Fake backends. `target` makes the fake capture report frames from that
/// app instance and lists one window for it; it is also alive in the probe.
pub fn backends(target: Option<TargetBinding>) -> (Backends, FakeHandles) {
    let mut capture = FakeCapture::new();
    let probe = FakeProbe::default();
    if let Some(t) = target {
        capture.owner = Some(t);
        capture.windows.push(WindowInfo {
            owner: t,
            rect: [100.0, 100.0, 800.0, 500.0],
            on_screen: true,
        });
        probe.alive.borrow_mut().insert(t.pid, t.start_time);
    }
    let ax = FakeAccessibility::default();
    let input = FakeInput::default();
    let handles = FakeHandles {
        grabs: capture.grabs.clone(),
        tree: ax.tree.clone(),
        acted: ax.acted.clone(),
        ax_reads: ax.reads.clone(),
        probed: ax.probed.clone(),
        probes: ax.probes.clone(),
        posted: input.posted.clone(),
        held: input.held.clone(),
        released: input.released.clone(),
        fail_after: input.fail_after.clone(),
        key_focus: input.key_focus.clone(),
        alive: probe.alive.clone(),
    };
    (
        Backends {
            capture: Box::new(capture),
            ax: Box::new(ax),
            input: Box::new(input),
            probe: Box::new(probe),
        },
        handles,
    )
}

/// A scripted microphone: each `take` hands out the next batch of samples
/// while it is open. Records how often it was opened and closed.
#[derive(Default)]
pub struct FakeMicrophone {
    pub batches: std::collections::VecDeque<Vec<i16>>,
    /// Error the next `start` returns (then cleared).
    pub fail_start: Option<String>,
    pub open: Rc<RefCell<bool>>,
    pub starts: Rc<RefCell<u32>>,
    pub stops: Rc<RefCell<u32>>,
}

impl crate::voice::Microphone for FakeMicrophone {
    fn start(&mut self) -> Result<(), String> {
        if let Some(e) = self.fail_start.take() {
            return Err(e);
        }
        *self.open.borrow_mut() = true;
        *self.starts.borrow_mut() += 1;
        Ok(())
    }
    fn take(&mut self) -> Vec<i16> {
        if *self.open.borrow() {
            self.batches.pop_front().unwrap_or_default()
        } else {
            Vec::new()
        }
    }
    fn stop(&mut self) -> Vec<i16> {
        let rest = self.take();
        *self.open.borrow_mut() = false;
        *self.stops.borrow_mut() += 1;
        rest
    }
}

/// An overlay that only records what it was asked (tests on any OS).
#[derive(Default, Clone)]
pub struct FakeOverlay {
    pub ops: Rc<RefCell<Vec<crate::draw::Op>>>,
    pub busy: Rc<RefCell<bool>>,
}

impl crate::draw::Overlay for FakeOverlay {
    fn apply(&mut self, op: crate::draw::Op) -> Result<(), String> {
        self.ops.borrow_mut().push(op);
        Ok(())
    }
    fn set_busy(&mut self, busy: bool) {
        *self.busy.borrow_mut() = busy;
    }
}

/// A speaker that only remembers: what was queued, how often it was cut.
/// `level` is what a test says is audible now.
#[derive(Default, Clone)]
pub struct FakeSpeaker {
    pub played: Rc<RefCell<Vec<i16>>>,
    pub flushes: Rc<RefCell<u32>>,
    pub level: Rc<RefCell<Option<f32>>>,
}

impl crate::live::Speaker for FakeSpeaker {
    fn play(&mut self, samples: &[i16]) {
        self.played.borrow_mut().extend_from_slice(samples);
    }
    fn flush(&mut self) {
        *self.flushes.borrow_mut() += 1;
        *self.level.borrow_mut() = None;
    }
    fn level(&mut self) -> Option<f32> {
        *self.level.borrow()
    }
}

/// Answers questions from a script: the next `answer` once it is set.
#[derive(Default, Clone)]
pub struct FakeAsker {
    pub asked: Rc<RefCell<Vec<String>>>,
    pub answer: Rc<RefCell<Option<bool>>>,
    pub closed: Rc<RefCell<Vec<bool>>>,
}

impl crate::safety::Asker for FakeAsker {
    fn open(&mut self, summary: &str, _wait: std::time::Duration) {
        self.asked.borrow_mut().push(summary.to_string());
    }
    fn answer(&mut self) -> Option<bool> {
        self.answer.borrow_mut().take()
    }
    fn close(&mut self, approved: bool) {
        self.closed.borrow_mut().push(approved);
    }
}
