use crate::item::{Accessory, Action, Icon, Item, ItemAction, Section};
use crate::provider::{Provider, Sink};
use crate::query::{Query, Route};
use std::sync::Arc;

/// The answer to a calculation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalcResult {
    /// The result as shown, such as "1,234.5 km".
    pub display: String,
    /// The result as copied, such as "1234.5".
    pub copy: String,
    /// The result as it has to be typed to go on calculating with it, if that is not `copy`, which has a decimal
    /// point whatever the user writes; may be empty.
    pub typed: String,
    /// How the calculator read the input, such as "5 miles in kilometers"; may be empty.
    pub expression: String,
    /// Other forms of the result, as (what, value), such as ("Hexadecimal", "0xff").
    pub alternatives: Vec<(String, String)>,
    /// Something to know about the result, such as how old an exchange rate is; may be empty.
    pub note: String,
}

/// Why a calculation has no result, and what helps.
#[derive(Debug, Clone, PartialEq)]
pub struct CalcProblem {
    /// What is wrong, such as "Exchange rates are off".
    pub reason: String,
    /// More about it; may be empty.
    pub detail: String,
    /// What Enter does about it.
    pub fix: ItemAction,
}

/// The id of the row that shows, while nothing is typed, that the palette calculates.
pub const CALCULATION_EXAMPLE: &str = "calculator:example";
const EXAMPLE: &str = "26.2 mi to km";

/// Evaluates expressions. The application implements it with `deck-math`.
pub trait Calculator: Send + Sync {
    /// The result, or `None` if the text is not a calculation. It is asked for everything the user
    /// types, so words must not be an error, and it must be fast.
    fn evaluate(&self, text: &str) -> Option<CalcResult>;

    /// Why something that is a calculation has no result, if the user can do something about it.
    /// It is only asked when there is none. A mistake in what is typed is no reason: they are
    /// still typing.
    fn problem(&self, text: &str) -> Option<CalcProblem> {
        let _ = text;
        None
    }
}

/// Shows the result of a calculation on top.
pub struct CalculatorProvider {
    calculator: Arc<dyn Calculator>,
}

impl CalculatorProvider {
    /// A provider that asks `calculator`.
    pub fn new(calculator: Arc<dyn Calculator>) -> Self {
        Self { calculator }
    }
}

impl Provider for CalculatorProvider {
    fn id(&self) -> &str {
        super::CALCULATOR
    }

    fn title(&self) -> &str {
        "Calculator"
    }

    fn accepts(&self, query: &Query) -> bool {
        matches!(query.route(), Route::Root | Route::Calculator)
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        let text = query.text();
        if text.is_empty() {
            if *query.route() == Route::Root {
                let try_it = ItemAction::new("Try It", Action::SetQuery(EXAMPLE.into()));
                sink.push(
                    Item::new(CALCULATION_EXAMPLE, EXAMPLE, Section::Suggestions, try_it)
                        .with_subtitle("Type a calculation to see its result")
                        .with_icon(Icon::symbol("calculator"))
                        .untracked(),
                );
            }
            return;
        }
        let Some(result) = self.calculator.evaluate(text) else {
            // Nothing in it is a result, so nothing in it can be copied.
            let problem = self.calculator.problem(text).map(|problem| {
                Item::new(
                    "calculator:problem",
                    problem.reason,
                    Section::Answer,
                    problem.fix,
                )
                .with_detail(problem.detail)
                .with_icon(Icon::symbol("calculator"))
                .untracked()
            });
            sink.extend(problem);
            return;
        };
        // Among other rows, "42 = 42" is noise.
        if *query.route() == Route::Root && (result.copy == text || result.display == text) {
            return;
        }
        let expression = if result.expression.is_empty() {
            text.to_owned()
        } else {
            result.expression
        };
        let copy = |title: String, text: String| ItemAction::new(title, Action::CopyText(text));
        let primary = copy("Copy Result".into(), result.copy.clone());
        let mut item = Item::new(
            "calculator:result",
            result.display,
            Section::Answer,
            primary,
        )
        .with_subtitle(expression.clone())
        .with_icon(Icon::symbol("calculator"))
        .with_action(copy(
            "Copy Calculation".into(),
            format!("{expression} = {}", result.copy),
        ))
        .untracked();
        if !result.note.is_empty() {
            item = item.with_accessory(Accessory::Text(result.note));
        }
        let typed = match result.typed.is_empty() {
            true => &result.copy,
            false => &result.typed,
        };
        item = item.with_action(ItemAction::new(
            "Continue with Result",
            Action::SetQuery(query.edited(typed)),
        ));
        for (what, value) in result.alternatives {
            item = item.with_action(copy(format!("Copy {what} ({value})"), value));
        }
        sink.push(item);
    }
}
