//! One run of a macro, on its worker thread.

use super::*;
use crate::host::Interrupt;
use crate::model::{MoveTarget, PathSegment, RepeatCount};
use deck_core::keys::Modifiers;
use deck_core::platform::Platform;
use std::collections::BTreeSet;

/// How often a program is asked whether it has ended.
const PROGRAM_POLL: Duration = Duration::from_millis(25);
/// The time between the clicks of a double click.
const CLICK_GAP: Duration = Duration::from_millis(30);
/// Steps of a run that are all reported.
const STEPS_IN_FULL: u32 = 256;
/// The time between reported steps after that.
const STEP_INTERVAL: Duration = Duration::from_millis(16);

/// Why an action did not finish.
pub(super) enum Fault {
    /// It failed. The next one runs.
    Failed(ActionError),
    /// The phase was told to end.
    Interrupted,
    /// [`Action::Stop`] ends the phase.
    Stop,
}

impl From<ActionError> for Fault {
    fn from(error: ActionError) -> Self {
        Self::Failed(error)
    }
}

/// How a phase ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Done,
    Stop,
    Interrupted,
}

pub(super) struct Runner<'a> {
    inner: &'a Inner,
    session: &'a Session,
    makro: Arc<Macro>,
    /// The number of the run in events.
    number: u64,
    /// The last press this run stands for: `number`, or later if presses were ruled out during the
    /// release phase.
    run: u64,
    manual: bool,
    permitted: bool,
    /// The phase and the action being executed.
    path: ActionPath,
    failed: BTreeSet<ActionPath>,
    steps: u32,
    last_step: Duration,
}

impl<'a> Runner<'a> {
    pub(super) fn new(inner: &'a Inner, session: &'a Session, next: NextRun) -> Self {
        Self {
            inner,
            session,
            makro: next.makro,
            number: next.run,
            run: next.run,
            manual: next.manual,
            permitted: next.permitted,
            path: ActionPath::root(Phase::Press),
            failed: BTreeSet::new(),
            steps: 0,
            last_step: Duration::ZERO,
        }
    }

    pub(super) fn run(&mut self) {
        if !self.manual && !self.permitted && !self.may_run_here() {
            self.inner.end_run(self.session, self.run);
            return;
        }
        self.publish(MacroEvent::Started {
            id: self.session.id.clone(),
            run: self.number,
        });
        let mode = self.makro.trigger.mode;
        let held_by_user = matches!(mode, TriggerMode::Hold { .. }) && !self.manual;
        let end = self.press_phase(mode);
        if held_by_user && end != End::Interrupted {
            if end == End::Stop {
                self.inner.release_all(self.session, None);
            }
            self.wait_for_release();
        }
        self.inner.release_all(self.session, None);

        let mut outcome = {
            let mut state = self.session.state.lock();
            state.released = state.released.max(self.run);
            if state.aborted >= self.run || (end == End::Interrupted && !mode.has_release_phase()) {
                Outcome::Stopped
            } else {
                Outcome::Completed
            }
        };
        if mode.has_release_phase() {
            self.session.state.lock().phase = Some(Phase::Release);
            loop {
                self.path = ActionPath::root(Phase::Release);
                let end = self.execute_all(&self.makro.clone().release);
                self.inner.release_all(self.session, None);
                if end != End::Interrupted || self.gives_way() {
                    break;
                }
            }
        }
        if self.session.state.lock().cancelled {
            outcome = Outcome::Cancelled;
        }
        self.inner.end_run(self.session, self.run);
        self.publish(MacroEvent::Finished {
            id: self.session.id.clone(),
            run: self.number,
            outcome,
        });
    }

    /// After the release phase was cut short: whether that was right, because the macro was
    /// cancelled or the next press counts. Otherwise the release actions have to run after all.
    fn gives_way(&mut self) -> bool {
        let next = {
            let state = self.session.state.lock();
            if state.cancelled {
                return true;
            }
            if state.requested <= self.run {
                // The press was taken back by a stop.
                return false;
            }
            self.run + 1
        };
        let manual = self.session.state.lock().manual.contains(&next);
        let permitted = manual || self.may_run_here();
        let mut state = self.session.state.lock();
        if state.requested < next {
            return false;
        }
        if permitted {
            state.committed = Some(self.makro.clone());
        } else {
            state.released = state.released.max(next);
            state.current = next;
            self.run = next;
        }
        permitted
    }

    fn may_run_here(&mut self) -> bool {
        let filter = self.makro.target_apps.clone();
        if filter.is_empty() {
            return true;
        }
        let focused = self.inner.host.focused_app().unwrap_or_else(|error| {
            self.publish(MacroEvent::Error {
                id: self.session.id.clone(),
                run: self.number,
                path: None,
                error,
            });
            None
        });
        let permitted = filter.permits(focused.as_ref());
        if !permitted {
            self.publish(MacroEvent::Skipped {
                id: self.session.id.clone(),
                app: focused.map(|app| app.process),
            });
        }
        permitted
    }

    fn press_phase(&mut self, mode: TriggerMode) -> End {
        let makro = self.makro.clone();
        // Nobody would end the loop of a held macro that was started by hand.
        let once = !mode.repeats() || (self.manual && mode != TriggerMode::Toggle);
        if once {
            return self.execute_all(&makro.press);
        }
        let result = self.forever(|runner| match runner.execute_all(&makro.press) {
            End::Done => Ok(()),
            End::Stop => Err(Fault::Stop),
            End::Interrupted => Err(Fault::Interrupted),
        });
        match result {
            Err(Fault::Stop) => End::Stop,
            _ => End::Interrupted,
        }
    }

    fn wait_for_release(&self) {
        let (run, phase) = (self.run, Phase::Press);
        wait_until(
            &self.session.state,
            &self.session.changed,
            Duration::MAX,
            |state| state.halted(run, phase, true),
        );
    }

    /// Runs a top-level list.
    fn execute_all(&mut self, actions: &[Action]) -> End {
        match self.execute_list(actions) {
            Ok(()) => End::Done,
            Err(Fault::Stop) => End::Stop,
            // `execute_list` reports failures itself.
            Err(Fault::Interrupted | Fault::Failed(_)) => End::Interrupted,
        }
    }

    fn execute_list(&mut self, actions: &[Action]) -> Result<(), Fault> {
        for (index, action) in actions.iter().enumerate() {
            self.check(false)?;
            self.path.segments.push(PathSegment::Index(index));
            self.report_step();
            let result = self.execute(action);
            if let Err(Fault::Failed(error)) = result {
                self.report_failure(error);
            } else {
                result?;
            }
            self.path.segments.pop();
        }
        Ok(())
    }

    fn execute(&mut self, action: &Action) -> Result<(), Fault> {
        let (sink, host) = (&self.inner.sink, &self.inner.host);
        match action {
            Action::KeyDown { key } => self.press(Input::Key(*key))?,
            Action::KeyUp { key } => self.release(Input::Key(*key))?,
            Action::KeyTap {
                key,
                modifiers,
                hold_ms,
            } => self.tap(Input::Key(*key), *modifiers, *hold_ms)?,
            Action::TypeText { text, interval_ms } => self.type_text(text, *interval_ms)?,
            Action::MouseDown { button } => self.press(Input::Button(*button))?,
            Action::MouseUp { button } => self.release(Input::Button(*button))?,
            Action::MouseClick { button, count } => {
                for click in 0..*count {
                    if click > 0 {
                        let is_long = *count > ATOMIC_CLICKS;
                        self.sleep_until(CLICK_GAP, is_long)?;
                        if is_long && self.is_hurried() {
                            break;
                        }
                    }
                    self.tap(Input::Button(*button), Modifiers::NONE, None)?;
                }
            }
            Action::MouseMove(target) => self.move_pointer(*target)?,
            Action::Scroll { dx, dy } => sink.scroll(*dx, *dy)?,
            Action::Delay { ms, max_ms } => {
                let max = max_ms.unwrap_or(*ms);
                let ms = fastrand::u64(*ms.min(&max)..=*ms.max(&max));
                self.sleep(Duration::from_millis(ms))?;
            }
            Action::Repeat { count, actions } => match count {
                RepeatCount::Forever => self.forever(|runner| runner.execute_list(actions))?,
                RepeatCount::Times(_) if actions.is_empty() => {}
                RepeatCount::Times(times) => {
                    for round in 0..*times {
                        if round > 0 {
                            self.check(true)?;
                            if self.is_hurried() {
                                break;
                            }
                        }
                        self.execute_list(actions)?;
                    }
                }
            },
            Action::IfFocused {
                apps,
                then,
                otherwise,
            } => {
                let focused = host.focused_app().unwrap_or_else(|error| {
                    self.report_failure(error);
                    None
                });
                let (segment, actions) = if focused.is_some_and(|app| app.matches_any(apps)) {
                    (PathSegment::Then, then)
                } else {
                    (PathSegment::Otherwise, otherwise)
                };
                self.path.segments.push(segment);
                self.execute_list(actions)?;
                self.path.segments.pop();
            }
            Action::InvokeCommand(invocation) => {
                host.invoke(invocation).map_err(ActionError::from)?;
            }
            Action::RunProgram {
                program,
                args,
                wait,
            } => self.run_program(program, args, *wait)?,
            Action::OpenUrl { url } => host.open_url(url)?,
            Action::SetClipboard { text } => host.set_clipboard(text)?,
            Action::Paste => {
                let modifier = match Platform::current() {
                    Platform::MacOs => Modifiers::META,
                    Platform::Linux | Platform::Windows => Modifiers::CTRL,
                };
                self.tap(Input::Key(Key::V), modifier, None)?;
            }
            Action::MicMute { state } => host.mic_mute(*state)?,
            Action::MicRules(rules) => host.mic_rules(rules)?,
            Action::Stop => return Err(Fault::Stop),
            Action::Comment { .. } => {}
        }
        Ok(())
    }

    /// Runs `round` until it ends the phase, a wait is interrupted or, with `Ok`, the release phase
    /// is told to hurry.
    fn forever(
        &mut self,
        mut round: impl FnMut(&mut Self) -> Result<(), Fault>,
    ) -> Result<(), Fault> {
        loop {
            let start = self.inner.clock.now();
            round(self)?;
            if self.is_hurried() {
                return Ok(());
            }
            let elapsed = self.inner.clock.now().saturating_sub(start);
            match MIN_LOOP_PERIOD.checked_sub(elapsed) {
                Some(rest) if !rest.is_zero() => self.sleep(rest)?,
                _ => self.check(true)?,
            }
        }
    }

    fn press(&self, input: Input) -> Result<(), Fault> {
        self.inner
            .press(self.session, self.run, self.path.phase, input)
    }

    fn release(&self, input: Input) -> Result<(), ActionError> {
        self.inner.release(self.session, input)
    }

    fn tap(&self, input: Input, modifiers: Modifiers, hold_ms: Option<u64>) -> Result<(), Fault> {
        // Shift+tap must not release a Shift that an earlier action pressed.
        let wanted: Vec<_> = modifiers
            .keys()
            .map(Input::Key)
            .filter(|key| !self.inner.is_held(self.session, *key))
            .collect();
        let hold_ms = hold_ms.unwrap_or(DEFAULT_TAP_MS);
        let result = wanted
            .iter()
            .try_for_each(|modifier| self.press(*modifier))
            .and_then(|()| self.press(input))
            .and_then(|()| {
                self.sleep_until(Duration::from_millis(hold_ms), hold_ms > ATOMIC_HOLD_MS)
            });
        // Whatever went wrong, everything goes up again; the first problem is the one to report.
        let mut released = self.release(input);
        for modifier in wanted.into_iter().rev() {
            released = released.and(self.release(modifier));
        }
        result?;
        Ok(released?)
    }

    fn type_text(&self, text: &str, interval_ms: u64) -> Result<(), Fault> {
        if interval_ms == 0 {
            return Ok(self.inner.sink.text(text)?);
        }
        let mut buffer = [0; 4];
        for (index, character) in text.chars().enumerate() {
            if index > 0 {
                self.sleep(Duration::from_millis(interval_ms))?;
            }
            self.inner.sink.text(character.encode_utf8(&mut buffer))?;
        }
        Ok(())
    }

    fn move_pointer(&self, target: MoveTarget) -> Result<(), ActionError> {
        let sink = &self.inner.sink;
        match target {
            MoveTarget::Absolute { x, y } => sink.move_to(x, y),
            MoveTarget::Relative { x, y } => sink.move_by(x, y),
            MoveTarget::Fraction {
                x,
                y,
                offset_x,
                offset_y,
            } => {
                let (width, height) = sink.display_size()?;
                let place = |fraction: f64, size: u32, offset: i32| {
                    // `as` saturates, and NaN becomes 0.
                    let pixel = (f64::from(size) * fraction + f64::from(offset)) as i64;
                    pixel.clamp(
                        0,
                        i64::from(size.saturating_sub(1)).min(i64::from(i32::MAX)),
                    ) as i32
                };
                sink.move_to(place(x, width, offset_x), place(y, height, offset_y))
            }
        }
    }

    fn run_program(&self, program: &str, args: &[String], wait: bool) -> Result<(), Fault> {
        let mut running = self.inner.host.run_program(program, args)?;
        if !wait {
            return Ok(());
        }
        loop {
            match running.try_wait()? {
                Some(exit) if exit.success() => return Ok(()),
                Some(exit) => {
                    let how = match exit.code {
                        Some(code) => format!("with code {code}"),
                        None => "by a signal".to_owned(),
                    };
                    return Err(ActionError::Failed(format!("{program:?} ended {how}")).into());
                }
                None if self.is_hurried() => return Ok(()),
                None => self.sleep(PROGRAM_POLL)?,
            }
        }
    }

    /// Fails if the phase should end: at once, or with `at_wait` at the next wait.
    fn check(&self, at_wait: bool) -> Result<(), Fault> {
        let state = self.session.state.lock();
        if state.halted(self.run, self.path.phase, at_wait) {
            Err(Fault::Interrupted)
        } else {
            Ok(())
        }
    }

    /// Whether waits and loops should end without ending the phase.
    fn is_hurried(&self) -> bool {
        let state = self.session.state.lock();
        state.is_hurried(self.run, self.path.phase)
    }

    /// A wait that a release ends.
    fn sleep(&self, duration: Duration) -> Result<(), Fault> {
        self.sleep_until(duration, true)
    }

    fn sleep_until(&self, duration: Duration, at_wait: bool) -> Result<(), Fault> {
        if duration.is_zero() {
            return self.check(false);
        }
        self.check(at_wait)?;
        let waiter = PhaseWaiter {
            session: self.session,
            run: self.run,
            phase: self.path.phase,
            at_wait,
        };
        self.inner.clock.sleep(duration, &Interrupt::new(&waiter));
        self.check(at_wait)
    }

    fn report_step(&mut self) {
        let now = self.inner.clock.now();
        if self.steps >= STEPS_IN_FULL && now < self.last_step + STEP_INTERVAL {
            return;
        }
        self.steps = self.steps.saturating_add(1);
        self.last_step = now;
        self.publish(MacroEvent::Step {
            id: self.session.id.clone(),
            run: self.number,
            path: self.path.clone(),
        });
    }

    fn report_failure(&mut self, error: ActionError) {
        if !self.failed.insert(self.path.clone()) {
            return;
        }
        log::warn!("macro {}, {}: {error}", self.session.id, self.path);
        self.publish(MacroEvent::Error {
            id: self.session.id.clone(),
            run: self.number,
            path: Some(self.path.clone()),
            error,
        });
    }

    fn publish(&self, event: MacroEvent) {
        self.inner.events.publish(event);
    }
}
