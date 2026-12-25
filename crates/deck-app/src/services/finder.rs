//! The search engine of the command palette: programs, commands, settings, the web, calculations
//! and what extensions add. The palette's window shows it through
//! [`EngineModel`](crate::palette::EngineModel).

use super::Extensions;
use super::keybindings::Bindings;
use super::state::lock;
use deck_core::command::CommandRegistry;
use deck_core::settings::SettingsStore;
use deck_math::{Evaluation, Kind, Session, Value};
use deck_palette::open::Opener;
use deck_palette::providers::{CalcResult, Calculator as Calculates};
use deck_palette::{Palette, PaletteDeps};
use std::sync::{Arc, Mutex};

/// The calculator, which remembers its last answer ("ans") and variables ("x = 5") until the
/// application quits. Clones share the memory.
#[derive(Clone, Default)]
pub struct Calculator(Arc<Mutex<Session>>);

impl Calculator {
    /// What `text` comes to, or `None` if it is not a calculation. Nothing is remembered.
    pub fn preview(&self, text: &str) -> Option<Evaluation> {
        let session = lock(&self.0);
        (session.is_math_like(text))
            .then(|| session.preview(text).ok())
            .flatten()
    }

    /// Remembers this result as the last answer, because the user took it. Give it what
    /// [`Self::preview`] returned when the result was shown, and once: calculated again, "ans * 2"
    /// is something else.
    pub fn commit(&self, result: &Evaluation) {
        lock(&self.0).commit(result);
    }

    /// Changes how it calculates: degrees, separators, exchange rates.
    pub fn configure(&self, change: impl FnOnce(&mut Session)) {
        change(&mut lock(&self.0));
    }
}

impl Calculates for Calculator {
    fn evaluate(&self, text: &str) -> Option<CalcResult> {
        let result = self.preview(text)?;
        let mut alternatives = Vec::new();
        if let (Kind::Number | Kind::Radix(_), Value::Number(number)) = (result.kind, &result.value)
            && let Some(whole) = number.as_int()
            && let Ok(whole) = u128::try_from(whole)
            && whole > 9
        {
            for (name, text) in [
                ("Decimal", whole.to_string()),
                ("Hexadecimal", format!("{whole:#x}")),
                ("Binary", format!("{whole:#b}")),
                ("Octal", format!("{whole:#o}")),
            ] {
                if text != result.copy_text {
                    alternatives.push((name.to_owned(), text));
                }
            }
        }
        Some(CalcResult {
            display: result.formatted,
            copy: result.copy_text,
            expression: String::new(),
            alternatives,
        })
    }
}

/// The search engine and its calculator. Clones share them; any thread may use it.
#[derive(Clone)]
pub struct Finder {
    engine: Palette,
    calculator: Calculator,
    opener: Arc<dyn Opener>,
}

impl Finder {
    pub(super) fn new(mut deps: PaletteDeps, extensions: &Extensions) -> Self {
        let calculator = Calculator::default();
        let settings: SettingsStore = deps.settings.clone();
        let commands: CommandRegistry = deps.commands.clone();
        let opener = deps.opener.clone();
        deps = deps
            .with_calculator(Arc::new(calculator.clone()))
            .with_shortcuts(Arc::new(move |id| {
                let command = commands.get(id.as_str())?;
                Bindings::load(&settings).of(&command)
            }));
        let engine = Palette::new(deps);
        engine.add_stream_provider(extensions.palette_rows());
        Self {
            engine,
            calculator,
            opener,
        }
    }

    /// The engine: query it, add providers to it, look at programs and browsers.
    pub fn engine(&self) -> &Palette {
        &self.engine
    }

    /// The calculator behind the palette, for other fields that take calculations.
    pub fn calculator(&self) -> &Calculator {
        &self.calculator
    }

    /// Opens addresses, files and programs. It starts other processes, so not on the main thread.
    pub fn opener(&self) -> &Arc<dyn Opener> {
        &self.opener
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calculator_remembers_what_was_taken() {
        let calculator = Calculator::default();
        let show = |text| calculator.evaluate(text).map(|result| result.copy);
        assert_eq!(show("2+2"), Some("4".into()));
        assert_eq!(show("firefox"), None);
        assert_eq!(show("ans * 10"), None, "seeing a result is not taking it");
        let commit = |text| calculator.commit(&calculator.preview(text).unwrap());
        commit("2+2");
        assert_eq!(show("ans * 10"), Some("40".into()));
        commit("size = 12");
        assert_eq!(show("size / 3"), Some("4".into()));
    }

    #[test]
    fn whole_numbers_come_in_other_bases() {
        let result = Calculator::default().evaluate("200 + 55").unwrap();
        assert!(
            result
                .alternatives
                .contains(&("Hexadecimal".into(), "0xff".into()))
        );
        assert!(
            Calculator::default()
                .evaluate("1 + 2")
                .unwrap()
                .alternatives
                .is_empty()
        );
    }
}
