use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api;
use crate::demo;
use crate::types::*;

mod actions;
mod charts;
mod controls;
mod filters;
mod header;
mod help_tip;
mod menu;
mod modal;
mod settings;
mod shortcuts;
mod state;
mod tables;
mod toaster;
mod update;
// `pub(crate)` so `demo.rs` can share the civil-date helpers rather than keeping
// its own copy — the browser demo does its own date-window filtering.
pub(crate) mod util;

use actions::{
    ActionBar, ConfirmActionModal, JobsTable, ReauthorizeButton, ReauthorizeLink, ScriptDialog,
    SendingAnnouncer, SkipToActions,
};
use charts::{ComplianceCharts, TrendLine, bar_width_px, pct_legend};
use controls::{LoadFailed, ViewNotices};
use filters::{PatchFilterBar, ScopeBar};
use header::{Header, SignInButton};
use help_tip::{HelpTerm, HelpTip};
use settings::{EnableActionsLink, SettingsDialog, SettingsLink};
use shortcuts::KeyboardShortcuts;
use state::*;
use tables::{DeviceDetailModal, DeviceLink, Results, SortHeaderRow};
use toaster::Toaster;
use update::UpdateSplash;
use util::{
    FilterInputs, MdBlock, MdSpan, SelectionSource, SummaryCounts, action_blocked_reason,
    action_disabled_reason, aged_badge, aria_sort, filter_chips, filter_params, format_duration,
    group_thousands, job_mode_label, next_sort, non_empty, parse_changelog, parse_clamped,
    parse_optional_id, patch_key, selection_summary, sev_class, sort_glyph, sort_patch_rows,
    status_class, summary_line, tab_class,
};

const PATCHES_PAGE_SIZE: usize = 100;

/// How many member rows an expanded group loads. A by-patch group can span the
/// whole fleet (one Chrome update covers every device), so the expand is capped —
/// and because the group checkbox only ever ticks *loaded* members, the cap also
/// stops a single click selecting thousands of rows the operator never saw. Well
/// above the 25-device blast-radius cap the backend enforces on dispatch.
const GROUP_MEMBER_LIMIT: usize = 500;

const REGIONS: [(&str, &str); 5] = [
    ("https://app.ninjarmm.com", "North America (app)"),
    ("https://us2.ninjarmm.com", "North America (us2)"),
    ("https://eu.ninjarmm.com", "Europe (eu)"),
    ("https://oc.ninjarmm.com", "Oceania (oc)"),
    ("https://ca.ninjarmm.com", "Canada (ca)"),
];

const STATUS_OPTIONS: [&str; 5] = ["PENDING", "APPROVED", "REJECTED", "INSTALLED", "FAILED"];

/// Releases page linked from the web demo's "Get the app" call to action.
const RELEASES_URL: &str = "https://github.com/tiredithumans/ninjaone-patch-toolkit/releases";

/// Severity facet options as (raw value sent to the backend, display label), in
/// `Severity::rank()` order. Covers NinjaOne's full vocabulary, not just the MSRC
/// subset: `SECURITY` and `RECOMMENDED` are its own classifications, and `UNKNOWN`
/// is selectable because an unrated patch is otherwise unreachable — ticking any
/// severity would silently exclude every patch NinjaOne didn't grade.
const SEVERITY_OPTIONS: [(&str, &str); 8] = [
    ("CRITICAL", "Critical"),
    ("IMPORTANT", "Important"),
    ("SECURITY", "Security"),
    ("MODERATE", "Moderate"),
    ("RECOMMENDED", "Recommended"),
    ("LOW", "Low"),
    ("OPTIONAL", "Optional"),
    ("UNKNOWN", "Unknown"),
];

#[component]
pub fn App() -> impl IntoView {
    let state = AppState::new();
    provide_context(state);

    if api::is_tauri() {
        // Initial load. The OS-type facet is static, so load it immediately rather
        // than gating it behind sign-in with the org/role/location lookups.
        state.load_node_classes();
        // What to load once signed in (and once actions become usable) is decided
        // by the effects below, off the auth status itself — not here.
        state.session.refresh_auth();
        state.load_saved_settings();
    } else if api::is_desktop_build() {
        // The desktop bundle expected a backend and did not find one. Demo data is
        // the wrong fallback here and always was: this app's output is used to decide
        // which production servers get patched or rebooted, so a screen of invented
        // orgs and KBs behind a banner is a worse failure than no screen at all.
        // Stop before any sample data is loaded and say what happened.
        state.session.backend_missing.set(true);
    } else {
        // Browser/Pages demo: there is no backend, so every IPC call would fail.
        // Enter demo mode (facets seeded from the sample) but leave the results
        // empty until the user presses Run query, just like the real app.
        state.session.web_mode.set(true);
        state.enter_demo();
        // The action surface still renders in the demo — hiding it would make the
        // hosted page a dishonest advertisement — but every control is disabled and
        // says why. `web_mode` alone drives that now, via `blocked_reason`.
    }

    // Stream live record counts from the backend into `progress`, ignoring events
    // from a run the user has already superseded.
    api::on_query_progress(move |ev| {
        if ev.query_id != state.run.query_seq.get_untracked() {
            return;
        }
        state
            .run
            .progress
            .update(|p| util::apply_progress_stage(p, &ev.stage, ev.loaded, ev.total));
    });

    // Live job status from the backend poller. Rows arrive already advanced, so
    // this merges them in by job id rather than refetching the whole list.
    api::on_action_progress(move |ev| {
        state.actions.track_send(&ev.stage, ev.dispatched, ev.total);
        if ev.jobs.is_empty() {
            return;
        }
        state
            .actions
            .jobs
            .update(|jobs| util::merge_jobs(jobs, ev.jobs));
        state.announce_settled_batches();
    });

    // Load what a session needs whenever the auth status *becomes* the state that
    // needs it — at launch (the backend may already hold a session), after sign-in,
    // after re-authorization, and when actions are switched on in Settings. These
    // used to be loaded once at startup, so an operator who signed in (or enabled
    // actions) afterwards got an empty script picker and job list until a restart.
    // Keyed on transitions so an unrelated auth refresh does not refetch them.
    Effect::new(move |was_authed: Option<bool>| {
        let authed = state.is_authed();
        if authed && was_authed != Some(true) {
            state.load_lookups();
            state.prewarm_fleet();
        }
        authed
    });
    Effect::new(move |could_act: Option<bool>| {
        let can_act = state.blocked_reason().is_none();
        if can_act && could_act != Some(true) {
            state.load_scripts();
            state.refresh_jobs();
        }
        can_act
    });

    // Tick the elapsed-time display roughly twice a second while a query runs.
    gloo_timers::callback::Interval::new(500, move || {
        if state.run.busy.get_untracked() || state.run.refreshing.get_untracked() {
            state.run.elapsed_tick.update(|t| *t = t.wrapping_add(1));
        }
    })
    .forget();

    // Auto-refresh: a one-second ticker advances a visible countdown and fires when
    // it runs out. The countdown holds while paused, while an action is being sent,
    // while a dialog is open and while the window is hidden — a tick re-pages the
    // whole-fleet patch feeds, and nobody is reading a minimized window — and restarts
    // once a run lands. The rule and the arithmetic are `util::refresh_hold` /
    // `util::advance_refresh`.
    //
    // The same ticker reads NinjaOne's running jobs on their own cadence
    // (`util::live_jobs_due`), which holds only while the window is hidden.
    gloo_timers::callback::Interval::new(1000, move || {
        let minute = (js_sys::Date::now() / 60_000.0) as i64;
        state.run.now_min.maybe_update(|m| {
            let moved = *m != minute;
            *m = minute;
            moved
        });
        state.tick_auto_refresh();
        state.tick_live_jobs();
    })
    .forget();

    // A post-refresh selection prune that landed while the action confirmation was
    // open or planning, or a batch was being sent, waits for that to end; see
    // `util::prune_timing`.
    Effect::new(move |_| {
        let held = util::confirmation_holds(
            state.actions.pending.with(Option::is_some),
            state.actions.dispatching.get(),
        );
        if !held {
            untrack(|| state.release_deferred_prunes());
        }
    });

    // Colour theme: applied on launch and on every change, remembered per machine.
    Effect::new(move |_| {
        let theme = state.ui.theme.get();
        api::set_root_theme(theme.attr());
        api::set_ui_pref_str(api::PREF_THEME, theme.pref_value());
    });
    // The results tab and the Patches view mode, remembered per machine.
    Effect::new(move |_| {
        api::set_ui_pref_str(api::PREF_TAB, util::tab_id(state.ui.active_tab.get()));
    });
    Effect::new(move |_| {
        api::set_ui_pref_str(
            api::PREF_PATCH_VIEW,
            &util::group_by_pref(state.query.group_by.get()),
        );
    });

    if state.session.web_mode.get_untracked() {
        // A demo URL carrying `#view=…` opens that view (after the demo's facets
        // are seeded, so its ids resolve), and from then on the fragment follows
        // the controls so the address bar is always a shareable link.
        let fragment = api::location_fragment();
        if fragment.starts_with(util::FRAGMENT_KEY) {
            state.open_view_link(&fragment);
        }
        Effect::new(move |_| {
            state.track_view();
            let code = util::encode_view(&state.current_view());
            api::replace_fragment(&format!("{}{code}", util::FRAGMENT_KEY));
        });
    }

    view! {
        <Show when=move || state.session.backend_missing.get()>
            <main>
                <section class="panel backend-missing" role="alert">
                    <h2>"The app could not reach its backend"</h2>
                    <p>
                        "This is the desktop build, so it expects a Tauri backend and found none. "
                        "It will not show sample data in place of your fleet — every number here is "
                        "used to decide which production servers get patched or rebooted, and "
                        "invented ones behind a banner are worse than none."
                    </p>
                    <p class="chips-label">
                        "Quit and relaunch the app. If it keeps happening, the install is damaged — "
                        "reinstall from the releases page."
                    </p>
                </section>
            </main>
        </Show>
        <Show when=move || !state.session.backend_missing.get()>
        <main class="shell">
            <Header/>
            <Show when=move || state.session.is_demo()>
                <p class="demo-banner" role="note">
                    {move || util::demo_banner(state.query.result.with(Option::is_some))}
                </p>
            </Show>
            <Show when=move || state.settings.load_error.with(Option::is_some)>
                <div class="error-banner" role="alert">
                    <span>
                        {move || {
                            format!(
                                "Couldn't read your saved settings, so the app can't connect yet: {}",
                                state.settings.load_error.get().unwrap_or_default(),
                            )
                        }}
                    </span>
                    <button class="link-btn" on:click=move |_| state.load_saved_settings()>
                        "Retry"
                    </button>
                </div>
            </Show>
            <ViewNotices/>
            <ScopeBar/>
            <Results/>
            <Toaster/>
            <SendingAnnouncer/>
            // Before the update splash, which "Check for updates" opens over it.
            <Show when=move || state.ui.show_settings.get()>
                <SettingsDialog/>
            </Show>
            <UpdateSplash/>
            // Before the confirm dialog. Its "Run script…" closes it before planning,
            // but a plan already in flight from the action bar can land while it is
            // open, and the confirmation must then stack above it.
            <ScriptDialog/>
            <ConfirmActionModal/>
            <KeyboardShortcuts/>
            <DeviceDetailModal/>
            <HelpTip/>
        </main>
        </Show>
    }
}
