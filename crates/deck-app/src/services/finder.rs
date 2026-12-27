//! The search engine of the command palette: programs, commands, settings, the web, calculations
//! and what extensions add. The palette's window shows it through
//! [`EngineModel`](crate::palette::EngineModel).

use super::keybindings::Bindings;
use super::layouts::shortcut_setting;
use super::rates::{ExchangeRates, Standing};
use super::state::lock;
use super::{Extensions, sentence};
use deck_core::command::CommandRegistry;
use deck_core::paths::Paths;
use deck_core::settings::{Section, SettingDescriptor, SettingKind, SettingsStore};
use deck_math::{
    AngleMode, Category, Evaluation, Kind, MathError, MathErrorKind, NumberFormat, RateProvider,
    Session, Value,
};
use deck_palette::open::Opener;
use deck_palette::providers::{
    CALCULATION_EXAMPLE, CalcProblem, CalcResult, Calculator as Calculates,
};
use deck_palette::{Action, ItemAction, Palette, PaletteDeps, Start, View};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, OnceLock};

/// Settings section "calculator".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalculatorSettings {
    /// What plain numbers are in trigonometry.
    pub angles: Angles,
    /// The separators of a result.
    pub number_format: NumberStyle,
    /// Whether exchange rates may be fetched, which asks a server of the European Central Bank.
    pub exchange_rates: bool,
}

/// See [`CalculatorSettings::angles`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Angles {
    /// `sin(pi / 2)` is 1.
    #[default]
    Radians,
    /// `sin(90)` is 1.
    Degrees,
}

/// See [`CalculatorSettings::number_format`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NumberStyle {
    /// 1,234.5
    #[default]
    CommaPoint,
    /// 1.234,5
    PointComma,
    /// 1 234,5
    SpaceComma,
    /// 1234.5
    Plain,
}

impl NumberStyle {
    const fn format(self) -> NumberFormat {
        let (group_separator, decimal_separator) = match self {
            Self::CommaPoint => (Some(','), '.'),
            Self::PointComma => (Some('.'), ','),
            // One that does not break the line.
            Self::SpaceComma => (Some('\u{a0}'), ','),
            Self::Plain => (None, '.'),
        };
        NumberFormat {
            group_separator,
            decimal_separator,
        }
    }
}

#[expect(
    clippy::derivable_impls,
    reason = "says that nothing is fetched unless the user agrees"
)]
impl Default for CalculatorSettings {
    fn default() -> Self {
        Self {
            angles: Angles::default(),
            number_format: NumberStyle::default(),
            exchange_rates: false,
        }
    }
}

/// The id of [`CalculatorSettings::exchange_rates`].
const EXCHANGE_RATES: &str = "calculator.exchange_rates";

impl Section for CalculatorSettings {
    const NAME: &'static str = "calculator";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        vec![
            new(
                "angles",
                "Angles",
                SettingKind::choice([("radians", "Radians"), ("degrees", "Degrees")]),
            )
            .with_description(
                "What 30 means in sin(30). With a unit, as in sin(30\u{b0}), both work.",
            )
            .with_keywords(["trigonometry", "sin", "cos", "math"]),
            new(
                "number_format",
                "Number format",
                SettingKind::choice([
                    ("comma_point", "1,234.5"),
                    ("point_comma", "1.234,5"),
                    ("space_comma", "1 234,5"),
                    ("plain", "1234.5"),
                ]),
            )
            .with_description("How results are shown. A copied result is always like 1234.5.")
            .with_keywords(["separator", "decimal", "thousands"]),
            new("exchange_rates", "Exchange rates", SettingKind::Toggle)
                .with_description(
                    "To convert money, download the daily rates of the European Central Bank \
                     (ecb.europa.eu), at most twice a day. What you type is not sent.",
                )
                .with_keywords(["currency", "money", "dollar", "euro", "network", "privacy"]),
        ]
    }
}

/// Where the calculator has its settings and rates from.
struct Source {
    settings: SettingsStore,
    rates: ExchangeRates,
    /// What the session was set up with last.
    applied: Mutex<Option<(CalculatorSettings, Standing)>>,
    /// Shows the results again, once there is a palette.
    show_again: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// The calculator, which remembers its last answer ("ans") and variables ("x = 5") until the
/// application quits. Clones share the memory.
#[derive(Clone, Default)]
pub struct Calculator {
    session: Arc<Mutex<Session>>,
    source: Option<Arc<Source>>,
}

impl Calculator {
    /// A calculator that follows [`CalculatorSettings`].
    fn with_settings(settings: SettingsStore, rates: ExchangeRates) -> Self {
        Self {
            session: Arc::default(),
            source: Some(Arc::new(Source {
                settings,
                rates,
                applied: Mutex::default(),
                show_again: OnceLock::new(),
            })),
        }
    }

    /// What `text` comes to, or `None` if it is not a calculation. Nothing is remembered.
    pub fn preview(&self, text: &str) -> Option<Evaluation> {
        self.calculate(text)?.ok()
    }

    /// `None` if it does not look like a calculation.
    fn calculate(&self, text: &str) -> Option<Result<Evaluation, MathError>> {
        self.follow_settings();
        let session = lock(&self.session);
        (session.is_math_like(text)).then(|| session.preview(text))
    }

    fn follow_settings(&self) {
        let Some(source) = &self.source else {
            return;
        };
        let wanted = (
            source.settings.get::<CalculatorSettings>(),
            source.rates.standing(),
        );
        let mut applied = lock(&source.applied);
        if applied.as_ref() == Some(&wanted) {
            return;
        }
        let rates = (wanted.0.exchange_rates)
            .then(|| source.rates.table())
            .flatten();
        let mut session = lock(&self.session);
        session.set_angle_mode(match wanted.0.angles {
            Angles::Radians => AngleMode::Radians,
            Angles::Degrees => AngleMode::Degrees,
        });
        session.set_number_format(wanted.0.number_format.format());
        session.set_rates(rates.map(|table| Arc::new(table) as Arc<dyn RateProvider>));
        *applied = Some(wanted);
    }

    /// Whether `text` converts money, which takes rates.
    fn needs_rates(&self, text: &str) -> bool {
        let mut session = lock(&self.session).clone();
        session.set_rates(None);
        let result = session.preview(text);
        result.is_err_and(|error| error.kind == MathErrorKind::NoRate)
    }

    /// Sees to it that the rates are there and of today, if the user allows that.
    fn refresh_rates(&self) {
        let Some(source) = &self.source else {
            return;
        };
        if !source.settings.get::<CalculatorSettings>().exchange_rates {
            return;
        }
        let weak = Arc::downgrade(source);
        source.rates.refresh(move || {
            let source = weak.upgrade();
            if let Some(show) = source.as_ref().and_then(|source| source.show_again.get()) {
                show();
            }
        });
        // They may have come from the file.
        self.follow_settings();
    }

    /// Remembers this result as the last answer, because the user took it. Give it what
    /// [`Self::preview`] returned when the result was shown, and once: calculated again, "ans * 2"
    /// is something else.
    pub fn commit(&self, result: &Evaluation) {
        lock(&self.session).commit(result);
    }
}

impl Calculates for Calculator {
    fn evaluate(&self, text: &str) -> Option<CalcResult> {
        let mut result = self.preview(text);
        let mut note = String::new();
        if self.needs_rates_in(text, result.as_ref()) {
            self.refresh_rates();
            result = result.or_else(|| self.preview(text));
            let standing = self.source.as_ref().map(|source| source.rates.standing());
            if let Some(Standing::Of(date)) = standing {
                note = format!("Rates of {date}");
            }
        }
        let result = result?;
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
            note,
        })
    }

    fn problem(&self, text: &str) -> Option<CalcProblem> {
        let error = self.calculate(text)?.err()?;
        if error.kind != MathErrorKind::NoRate {
            return None;
        }
        let source = self.source.as_ref()?;
        let open = ItemAction::new(
            "Open in Settings",
            Action::PushView(View::Settings {
                focus: Some(EXCHANGE_RATES.into()),
            }),
        );
        let problem = |reason: &str, detail: String, fix| CalcProblem {
            reason: reason.to_owned(),
            detail,
            fix,
        };
        if !source.settings.get::<CalculatorSettings>().exchange_rates {
            let turn_on = Action::SetSetting {
                id: EXCHANGE_RATES.into(),
                value: true.into(),
            };
            return Some(problem(
                "Exchange rates are off",
                "Download the daily rates of the European Central Bank".into(),
                ItemAction::new("Turn On", turn_on),
            ));
        }
        Some(match source.rates.standing() {
            Standing::Fetching => problem(
                "Getting exchange rates\u{2026}",
                "From the European Central Bank".into(),
                open,
            ),
            Standing::Failed(error) => {
                problem("Exchange rates are not available", sentence(&error), open)
            }
            Standing::Of(_) => problem(
                sentence(&error.message).trim_end_matches('.'),
                "The European Central Bank does not publish it".into(),
                open,
            ),
        })
    }
}

impl Calculator {
    /// [`Self::needs_rates`], asked only of what may.
    fn needs_rates_in(&self, text: &str, result: Option<&Evaluation>) -> bool {
        result.is_none_or(|result| result.kind == Kind::Quantity(Category::Currency))
            && lock(&self.session).is_math_like(text)
            && self.needs_rates(text)
    }
}

/// What the palette offers before anything is typed: what the application is for, then its pages.
/// The voices are too many to list; their page has them, and so has a search.
fn start() -> Start {
    let commands = |ids: &[&str]| ids.iter().map(|id| format!("command:{id}")).collect();
    let mut suggested: Vec<String> = commands(&[
        "recorder.start",
        "soundboard.open",
        "macros.open",
        "ai.ask",
        "microphone.toggle_mute",
        crate::commands::OPEN_SETTINGS,
    ]);
    suggested.push(CALCULATION_EXAMPLE.into());
    let pages = crate::pages::all().iter();
    Start {
        suggested,
        first: pages
            .map(|page| format!("command:{}.open", page.id))
            .collect(),
        unlisted: commands(&["voice.set."]),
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
    pub(super) fn new(mut deps: PaletteDeps, extensions: &Extensions, paths: &Paths) -> Self {
        let settings: SettingsStore = deps.settings.clone();
        let rates = paths.cache_dir.join("palette/exchange-rates.json");
        let rates = ExchangeRates::new(rates, deps.fetch.clone());
        let calculator = Calculator::with_settings(settings.clone(), rates);
        deps.start = start();
        deps.more_settings = vec![shortcut_setting()];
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
        if let Some(source) = &calculator.source {
            // It was made a moment ago, so nobody has set it.
            let _ = source.show_again.set(Box::new(engine.show_again()));
        }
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
    use super::super::rates::tests::Bank;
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

    fn calculator(bank: Bank) -> (Calculator, SettingsStore, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        let settings = SettingsStore::in_memory();
        settings.register::<CalculatorSettings>();
        let file = folder.path().join("rates.json");
        let rates = ExchangeRates::new(file, Some(Arc::new(bank)));
        let calculator = Calculator::with_settings(settings.clone(), rates);
        (calculator, settings, folder)
    }

    #[test]
    fn the_calculator_follows_its_settings() {
        let (calculator, settings, _folder) = calculator(Bank::default());
        let show = |text| calculator.evaluate(text).unwrap().display;
        assert_eq!(show("1000 * 1.5"), "1,500");
        assert!(show("sin(90)").starts_with("0.8939966"));
        settings.set_value("calculator.angles", "degrees").unwrap();
        assert_eq!(show("sin(90)"), "1");
        for (style, shown) in [
            ("point_comma", "1.500,5"),
            ("space_comma", "1\u{a0}500,5"),
            ("plain", "1500.5"),
        ] {
            (settings.set_value("calculator.number_format", style)).unwrap();
            assert_eq!(show("1000 * 1.5 + 0.5"), shown);
        }
    }

    #[test]
    fn money_takes_rates_which_the_user_has_to_allow() {
        let bank = Arc::new(Bank::default());
        let folder = tempfile::tempdir().unwrap();
        let settings = SettingsStore::in_memory();
        settings.register::<CalculatorSettings>();
        let rates = ExchangeRates::new(folder.path().join("rates.json"), Some(bank.clone()));
        let calculator = Calculator::with_settings(settings.clone(), rates);
        let (changed, change) = deck_core::flume::unbounded();
        let source = calculator.source.as_ref().unwrap();
        let show = Box::new(move || {
            let _ = changed.send(());
        });
        assert!(source.show_again.set(show).is_ok());

        assert!(calculator.evaluate("100 EUR to USD").is_none());
        let problem = calculator.problem("100 EUR to USD").unwrap();
        assert_eq!(problem.reason, "Exchange rates are off");
        assert_eq!(bank.asked(), 0, "nothing is fetched without permission");
        assert!(calculator.problem("2 + 2").is_none());
        assert!(calculator.problem("5 km to kg").is_none());

        settings.set_value(EXCHANGE_RATES, true).unwrap();
        calculator.evaluate("2 + 2").unwrap();
        assert_eq!(bank.asked(), 0, "nor before they are needed");
        calculator.evaluate("100 EUR to USD");
        change
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        let result = calculator.evaluate("100 EUR to USD").unwrap();
        assert!(result.display.contains("125"), "{}", result.display);
        assert_eq!(result.note, "Rates of 2026-12-24");
        assert_eq!(calculator.evaluate("2 + 2").unwrap().note, "");
        assert_eq!(bank.asked(), 1);
        let problem = calculator.problem("100 EUR to UAH").unwrap();
        assert!(problem.detail.contains("does not publish"), "{problem:?}");

        settings.set_value(EXCHANGE_RATES, false).unwrap();
        assert!(calculator.evaluate("100 EUR to USD").is_none());
    }

    #[test]
    fn without_a_network_the_calculator_says_so() {
        let (calculator, settings, _folder) = calculator(Bank {
            is_down: true,
            ..Bank::default()
        });
        settings.set_value(EXCHANGE_RATES, true).unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            assert!(calculator.evaluate("1 EUR to USD").is_none());
            let problem = calculator.problem("1 EUR to USD").unwrap();
            if problem.reason == "Exchange rates are not available" {
                assert_eq!(problem.detail, "No route to host.");
                return;
            }
            assert!(std::time::Instant::now() < until, "{problem:?}");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}
