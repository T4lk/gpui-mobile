//! Long press for touch platforms: offered to GPUI first, otherwise a
//! secondary (right-button) click.
//!
//! Touch has no right button, so desktop-style context menus opened from
//! `on_mouse_down(MouseButton::Right, ..)` are unreachable on a phone. The
//! platform convention for the same action is a long press, so a contact held
//! within [`SLOP`] of where it landed for [`DELAY`] becomes one:
//!
//! 1. It is offered to GPUI as a [`LongPressEvent`](gpui::LongPressEvent)
//!    (tooltips and `on_long_press` style listeners claim it with
//!    `prevent_default`). A claimed press keeps receiving the contact's
//!    movement and release as long-press phases.
//! 2. Unclaimed, it is delivered as a right-button press and release at the
//!    point the finger landed, and the rest of the contact is swallowed so its
//!    release does not also click.
//!
//! Either way GPUI's own recognizer is told the contact was cancelled, so it
//! neither taps nor pans on it. The platform drives the timer instead of
//! GPUI's recognizer (whose long press is unclaimable-then-tap and offers no
//! fallback), so the platform's [`GestureTuning`](gpui::GestureTuning) pushes
//! the recognizer's own long-press deadline out of reach.
//!
//! A contact is only armed when it is the only one down and no element
//! claimed it as a touch drag (a slider thumb held still must stay a drag).
//!
//! This module is the bookkeeping only; the window owns the timer and the
//! event delivery. Main thread only, like everything in GPUI.

use std::time::Duration;

use gpui::{px, Pixels, Point, TouchEvent, TouchId, TouchPhase};

/// How long a contact must stay put to become a long press. Android's
/// `ViewConfiguration.getLongPressTimeout()` is 400–500 ms depending on the
/// accessibility setting.
pub(crate) const DELAY: Duration = Duration::from_millis(450);

/// How far a contact may drift and still be a long press: GPUI's touch slop,
/// past which its recognizer turns the contact into a pan.
pub(crate) const SLOP: Pixels = px(8.);

/// What to do with a contact's event before it reaches GPUI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Route {
    /// Relay it as a raw touch.
    Forward,
    /// The contact became a context click: drop the event.
    Swallow,
    /// The contact is a claimed long press: deliver this phase instead.
    LongPress {
        phase: TouchPhase,
        start: Point<Pixels>,
    },
}

/// A long press that fired, for the window to deliver.
#[derive(Debug, PartialEq)]
pub(crate) struct Fired {
    pub id: TouchId,
    pub start: Point<Pixels>,
    pub position: Point<Pixels>,
}

struct Armed {
    id: TouchId,
    start: Point<Pixels>,
    position: Point<Pixels>,
    generation: u64,
}

#[derive(Clone, Copy)]
enum Held {
    /// GPUI claimed the long press.
    Claimed { id: TouchId, start: Point<Pixels> },
    /// Delivered as a right click; the rest of the contact is swallowed.
    ContextClick(TouchId),
}

#[derive(Default)]
pub(crate) struct LongPress {
    armed: Option<Armed>,
    held: Option<Held>,
    generation: u64,
}

impl LongPress {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Routes a real contact's event; call before relaying it to GPUI.
    pub(crate) fn route(&mut self, event: &TouchEvent) -> Route {
        match self.held {
            Some(Held::Claimed { id, start }) if id == event.id => {
                if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    self.held = None;
                }
                return Route::LongPress {
                    phase: event.phase,
                    start,
                };
            }
            Some(Held::ContextClick(id)) if id == event.id => {
                if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    self.held = None;
                }
                return Route::Swallow;
            }
            _ => {}
        }
        match event.phase {
            // A second finger makes it a multi-touch gesture, not a press.
            TouchPhase::Started => self.armed = None,
            TouchPhase::Moved => {
                if let Some(armed) = self.armed.as_mut().filter(|armed| armed.id == event.id) {
                    armed.position = event.position;
                    if (event.position - armed.start).magnitude() > f64::from(SLOP) {
                        self.armed = None;
                    }
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                if self
                    .armed
                    .as_ref()
                    .is_some_and(|armed| armed.id == event.id)
                {
                    self.armed = None;
                }
            }
        }
        Route::Forward
    }

    /// Arms a contact that just started and was relayed to GPUI. Returns the
    /// generation to hand back to [`Self::fire`] after [`DELAY`], or `None`
    /// when the contact cannot become a long press.
    pub(crate) fn arm(
        &mut self,
        event: &TouchEvent,
        others_down: bool,
        claimed_as_drag: bool,
    ) -> Option<u64> {
        if event.phase != TouchPhase::Started
            || others_down
            || claimed_as_drag
            || self.held.is_some()
        {
            self.armed = None;
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.armed = Some(Armed {
            id: event.id,
            start: event.position,
            position: event.position,
            generation: self.generation,
        });
        Some(self.generation)
    }

    /// The timer for `generation` ran out: the contact is a long press if it
    /// is still armed.
    pub(crate) fn fire(&mut self, generation: u64) -> Option<Fired> {
        let armed = self.armed.take_if(|armed| armed.generation == generation)?;
        Some(Fired {
            id: armed.id,
            start: armed.start,
            position: armed.position,
        })
    }

    /// Records whether GPUI claimed the press [`Self::fire`] returned.
    pub(crate) fn resolve(&mut self, fired: &Fired, claimed: bool) {
        self.held = Some(if claimed {
            Held::Claimed {
                id: fired.id,
                start: fired.start,
            }
        } else {
            Held::ContextClick(fired.id)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    fn touch(id: u64, phase: TouchPhase, x: f32, y: f32) -> TouchEvent {
        TouchEvent {
            id: TouchId(id),
            phase,
            position: point(px(x), px(y)),
            predicted_position: None,
            force: None,
        }
    }

    fn start(press: &mut LongPress, id: u64) -> u64 {
        let event = touch(id, TouchPhase::Started, 100., 100.);
        assert_eq!(press.route(&event), Route::Forward);
        press.arm(&event, false, false).expect("armed")
    }

    #[test]
    fn a_still_contact_fires_and_its_release_is_swallowed() {
        let mut press = LongPress::new();
        let generation = start(&mut press, 1);
        assert_eq!(
            press.route(&touch(1, TouchPhase::Moved, 103., 98.)),
            Route::Forward
        );
        let fired = press.fire(generation).expect("fires");
        assert_eq!(fired.id, TouchId(1));
        assert_eq!(fired.start, point(px(100.), px(100.)));
        assert_eq!(fired.position, point(px(103.), px(98.)));
        press.resolve(&fired, false);
        assert_eq!(
            press.route(&touch(1, TouchPhase::Moved, 140., 98.)),
            Route::Swallow
        );
        assert_eq!(
            press.route(&touch(1, TouchPhase::Ended, 140., 98.)),
            Route::Swallow
        );
        // The next contact is ordinary again.
        assert_eq!(
            press.route(&touch(2, TouchPhase::Ended, 1., 1.)),
            Route::Forward
        );
    }

    #[test]
    fn a_claimed_press_receives_the_rest_of_the_contact() {
        let mut press = LongPress::new();
        let generation = start(&mut press, 1);
        let fired = press.fire(generation).unwrap();
        press.resolve(&fired, true);
        assert_eq!(
            press.route(&touch(1, TouchPhase::Moved, 150., 100.)),
            Route::LongPress {
                phase: TouchPhase::Moved,
                start: point(px(100.), px(100.))
            }
        );
        assert_eq!(
            press.route(&touch(1, TouchPhase::Ended, 150., 100.)),
            Route::LongPress {
                phase: TouchPhase::Ended,
                start: point(px(100.), px(100.))
            }
        );
        assert_eq!(
            press.route(&touch(1, TouchPhase::Moved, 150., 100.)),
            Route::Forward
        );
    }

    #[test]
    fn moving_past_the_slop_disarms() {
        let mut press = LongPress::new();
        let generation = start(&mut press, 1);
        press.route(&touch(1, TouchPhase::Moved, 109., 100.));
        assert_eq!(press.fire(generation), None);
    }

    #[test]
    fn releasing_early_disarms() {
        let mut press = LongPress::new();
        let generation = start(&mut press, 1);
        press.route(&touch(1, TouchPhase::Ended, 100., 100.));
        assert_eq!(press.fire(generation), None);
    }

    #[test]
    fn a_stale_timer_does_not_fire_a_later_contact() {
        let mut press = LongPress::new();
        let first = start(&mut press, 1);
        press.route(&touch(1, TouchPhase::Ended, 100., 100.));
        let second = start(&mut press, 2);
        assert_eq!(press.fire(first), None);
        assert!(press.fire(second).is_some());
    }

    #[test]
    fn a_second_finger_disarms() {
        let mut press = LongPress::new();
        let generation = start(&mut press, 1);
        let second = touch(2, TouchPhase::Started, 200., 200.);
        assert_eq!(press.route(&second), Route::Forward);
        assert_eq!(press.arm(&second, true, false), None);
        assert_eq!(press.fire(generation), None);
    }

    #[test]
    fn a_claimed_touch_drag_is_not_armed() {
        let mut press = LongPress::new();
        let event = touch(1, TouchPhase::Started, 100., 100.);
        press.route(&event);
        assert_eq!(press.arm(&event, false, true), None);
    }
}
