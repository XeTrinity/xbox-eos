//! When the window is drawn. A display with a variable refresh rate (G-Sync, FreeSync)
//! can follow the frames of the window in use, and many of them, OLED ones above all,
//! show dark colors brighter or darker at another rate: if the rate jumps, the whole
//! screen flickers. eframe alone draws for every movement of the mouse, so while the
//! console sends pictures, the window is drawn for those alone.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{Context, ViewportId};
use eframe::{EframeWinitApplication, UserEvent};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::window::WindowId;

/// Without news from the console for this long, the window is drawn whenever
/// something asks for it.
const QUIET: Duration = Duration::from_millis(100);

/// The least time between frames then, since they do not wait for the display.
const SHORTEST: Duration = Duration::from_millis(4);

/// When the window may be drawn.
#[derive(Default)]
struct Gate {
    /// When the console last had something to show.
    last: Option<Instant>,
    /// Whether there is something the window has not been drawn for, and that
    /// does not wait: news from the console, or a key.
    due: bool,
    drawn: Option<Instant>,
}

impl Gate {
    fn news(&mut self, now: Instant) {
        self.last = Some(now);
        self.due = true;
    }

    fn event(&mut self, e: &WindowEvent) {
        let waits = match e {
            WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorEntered { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::AxisMotion { .. }
            | WindowEvent::Moved(_)
            | WindowEvent::RedrawRequested => true,
            WindowEvent::KeyboardInput { event, .. } => event.repeat,
            _ => false,
        };
        self.due |= !waits;
    }

    /// Whether to draw the window now, or else when to ask again.
    fn draw(&mut self, now: Instant) -> Result<(), Instant> {
        let quiet = self.last.map(|t| t + QUIET).filter(|&t| now < t);
        let wait = quiet.or(self.drawn.map(|t| t + SHORTEST)).filter(|&t| now < t);
        if let Some(when) = wait.filter(|_| !self.due) {
            return Err(when);
        }
        self.due = false;
        self.drawn = Some(now);
        Ok(())
    }
}

/// What the console's thread and the window share.
#[derive(Default)]
pub struct Step {
    gate: Mutex<Gate>,
    window: Option<Mutex<EventLoopProxy<UserEvent>>>,
    /// Once the window is open.
    ctx: OnceLock<Context>,
}

impl Step {
    pub fn new(window: EventLoopProxy<UserEvent>) -> Arc<Step> {
        Arc::new(Step { gate: Mutex::default(), window: Some(Mutex::new(window)), ..Default::default() })
    }

    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn open(&self, ctx: &Context) {
        let _ = self.ctx.set(ctx.clone());
    }

    pub fn is_open(&self) -> bool {
        self.ctx.get().is_some()
    }

    /// The console has something new: have the window drawn. `Context::request_repaint`
    /// will not do, since it stays silent while an earlier request is held back here,
    /// and draws the window twice when it does not.
    pub fn news(&self) {
        self.gate().news(Instant::now());
        if let (Some(w), Some(event)) = (&self.window, self.redraw(Instant::now())) {
            // It fails once the window has closed.
            let _ = w.lock().unwrap_or_else(PoisonError::into_inner).send_event(event);
        }
    }

    fn redraw(&self, when: Instant) -> Option<UserEvent> {
        let cumulative_pass_nr = self.ctx.get()?.cumulative_pass_nr_for(ViewportId::ROOT);
        Some(UserEvent::RequestRepaint { viewport_id: ViewportId::ROOT, when, cumulative_pass_nr })
    }
}

/// The window, drawn only when [`Step`] lets it.
pub struct InStep<'a> {
    pub window: EframeWinitApplication<'a>,
    pub step: Arc<Step>,
}

impl ApplicationHandler<UserEvent> for InStep<'_> {
    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.step.gate().event(&event);
        if event == WindowEvent::RedrawRequested && self.step.is_open() {
            let may = self.step.gate().draw(Instant::now());
            if let Some(later) = may.err().and_then(|when| self.step.redraw(when)) {
                return self.window.user_event(event_loop, later);
            }
        }
        self.window.window_event(event_loop, id, event);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.window.resumed(event_loop);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.window.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.window.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.window.device_event(event_loop, id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.window.about_to_wait(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.window.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.window.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.window.memory_warning(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn moved() -> WindowEvent {
        WindowEvent::CursorMoved { device_id: DeviceId::dummy(), position: (1.0, 1.0).into() }
    }

    /// Frames in a second in which `event` asks for one every millisecond, and
    /// the console has a picture every `picture` milliseconds.
    fn frames(event: WindowEvent, picture: Option<u32>) -> u32 {
        let (mut gate, t0) = (Gate::default(), Instant::now());
        let mut drawn = 0;
        for ms in 0..1000 {
            let now = t0 + MS * ms;
            if picture.is_some_and(|p| ms % p == 0) {
                gate.news(now);
            }
            gate.event(&event);
            drawn += gate.draw(now).is_ok() as u32;
        }
        drawn
    }

    #[test]
    fn the_mouse_and_a_moving_window_add_no_frames_to_the_consoles() {
        for event in [moved(), WindowEvent::Moved((5, 5).into())] {
            assert_eq!(frames(event, Some(20)), 50);
        }
    }

    #[test]
    fn without_pictures_the_mouse_gets_as_many_frames_as_a_display_can_show() {
        assert_eq!(frames(moved(), None), 250);
    }

    #[test]
    fn a_click_does_not_wait_for_the_console() {
        let (mut gate, now) = (Gate::default(), Instant::now());
        gate.news(now);
        assert!(gate.draw(now).is_ok());
        let state = winit::event::ElementState::Pressed;
        gate.event(&WindowEvent::MouseInput { device_id: DeviceId::dummy(), state, button: winit::event::MouseButton::Left });
        assert!(gate.draw(now + MS).is_ok());
        assert!(gate.draw(now + MS * 2).is_err());
    }

    #[test]
    fn what_waited_is_drawn_when_the_console_falls_silent() {
        let (mut gate, now) = (Gate::default(), Instant::now());
        gate.event(&moved());
        assert!(gate.draw(now).is_ok(), "there is no console yet");
        gate.news(now + MS);
        assert!(gate.draw(now + MS).is_ok());
        gate.event(&moved());
        let when = gate.draw(now + MS * 2).unwrap_err();
        assert!(gate.draw(when).is_ok());
    }
}
