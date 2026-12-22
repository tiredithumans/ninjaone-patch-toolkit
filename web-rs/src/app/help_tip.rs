//! The definitions behind a dotted underline or an "exploited" chip, for a keyboard
//! and a touch screen. A mouse reads them as the element's `title`, which neither of
//! the other two can open.
//!
//! One box for the whole app, drawn over everything, rather than one per element: a
//! box inside a table is clipped by the table's own scroll area. An element opts in
//! with `data-help`; a button that holds one (a sorting header) shows it on focus.

use leptos::prelude::*;
use leptos::web_sys::{Element, EventTarget};
use wasm_bindgen::{JsCast, JsValue};

use super::util;

/// A term whose definition is its tooltip: a button, so it takes the focus and the
/// tap that show it. `aria-description` says it to a screen reader without either.
#[component]
pub(crate) fn HelpTerm(#[prop(into)] label: String, help: &'static str) -> impl IntoView {
    view! {
        <button type="button" class="col-help" title=help data-help=help aria-description=help>
            {label}
        </button>
    }
}

/// The box itself. Mounted once, at the app's root.
#[component]
pub(crate) fn HelpTip() -> impl IntoView {
    // The definition and where its box goes.
    let tip = RwSignal::new(None::<(String, String)>);
    // Counts what has been asked for since, so a box still waiting for its frame is
    // dropped once the focus has moved on.
    let asked = StoredValue::new(0u32);
    let hide = move || {
        asked.update_value(|n| *n = n.wrapping_add(1));
        if tip.with_untracked(Option::is_some) {
            tip.set(None);
        }
    };
    let show = move |el: Element| {
        let Some(text) = el.get_attribute("data-help").filter(|t| !t.is_empty()) else {
            return;
        };
        // A frame later: the browser may still have to scroll the focused element
        // into view, and the box goes where it ends up.
        asked.update_value(|n| *n = n.wrapping_add(1));
        let mine = asked.get_value();
        request_animation_frame(move || {
            if asked.get_value() != mine || !el.is_connected() {
                return;
            }
            let rect = el.get_bounding_client_rect();
            let side = |v: Result<JsValue, JsValue>| v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
            let style = util::help_tip_style(
                rect.left(),
                rect.top(),
                rect.bottom(),
                side(window().inner_width()),
                side(window().inner_height()),
            );
            tip.set(Some((text, style)));
        });
    };

    window_event_listener(leptos::ev::focusin, move |ev| {
        // A press focuses too, on some platforms; a mouse has the `title`.
        let Some(el) =
            element(ev.target()).filter(|e| e.matches(":focus-visible").unwrap_or(false))
        else {
            return;
        };
        hide();
        if let Some(source) = help_of(&el) {
            show(source);
        }
    });
    window_event_listener(leptos::ev::focusout, move |_| hide());
    window_event_listener(leptos::ev::pointerdown, move |_| hide());
    window_event_listener(leptos::ev::wheel, move |_| hide());
    window_event_listener(leptos::ev::touchmove, move |_| hide());
    window_event_listener(leptos::ev::resize, move |_| hide());
    window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape" {
            hide();
        }
    });
    window_event_listener(leptos::ev::click, move |ev| {
        let Some(source) = element(ev.target()).and_then(|e| closest(&e, "[data-help]")) else {
            return;
        };
        // A tap, or any press on a button that is there only to explain itself. A
        // mouse click on a sorting header sorts, with the `title` already on screen.
        let touch = js_sys::Reflect::get(&ev, &JsValue::from_str("pointerType"))
            .ok()
            .and_then(|t| t.as_string())
            .is_some_and(|t| t == "touch");
        if touch || source.tag_name() == "BUTTON" {
            show(source);
        }
    });

    move || {
        tip.get().map(|(text, style)| {
            view! {
                <div class="help-tip" role="tooltip" style=style>
                    {text}
                </div>
            }
        })
    }
}

fn element(target: Option<EventTarget>) -> Option<Element> {
    target.and_then(|t| t.dyn_into::<Element>().ok())
}

fn closest(el: &Element, selector: &str) -> Option<Element> {
    el.closest(selector).ok().flatten()
}

/// The element whose definition the focused one stands for: itself, or the term
/// inside a focused button.
fn help_of(focused: &Element) -> Option<Element> {
    closest(focused, "[data-help]").or_else(|| {
        (focused.tag_name() == "BUTTON")
            .then(|| focused.query_selector("[data-help]").ok().flatten())
            .flatten()
    })
}
