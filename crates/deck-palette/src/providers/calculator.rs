use crate::item::{Action, Icon, Item, ItemAction, Section};
use crate::provider::{Provider, Sink};
use crate::query::{Query, Route, with_prefix};
use std::sync::Arc;

/// The answer to a calculation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CalcResult {
    /// The result as shown, such as "1,234.5 km".
    pub display: String,
    /// The result as copied, such as "1234.5".
    pub copy: String,
    /// How the calculator read the input, such as "5 miles in kilometers"; may be empty.
    pub expression: String,
    /// Other forms of the result, as (what, value), such as ("Hexadecimal", "0xff").
    pub alternatives: Vec<(String, String)>,
}

/// Evaluates expressions. The application implements it with `deck-math`.
pub trait Calculator: Send + Sync {
    /// The result, or `None` if the text is not a calculation. It is asked for everything the user
    /// types, so words must not be an error, and it must be fast.
    fn evaluate(&self, text: &str) -> Option<CalcResult>;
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
        matches!(query.route(), Route::Root | Route::Calculator) && !query.text().is_empty()
    }

    fn query(&self, query: &Query, sink: &mut Sink) {
        let text = query.text();
        let Some(result) = self.calculator.evaluate(text) else {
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
        let next = match query.route() {
            Route::Calculator => {
                with_prefix(&query.config().settings.calculator_prefix, &result.copy)
            }
            _ => result.copy,
        };
        item = item.with_action(ItemAction::new(
            "Continue with Result",
            Action::SetQuery(next),
        ));
        for (what, value) in result.alternatives {
            item = item.with_action(copy(format!("Copy {what} ({value})"), value));
        }
        sink.push(item);
    }
}
