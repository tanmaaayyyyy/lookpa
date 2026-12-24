//! Drawing lines through a whole client session (fake brain, fake backends,
//! a recording overlay): where they land, which modes allow them, what clears
//! them, and that `draw` is only advertised with an overlay.

use std::time::Duration;

use lookpa_client_core::draw::{Op, Shape};
use lookpa_client_core::fakes::{self, FakeOverlay};
use lookpa_client_core::protocol::*;
use lookpa_client_core::safety::{UserEvent, UserEventKind};
use lookpa_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use lookpa_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    fn next_text(&mut self) -> (String, Value) {
        loop {
            if let Incoming::Text(t) = self.0.recv(T).unwrap().expect("client sent nothing") {
                let v: Value = serde_json::from_str(&t).unwrap();
                return (v["type"].as_str().unwrap().to_string(), v["data"].clone());
            }
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        loop {
            let (k, d) = self.next_text();
            if k == kind {
                return d;
            }
        }
    }
}

fn session(mode: Mode, overlay: Option<FakeOverlay>) -> (Client<MemTransport>, Brain, Value) {
    let (client_end, brain_end) = mem_pair();
    let mut cfg = ClientConfig::new("lookpa-test/0.1");
    cfg.mode = mode;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "lookpa/0.2"}));
    let mut c = Client::new(cfg, client_end, fakes::backends(None).0);
    if let Some(o) = overlay {
        c.set_overlay(Box::new(o));
    }
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    (c, brain, create)
}

fn run(brain: &mut Brain, c: &mut Client<MemTransport>, lines: &[&str]) -> Vec<Value> {
    let cmds: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| json!({"cmd_id": format!("c{i}"), "line": l, "frame_seq": 1}))
        .collect();
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn draw_is_advertised_only_with_an_overlay() {
    let (_c, _b, create) = session(Mode::Guide, None);
    assert!(
        !create["capabilities"].as_array().unwrap().contains(&json!("draw")),
        "{create}"
    );
    let (_c, _b, create) = session(Mode::Guide, Some(FakeOverlay::default()));
    assert!(
        create["capabilities"].as_array().unwrap().contains(&json!("draw")),
        "{create}"
    );
    assert!(
        !create["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("draw.visible")),
        "the overlay is left out of captures"
    );
}

#[test]
fn guide_draws_where_the_line_says_and_still_refuses_input() {
    let o = FakeOverlay::default();
    let (mut c, mut brain, _) = session(Mode::Guide, Some(o.clone()));
    let r = run(
        &mut brain,
        &mut c,
        &[
            "box 640 400 100 50 \"Dark mode\" @dm",
            "click 640 400",
            "press return",
            "type \"x\"",
        ],
    );
    assert_eq!(r[0]["ok"], json!(true), "{}", r[0]);
    assert_eq!(r[0]["observed"]["via"], json!("overlay"));
    for res in &r[1..] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    let ops = o.ops.borrow();
    let Some(Op::Add(d)) = ops.iter().find(|op| matches!(op, Op::Add(_))) else {
        panic!("{ops:?}")
    };
    let Shape::Box { rect, .. } = &d.shape else { panic!() };
    // The fake display is 1280x800 points and the frame 1280x800: pixels are points.
    assert_eq!((rect.x, rect.y, rect.w, rect.h), (640.0, 400.0, 100.0, 50.0));
}

#[test]
fn a_bad_or_outside_line_is_an_error_the_model_can_read_and_dry_run_draws_too() {
    let o = FakeOverlay::default();
    let (mut c, mut brain, _) = session(Mode::DryRun, Some(o.clone()));
    let r = run(
        &mut brain,
        &mut c,
        &["box 5000 5 10 10", "circle 10 10 5", "card 5 5 \"Enter your password\""],
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(r[0]["error"].as_str().unwrap().starts_with("bad_command"), "{}", r[0]);
    assert_eq!(r[1]["ok"], json!(true), "{}", r[1]);
    assert_eq!(r[2]["ok"], json!(false), "{}", r[2]);
    assert_eq!(o.ops.borrow().iter().filter(|op| matches!(op, Op::Add(_))).count(), 1);
}

#[test]
fn without_an_overlay_a_draw_line_is_refused_not_ignored() {
    let (mut c, mut brain, _) = session(Mode::Guide, None);
    let r = run(&mut brain, &mut c, &["circle 10 10 5"]);
    assert_eq!(r[0]["ok"], json!(false));
}

#[test]
fn the_next_step_stop_and_the_end_of_a_task_clear_the_drawings() {
    let o = FakeOverlay::default();
    let (mut c, mut brain, _) = session(Mode::DryRun, Some(o.clone()));
    run(&mut brain, &mut c, &["circle 10 10 5"]);
    assert!(*o.busy.borrow(), "a task runs: the Stop button shows");
    assert!(
        !o.ops.borrow().contains(&Op::ClearUnkept),
        "a drawing alone is no new step"
    );
    run(&mut brain, &mut c, &["click 20 20"]);
    assert!(
        o.ops.borrow().contains(&Op::ClearUnkept),
        "an acting line is the next step"
    );
    brain.say("computer.label.updated", json!({"label": "Paused"}));
    c.pump(T).unwrap();
    assert_eq!(o.ops.borrow().last(), Some(&Op::Clear));
    assert!(!*o.busy.borrow(), "no task: no Stop button");
}

#[test]
fn a_guide_answer_stays_up_when_the_task_ends_until_the_next_one_or_a_stop() {
    let o = FakeOverlay::default();
    let (mut c, mut brain, _) = session(Mode::Guide, Some(o.clone()));
    let clears = || o.ops.borrow().iter().filter(|op| **op == Op::Clear).count();
    let label = |brain: &mut Brain, c: &mut Client<MemTransport>, l: &str| {
        brain.say("computer.label.updated", json!({ "label": l }));
        c.pump(T).unwrap();
    };
    run(&mut brain, &mut c, &["box 10 10 20 20"]);
    run(&mut brain, &mut c, &["circle 50 50 5"]);
    assert_eq!(o.ops.borrow().last(), Some(&Op::Linger));
    label(&mut brain, &mut c, "Listening");
    assert_eq!(clears(), 0, "the task ended, its answer stays");
    assert!(!*o.busy.borrow());
    run(&mut brain, &mut c, &["box 30 30 20 20"]);
    assert_eq!(clears(), 1, "the next answer replaces it");
    assert!(matches!(o.ops.borrow()[..], [.., Op::Clear, Op::Add(_), Op::Linger]));
    label(&mut brain, &mut c, "Paused");
    assert_eq!(clears(), 2, "a stop clears at once");
}

#[test]
fn the_stop_button_stops_at_once_and_wipes_the_overlay() {
    let o = FakeOverlay::default();
    let (mut c, mut brain, _) = session(Mode::Guide, Some(o.clone()));
    run(&mut brain, &mut c, &["box 10 10 20 20"]);
    let stop = UserEvent {
        kind: UserEventKind::StopButton,
        tag: 0,
        t: 2.0,
    };
    c.set_user_monitor(Box::new(move || vec![stop]));
    let d = c.poll_user().unwrap();
    assert_eq!(d, lookpa_client_core::safety::Decision::KillAll);
    assert!(c.stopped());
    assert_eq!(o.ops.borrow().last(), Some(&Op::Clear));
    assert!(!*o.busy.borrow());
    // The agent's own input never counts as a click on Stop.
    let ours = UserEvent {
        tag: lookpa_client_core::safety::EVENT_TAG,
        ..stop
    };
    let mut a = lookpa_client_core::safety::InputArbiter::new();
    assert_eq!(a.observe(ours, true), lookpa_client_core::safety::Decision::Ignore);
}
