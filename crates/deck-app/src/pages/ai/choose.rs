//! Choosing a provider or a model for a conversation: what the [`Picker`] lists, and what a choice
//! does.

use super::hub::{Hub, Models, Place, ProviderInfo, State};
use super::picker::{Choice, Picker};
use super::session::Session;
use deck_ai::ModelInfo;
use gpui_kit::*;

/// What is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Who answers.
    Provider,
    /// With which model.
    Model,
}

/// The id of the row that leaves the model to the provider.
const DEFAULT: &str = "";

/// The providers to choose from: those that can answer first. Those that are turned off are left
/// out.
pub(super) fn providers(hub: &Hub) -> Vec<Choice> {
    let choice = |provider: &ProviderInfo| Choice {
        id: provider.id().to_owned().into(),
        title: provider.title(),
        // The host says enough about a server.
        detail: match provider.status().split_once("://") {
            Some((_, rest)) => rest.split('/').next().unwrap_or(rest).to_owned().into(),
            None => provider.status(),
        },
        icon: provider.icon(),
        dim: !provider.is_ready(),
    };
    let ready = hub.providers().iter().filter(|p| p.is_ready());
    let missing = hub
        .providers()
        .iter()
        .filter(|p| matches!(p.state, State::Missing { .. }));
    ready.chain(missing).map(choice).collect()
}

/// The models to choose from, a note, and whether more may come.
pub(super) fn models(hub: &Hub, provider: &str) -> (Vec<Choice>, Option<SharedString>, bool) {
    let default = hub.default_model(provider);
    let mut choices = vec![Choice {
        id: DEFAULT.into(),
        title: "Default model".into(),
        detail: default,
        icon: "circle-dot",
        dim: false,
    }];
    let (listed, note, busy): (&[ModelInfo], _, _) = match hub.models(provider) {
        Some(Models::Ready(models)) if models.is_empty() => (
            &[],
            Some("This provider does not list its models. Type the name of one.".into()),
            false,
        ),
        Some(Models::Ready(models)) => (models, None, false),
        Some(Models::Failed(why)) => (
            &[],
            Some(format!("{why}. Type the name of a model.").into()),
            false,
        ),
        Some(Models::Loading) => (&[], None, true),
        None => (&[], None, false),
    };
    choices.extend(listed.iter().map(|model| Choice {
        id: model.id.clone().into(),
        title: model.name.clone().into(),
        detail: SharedString::default(),
        icon: "box",
        dim: false,
    }));
    (choices, note, busy)
}

/// Opens the list for a conversation.
pub fn open(
    kind: Kind,
    hub: &Entity<Hub>,
    session: &Entity<Session>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Picker> {
    let provider = session.read(cx).provider();
    let picker = match kind {
        Kind::Provider => {
            let choices = providers(hub.read(cx));
            let current = provider.map(Into::into);
            cx.new(|cx| {
                let hint = "Search providers";
                Picker::new("Provider", hint, choices, current, false, window, cx)
            })
        }
        Kind::Model => {
            let provider = provider.unwrap_or_default();
            hub.update(cx, |hub, cx| hub.load_models(&provider, cx));
            let model = session.read(cx).conversation().model.clone();
            let current = model.unwrap_or_else(|| DEFAULT.to_owned());
            cx.new(|cx| {
                let hint = "Search or type a model";
                Picker::new(
                    "Model",
                    hint,
                    Vec::new(),
                    Some(current.into()),
                    true,
                    window,
                    cx,
                )
            })
        }
    };
    refresh(kind, &picker, hub, session, cx);
    picker
}

/// Brings an open list up to date, when the hub has news.
pub fn refresh(
    kind: Kind,
    picker: &Entity<Picker>,
    hub: &Entity<Hub>,
    session: &Entity<Session>,
    cx: &mut App,
) {
    let (choices, note, busy) = match kind {
        Kind::Provider => (providers(hub.read(cx)), None, false),
        Kind::Model => models(
            hub.read(cx),
            &session.read(cx).provider().unwrap_or_default(),
        ),
    };
    picker.update(cx, |picker, cx| picker.set_choices(choices, note, busy, cx));
}

/// Does what was chosen. False if the provider is not ready: then the page shows what is missing.
pub fn apply(
    kind: Kind,
    id: &str,
    hub: &Entity<Hub>,
    session: &Entity<Session>,
    cx: &mut App,
) -> bool {
    match kind {
        Kind::Provider => {
            let ready = hub.read(cx).provider(id).is_none_or(ProviderInfo::is_ready);
            if !ready {
                hub.update(cx, |hub, cx| {
                    hub.go(Place::Providers(Some(id.to_owned())), cx);
                });
                return false;
            }
            session.update(cx, |session, cx| {
                // The model belonged to the other provider.
                if session.provider().as_deref() != Some(id) {
                    session.choose(id.to_owned(), None, cx);
                }
            });
        }
        Kind::Model => session.update(cx, |session, cx| {
            if let Some(provider) = session.provider() {
                session.choose(provider, Some(id.to_owned()), cx);
            }
        }),
    }
    true
}

/// The name of the provider of a conversation, and of its model.
pub fn labels(hub: &Hub, session: &Session) -> (SharedString, SharedString) {
    let Some(id) = session.provider() else {
        return ("Choose a provider".into(), SharedString::default());
    };
    let name = hub
        .provider(&id)
        .map_or_else(|| id.clone().into(), ProviderInfo::title);
    let model = match &session.conversation().model {
        Some(model) => model.clone().into(),
        None => hub.default_model(&id),
    };
    let model = if model.is_empty() {
        "Default model".into()
    } else {
        model
    };
    (name, model)
}
