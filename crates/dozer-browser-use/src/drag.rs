//! Drag (`browser_v2_drag`): the pure half.
//!
//! A drag is a held mouse button across several frames, so the dangerous states
//! are "pressed and never released" and "released at a point the person did not
//! ask for". This machine makes both impossible to get wrong in the host:
//!
//! * no mouse event is produced until *both* ends are resolved, so a missing or
//!   hidden end fails before the page sees anything;
//! * once the button is pressed, [`DragMachine::abort`] always yields the
//!   matching release, whatever stopped the drag (deadline, takeover, close).

use std::time::Duration;

/// Gap between two dispatched mouse events, so page handlers see distinct
/// frames instead of one burst.
pub const DRAG_EVENT_INTERVAL: Duration = Duration::from_millis(16);

/// Interpolated `mouseMoved` points between the press and the drop point.
pub const DRAG_INTERMEDIATE_STEPS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragEventKind {
    Moved,
    Pressed,
    Released,
}

impl DragEventKind {
    pub fn cdp_type(self) -> &'static str {
        match self {
            DragEventKind::Moved => "mouseMoved",
            DragEventKind::Pressed => "mousePressed",
            DragEventKind::Released => "mouseReleased",
        }
    }
}

/// One CDP `Input.dispatchMouseEvent` of a drag. The button is always left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragEvent {
    pub kind: DragEventKind,
    pub x: f64,
    pub y: f64,
    /// The left button is down while this event is dispatched: a move after the
    /// press. Chromium only starts a native HTML5 drag from moves that report
    /// `button: left`, not `none`.
    pub held: bool,
}

impl DragEvent {
    /// CDP `buttons` mask: the left button is down for everything between the
    /// press and the release, including the press itself.
    pub fn buttons(&self) -> u8 {
        match self.kind {
            DragEventKind::Moved | DragEventKind::Pressed => {
                u8::from(self.held || self.kind == DragEventKind::Pressed)
            }
            DragEventKind::Released => 0,
        }
    }

    /// CDP `button`: `none` for a move before the press, `left` for the press,
    /// the moves while it is held, and the release.
    pub fn button(&self) -> &'static str {
        match self.kind {
            DragEventKind::Moved if !self.held => "none",
            _ => "left",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Nothing resolved yet.
    Locating,
    /// The source point is known; the destination is still being resolved.
    HaveSource { from: (f64, f64) },
    /// Both ends resolved; events are being handed out.
    Moving,
}

/// The ordered mouse events of one drag plus how far they got.
#[derive(Debug, Clone)]
pub struct DragMachine {
    phase: Phase,
    plan: Vec<DragEvent>,
    sent: usize,
    pressed: bool,
    released: bool,
    last: Option<(f64, f64)>,
}

impl Default for DragMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl DragMachine {
    pub fn new() -> Self {
        Self {
            phase: Phase::Locating,
            plan: Vec::new(),
            sent: 0,
            pressed: false,
            released: false,
            last: None,
        }
    }

    /// Record the resolved source point. Produces no event.
    pub fn on_source_located(&mut self, x: f64, y: f64) {
        self.phase = Phase::HaveSource { from: (x, y) };
    }

    /// Record the resolved destination point and build the whole plan.
    /// Returns false (and stays event-free) if the source was never resolved.
    pub fn on_destination_located(&mut self, x: f64, y: f64) -> bool {
        let Phase::HaveSource { from } = self.phase else {
            return false;
        };
        self.plan = drag_plan(from, (x, y), DRAG_INTERMEDIATE_STEPS);
        self.phase = Phase::Moving;
        true
    }

    /// Whether the machine handed out at least one event.
    pub fn dispatched_any(&self) -> bool {
        self.sent > 0
    }

    /// Whether the button is currently down.
    pub fn button_is_down(&self) -> bool {
        self.pressed && !self.released
    }

    /// The next event of the plan, or `None` before both ends are resolved and
    /// after the release. The caller dispatches it and waits
    /// [`DRAG_EVENT_INTERVAL`] before asking again.
    pub fn next_event(&mut self) -> Option<DragEvent> {
        if self.phase != Phase::Moving {
            return None;
        }
        let event = *self.plan.get(self.sent)?;
        self.sent += 1;
        self.last = Some((event.x, event.y));
        match event.kind {
            DragEventKind::Pressed => self.pressed = true,
            DragEventKind::Released => self.released = true,
            DragEventKind::Moved => {}
        }
        Some(event)
    }

    /// Whether every planned event, including the release, was handed out.
    pub fn finished(&self) -> bool {
        self.phase == Phase::Moving && self.sent == self.plan.len()
    }

    /// Stop the drag early. If the button is down, returns the release that
    /// must be dispatched (at the last pointer position) so the page is not
    /// left in a dragging state; otherwise nothing needs to be sent.
    pub fn abort(&mut self) -> Option<DragEvent> {
        if !self.button_is_down() {
            return None;
        }
        let (x, y) = self.last?;
        self.released = true;
        Some(DragEvent {
            kind: DragEventKind::Released,
            x,
            y,
            held: false,
        })
    }
}

/// The full event list: move to the source, press, `steps` interpolated moves
/// (button held), a move onto the destination, release.
pub fn drag_plan(from: (f64, f64), to: (f64, f64), steps: usize) -> Vec<DragEvent> {
    let mut plan = Vec::with_capacity(steps + 4);
    plan.push(DragEvent {
        kind: DragEventKind::Moved,
        x: from.0,
        y: from.1,
        held: false,
    });
    plan.push(DragEvent {
        kind: DragEventKind::Pressed,
        x: from.0,
        y: from.1,
        held: true,
    });
    for step in 1..=steps {
        let t = step as f64 / (steps + 1) as f64;
        plan.push(DragEvent {
            kind: DragEventKind::Moved,
            x: from.0 + (to.0 - from.0) * t,
            y: from.1 + (to.1 - from.1) * t,
            held: true,
        });
    }
    plan.push(DragEvent {
        kind: DragEventKind::Moved,
        x: to.0,
        y: to.1,
        held: true,
    });
    plan.push(DragEvent {
        kind: DragEventKind::Released,
        x: to.0,
        y: to.1,
        held: false,
    });
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_presses_once_moves_in_steps_and_releases_last() {
        let plan = drag_plan((10.0, 10.0), (110.0, 60.0), 6);
        assert_eq!(plan.first().unwrap().kind, DragEventKind::Moved);
        assert_eq!(plan[1].kind, DragEventKind::Pressed);
        assert_eq!(plan.last().unwrap().kind, DragEventKind::Released);
        assert_eq!(
            plan.iter()
                .filter(|event| event.kind == DragEventKind::Pressed)
                .count(),
            1
        );
        // At least five moves with the button held, ending on the destination.
        let held: Vec<_> = plan[2..plan.len() - 1].to_vec();
        assert!(held.len() >= 5, "{held:?}");
        assert!(held.iter().all(|event| event.kind == DragEventKind::Moved));
        let end = held.last().unwrap();
        assert_eq!((end.x, end.y), (110.0, 60.0));
        // Moves are strictly progressing toward the destination.
        assert!(held.windows(2).all(|pair| pair[1].x >= pair[0].x));
    }

    #[test]
    fn moves_after_the_press_report_the_left_button_held() {
        let plan = drag_plan((0.0, 0.0), (50.0, 0.0), 6);
        // Before the press: a plain move.
        assert_eq!((plan[0].button(), plan[0].buttons()), ("none", 0));
        // The press, every move while held, and the release name the left button.
        assert_eq!((plan[1].button(), plan[1].buttons()), ("left", 1));
        for event in &plan[2..plan.len() - 1] {
            assert_eq!((event.button(), event.buttons()), ("left", 1), "{event:?}");
        }
        let release = plan.last().unwrap();
        assert_eq!((release.button(), release.buttons()), ("left", 0));
    }

    #[test]
    fn drag_resolves_both_points_before_any_mouse_event() {
        // Only the source resolved: a missing/hidden destination must leave the
        // page without a single mouse event.
        let mut machine = DragMachine::new();
        assert_eq!(machine.next_event(), None);
        machine.on_source_located(5.0, 5.0);
        assert_eq!(machine.next_event(), None);
        assert!(!machine.dispatched_any());
        assert_eq!(machine.abort(), None);
        // The destination cannot be recorded without a source either.
        let mut machine = DragMachine::new();
        assert!(!machine.on_destination_located(1.0, 1.0));
        assert_eq!(machine.next_event(), None);
        // With both ends the events start.
        let mut machine = DragMachine::new();
        machine.on_source_located(5.0, 5.0);
        assert!(machine.on_destination_located(50.0, 5.0));
        assert_eq!(machine.next_event().unwrap().kind, DragEventKind::Moved);
    }

    #[test]
    fn drag_always_releases_the_button_on_timeout_or_cancel() {
        let total = drag_plan((0.0, 0.0), (10.0, 10.0), DRAG_INTERMEDIATE_STEPS).len();
        for cut in 0..=total {
            let mut machine = DragMachine::new();
            machine.on_source_located(0.0, 0.0);
            assert!(machine.on_destination_located(10.0, 10.0));
            let mut events = Vec::new();
            for _ in 0..cut {
                events.extend(machine.next_event());
            }
            // The stop: timeout, user takeover or a closed tab all call abort.
            events.extend(machine.abort());
            let pressed = events
                .iter()
                .filter(|event| event.kind == DragEventKind::Pressed)
                .count();
            let released = events
                .iter()
                .filter(|event| event.kind == DragEventKind::Released)
                .count();
            assert_eq!(pressed, released, "cut at {cut}: {events:?}");
            if pressed == 1 {
                assert_eq!(
                    events.last().unwrap().kind,
                    DragEventKind::Released,
                    "cut at {cut}: {events:?}"
                );
            }
            assert!(!machine.button_is_down(), "cut at {cut}");
            // A second abort never emits another release.
            assert_eq!(machine.abort(), None);
        }
    }

    #[test]
    fn abort_releases_at_the_last_pointer_position() {
        let mut machine = DragMachine::new();
        machine.on_source_located(0.0, 0.0);
        machine.on_destination_located(100.0, 0.0);
        let _move_to_source = machine.next_event();
        let _press = machine.next_event();
        let moved = machine.next_event().unwrap();
        let release = machine.abort().unwrap();
        assert_eq!(release.kind, DragEventKind::Released);
        assert_eq!((release.x, release.y), (moved.x, moved.y));
        assert_eq!(release.buttons(), 0);
        assert_eq!(moved.buttons(), 1);
    }

    #[test]
    fn a_finished_drag_needs_no_cleanup() {
        let mut machine = DragMachine::new();
        machine.on_source_located(0.0, 0.0);
        machine.on_destination_located(10.0, 0.0);
        while machine.next_event().is_some() {}
        assert!(machine.finished());
        assert_eq!(machine.abort(), None);
    }
}
