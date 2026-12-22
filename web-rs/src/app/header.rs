//! The top bar: what the app is connected to, the run controls, and the menus for
//! everything an operator needs only now and then (exports, the account, theme and
//! view links). It used to be four stacked panels — header, Filters, a run bar
//! wrapping onto two rows, and a view-link row — that pushed the first result row
//! below the fold of the default window.

use leptos::task::spawn_local;

use super::controls::{ExportMenu, QueryProgressLine, RunControls};
use super::menu::MenuButton;
use super::*;

#[component]
pub(crate) fn Header() -> impl IntoView {
    let state = expect_context::<AppState>();
    let instance = move || {
        state
            .session
            .auth
            .get()
            .map(|a| a.instance_base_url)
            .unwrap_or_default()
    };

    view! {
        <header class="topbar">
            <div class="brand">
                <span class="logo" aria-hidden="true">"◆"</span>
                <div>
                    <h1>"NinjaOne Patch Toolkit"</h1>
                    <p class="subtitle">{instance}</p>
                </div>
            </div>
            <RunControls/>
            <div class="actions">
                <ExportMenu/>
                <Show when=move || state.session.web_mode.get()>
                    <span class="pill pill-demo">"Demo"</span>
                    <a
                        class="btn btn-primary"
                        href=RELEASES_URL
                        target="_blank"
                        rel="noreferrer"
                    >
                        "Get the app ↗"
                    </a>
                </Show>
                <Show when=move || !state.session.web_mode.get()>
                    <UpdateBadge/>
                    <button
                        class="btn"
                        // It opens a dialog; it is not a toggle that stays pressed.
                        aria-haspopup="dialog"
                        on:click=move |_| state.ui.show_settings.update(|s| *s = !*s)
                    >
                        "Settings"
                    </button>
                    <Account/>
                </Show>
                <MoreMenu/>
            </div>
            <QueryProgressLine/>
        </header>
    }
}

/// "Update available" in the top bar once a check has found one; a click opens the
/// update dialog (`UpdateSplash`). The launch check used to open that dialog itself,
/// over a window the operator had opened to do something else.
#[component]
fn UpdateBadge() -> impl IntoView {
    let state = expect_context::<AppState>();
    move || {
        state.updates.available.get().map(|info| {
            let title = format!(
                "Version {} is available (you're on {}). Click for what's new and to install it.",
                info.version, info.current_version,
            );
            view! {
                <button
                    type="button"
                    class="btn btn-update"
                    aria-haspopup="dialog"
                    title=title
                    on:click=move |_| state.updates.update.set(Some(info.clone()))
                >
                    "Update available"
                </button>
            }
        })
    }
}

/// Signed out: the Sign in button. Signed in: one control saying so, whose menu
/// holds Sign out — the status pill and the button beside it said the same thing
/// twice.
#[component]
fn Account() -> impl IntoView {
    let state = expect_context::<AppState>();
    // Signing out stops this app tracking jobs it dispatched (the updater refuses
    // outright in the same situation), so with jobs in flight the first click only
    // says so and the second signs out. So do the devices of a batch still being
    // sent, which have no job yet and would be skipped.
    let armed = RwSignal::new(false);
    let warning = move || {
        util::sign_out_warning(
            state.actions.jobs.with(|j| util::jobs_in_flight(j)),
            state.sending(),
        )
    };
    let sign_out = move |_| {
        if warning().is_some() && !armed.get_untracked() {
            armed.set(true);
            return;
        }
        armed.set(false);
        spawn_local(async move {
            match api::sign_out().await {
                Ok(()) => {
                    state.clear_session();
                    state.session.refresh_auth();
                    state.notify(Toast::ok("Signed out"));
                }
                Err(e) => {
                    // The backend dropped the result and jobs before the step that
                    // failed, so the table on screen can no longer be paged or
                    // exported. The status says whether the sign-in survived.
                    state.clear_session();
                    state.session.refresh_auth();
                    state.notify(Toast::err(e));
                }
            }
        });
    };
    view! {
        // Sign in only once it is known to be the missing step: not while the
        // launch check is still out, and not before a client id is saved (it could
        // only answer "client ID not configured"; the card points at Settings).
        <Show
            when=move || state.is_authed()
            fallback=move || {
                let step = util::onboarding(
                    state.session.web_mode.get(),
                    state.settings.loaded.get(),
                    state.session.auth_checked.get(),
                    state.settings.has_client_id.get(),
                    false,
                );
                (step == Some(util::Onboarding::SignIn)).then(|| view! { <SignInButton/> })
            }
        >
            <MenuButton
                label=String::from("● Connected ▾")
                class="btn-ghost account"
                title=String::from("Signed in to NinjaOne")
                align_right=true
            >
                <p class="menu__note">
                    {move || {
                        state
                            .session
                            .auth
                            .get()
                            .map(|a| a.instance_base_url)
                            .unwrap_or_default()
                    }}
                </p>
                <button
                    type="button"
                    class="menu__item"
                    // Stays open across the arming click. Not tied to `armed`: the view
                    // updates before the click reaches the menu, which then found the
                    // attribute gone and closed over the warning.
                    data-keep-open=move || warning().is_some().then_some("")
                    on:click=sign_out
                    on:mouseleave=move |_| armed.set(false)
                    on:blur=move |_| armed.set(false)
                >
                    {move || {
                        armed
                            .get()
                            .then(warning)
                            .flatten()
                            .unwrap_or_else(|| "Sign out".to_string())
                    }}
                </button>
            </MenuButton>
        </Show>
    }
}

/// Starts the OAuth sign-in. Shared by the top bar and the results area's
/// "Sign in to load your fleet" card.
#[component]
pub(crate) fn SignInButton() -> impl IntoView {
    let state = expect_context::<AppState>();
    view! {
        <button
            class="btn btn-primary"
            prop:disabled=move || state.session.signing_in.get()
            on:click=move |_| {
                if state.session.signing_in.get_untracked() {
                    return;
                }
                state.session.signing_in.set(true);
                state.session.sign_in_error.set(None);
                // Neutral wording: the backend reuses a saved sign-in silently when
                // it can, and only then opens a browser.
                state.notify(Toast::ok(
                    "Signing in… if a browser opens, complete the sign-in there",
                ));
                spawn_local(async move {
                    match api::sign_in().await {
                        Ok(()) => {
                            // The backend dropped the previous session's result and
                            // jobs; drop the rendering of them too. The lookups,
                            // scripts and jobs load off the auth status (see `App`),
                            // which may already have fired for a saved session.
                            state.clear_session_and_reload();
                            state.session.refresh_auth();
                            state.notify(Toast::ok("Signed in"));
                        }
                        Err(e) => {
                            // A cancelled or failed browser sign-in: the backend
                            // already dropped the previous session's result and jobs.
                            // Said on the sign-in card, beside the button that tries
                            // again, and it stays there; "Signing in…" is over.
                            state.clear_session_and_reload();
                            state.session.refresh_auth();
                            state.ui.dismiss_toast(false);
                            state.session.sign_in_error.set(Some(e));
                        }
                    }
                    state.session.signing_in.set(false);
                });
            }
        >
            {move || if state.session.signing_in.get() { "Signing in…" } else { "Sign in" }}
        </button>
    }
}

/// The ⋯ menu: per-machine view conveniences. None of them is used often enough to
/// earn a permanent place in the bar.
#[component]
fn MoreMenu() -> impl IntoView {
    let state = expect_context::<AppState>();
    view! {
        <MenuButton
            label=String::from("⋯")
            class="btn-ghost"
            aria_label="More"
            title=String::from("Theme, keyboard shortcuts and view links")
            align_right=true
        >
            <div class="menu__group" role="group" aria-label="Theme">
                <span class="menu__heading">"Theme"</span>
                <div class="menu__segs">
                    {util::Theme::ALL
                        .into_iter()
                        .map(|t| {
                            let on = move || state.ui.theme.get() == t;
                            view! {
                                <button
                                    type="button"
                                    class=move || if on() { "seg seg-on" } else { "seg" }
                                    aria-pressed=move || on().to_string()
                                    on:click=move |_| state.ui.theme.set(t)
                                >
                                    {t.label()}
                                </button>
                            }
                        })
                        .collect_view()}
                </div>
            </div>
            <button
                type="button"
                class="menu__item"
                on:click=move |_| state.ui.shortcuts_open.set(true)
            >
                "Keyboard shortcuts"
                <Show when=move || state.ui.shortcuts_on.get()>
                    <kbd>"?"</kbd>
                </Show>
            </button>
            <button
                type="button"
                class="menu__item"
                title="Copy a link to these filters, tab, grouping and sort (no selection, no credentials)"
                on:click=move |_| state.copy_view_link()
            >
                "Copy view link"
            </button>
            <button
                type="button"
                class="menu__item"
                on:click=move |_| state.ui.opening_view.set(true)
            >
                "Open view…"
            </button>
        </MenuButton>
    }
}
