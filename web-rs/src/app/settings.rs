use leptos::web_sys::Element;

use super::*;

/// The dialog's sections, as (element id, label), in the order they scroll.
const SECTIONS: [(&str, &str); 4] = [
    ("set-connection", "Connection"),
    ("set-data", "Data and updates"),
    ("set-sla", "Patch SLA"),
    ("set-actions", "Patch actions"),
];

/// Links to the dialog's sections, in its head. The form is about two windows
/// tall and Patch actions — the part most often reopened — is at the bottom of it.
///
/// Buttons that scroll, as on the Compliance tab: an `href="#…"` would overwrite
/// the web demo's view code in the URL fragment.
#[component]
fn SettingsJumps() -> impl IntoView {
    view! {
        <nav class="section-jumps settings-jumps" aria-label="Settings sections">
            {SECTIONS
                .into_iter()
                .map(|(id, label)| {
                    view! {
                        <button
                            type="button"
                            class="link-btn"
                            on:click=move |_| {
                                if let Some(el) = document().get_element_by_id(id) {
                                    let el: &Element = el.as_ref();
                                    el.scroll_into_view();
                                }
                            }
                        >
                            {label}
                        </button>
                    }
                })
                .collect_view()}
        </nav>
    }
}

/// Settings, as a dialog over the app. It used to be an inline panel above the
/// filters with no way to close it but the header button that opened it, pushing
/// the whole page down while it was open.
///
/// Close keeps what was typed — as hiding the panel always did — and only Save
/// writes it. Rendered at the App level beside the other dialogs, so it stacks
/// under the update splash that "Check for updates" can open over it.
#[component]
pub(crate) fn SettingsDialog() -> impl IntoView {
    let state = expect_context::<AppState>();
    // Created per opening (this component mounts inside a `Show`), so focus goes
    // back to the Settings button on close.
    let (dialog, on_tab) = modal::focus_trap();
    let close = move || state.ui.show_settings.set(false);
    // Escape closes it — unless the update splash is open over it. Both listeners
    // see the same key press, and the splash's (registered at launch) runs first
    // and clears `update`, so it marks the press spent rather than leave this one
    // to read a splash that is already gone.
    let esc = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.key() == "Escape"
            && !ev.default_prevented()
            && state.updates.update.get_untracked().is_none()
        {
            close();
        }
    });
    on_cleanup(move || esc.remove());
    // Two-click confirm for "Clear stored secret": the first click arms the
    // button, the second fires; leaving or blurring it disarms.
    let clear_armed = RwSignal::new(false);
    // The operator picked "Custom…" and may still be typing; see
    // `util::region_select_value`.
    let custom_region = RwSignal::new(false);
    // One save in flight at a time — a second click raced the first.
    let saving = RwSignal::new(false);
    // Why the last save (or clear) failed, beside the buttons that try it again.
    let save_error = RwSignal::new(None::<String>);
    let save_failed = move |message: String| {
        // Closed while it was saving: the dialog, and its signals, are gone.
        if save_error.try_set(Some(message.clone())).is_some() {
            state.notify(Toast::err(message));
        }
    };
    // What the backend builds its redirect from (`auth::login_pkce`): 127.0.0.1,
    // never localhost, and no path.
    let redirect_uri = move || format!("http://127.0.0.1:{}", state.settings.f_port.get());

    let save = move |_| {
        if saving.get_untracked() {
            return;
        }
        let args = save_args(
            state,
            non_empty(state.settings.f_client_secret.get_untracked()),
        );
        saving.set(true);
        save_error.set(None);
        spawn_local(async move {
            match api::save_settings(args).await {
                Ok(v) => {
                    let switched = v.tenant_changed;
                    state.apply_settings_view(v);
                    state.settings.f_client_secret.set(String::new());
                    state.session.refresh_auth();
                    state.notify(Toast::ok(if switched {
                        "Settings saved. The instance changed, so you were signed out — sign in again."
                    } else {
                        "Settings saved"
                    }));
                }
                Err(e) => {
                    if util::save_switched_tenant(e.code.as_deref()) {
                        state.clear_tenant_scope();
                        state.session.refresh_auth();
                    }
                    save_failed(format!("Settings were not saved: {}", e.message));
                }
            }
            saving.set(false);
        });
    };

    // Sends the settings as saved, not the form: from the form it also saved every
    // unsaved edit, down to a half-typed instance URL, while the button and its
    // toast named only the secret. The edits stay in the form, still unsaved.
    let clear_secret = move |_| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        save_error.set(None);
        spawn_local(async move {
            let cleared = match api::get_settings().await {
                Ok(saved) => api::save_settings(util::clear_secret_args(saved))
                    .await
                    .map_err(|e| e.message),
                Err(e) => Err(e),
            };
            match cleared {
                Ok(v) => {
                    state.settings.has_secret.set(v.has_client_secret);
                    state.notify(Toast::ok("Cleared stored secret"));
                }
                Err(e) => save_failed(format!("The stored secret was not cleared: {e}")),
            }
            saving.set(false);
        });
    };

    let check_now = move |_| {
        if state.updates.update_busy.get_untracked() {
            return;
        }
        state.updates.update_busy.set(true);
        spawn_local(async move {
            match api::check_for_update().await {
                // Asked for by hand, so the dialog opens at once; the badge stays
                // after "Later".
                Ok(Some(info)) => {
                    state.updates.available.set(Some(info.clone()));
                    state.updates.update.set(Some(info));
                }
                Ok(None) => state.notify(Toast::ok("You're on the latest version")),
                Err(e) => state.notify(Toast::err(e)),
            }
            state.updates.update_busy.set(false);
        });
    };

    view! {
        <div class="modal-overlay">
        <div
            class="modal modal-wide settings"
            role="dialog"
            aria-modal="true"
            aria-labelledby="settings-title"
            tabindex="-1"
            node_ref=dialog
            on:keydown=move |ev| on_tab(&ev)
            // Every field's edit bubbles here; a save resets it (`apply_settings_view`).
            on:input=move |_| state.settings.dirty.set(true)
            on:change=move |_| state.settings.dirty.set(true)
        >
            // Stays at the top while the form scrolls under it, so the section links
            // and Close are in reach from anywhere in a form two windows tall.
            <div class="modal-head settings-head">
                <h2 id="settings-title">"Settings"</h2>
                <SettingsJumps/>
                <button class="x" aria-label="Close settings" on:click=move |_| close()>
                    "×"
                </button>
            </div>
            <h3 class="settings-section" id="set-connection">"Connection"</h3>
            <div class="grid">
                <label>
                    "Region / Instance"
                    <select on:change=move |ev| {
                        let value = event_target_value(&ev);
                        // Custom keeps the URL already in the field for editing; it
                        // used to write its empty value over it.
                        let custom = value == util::REGION_CUSTOM;
                        custom_region.set(custom);
                        if !custom {
                            state.settings.f_instance.set(value);
                        }
                    }>
                        {REGIONS
                            .iter()
                            .map(|(url, label)| {
                                let url = *url;
                                let sel = move || {
                                    state.settings.f_instance.with(|i| {
                                        util::region_select_value(i, custom_region.get()) == url
                                    })
                                };
                                view! {
                                    <option value=url prop:selected=sel>
                                        {label.to_string()}
                                    </option>
                                }
                            })
                            .collect_view()}
                        <option
                            value=util::REGION_CUSTOM
                            prop:selected=move || {
                                state.settings.f_instance.with(|i| {
                                    util::region_select_value(i, custom_region.get())
                                        == util::REGION_CUSTOM
                                })
                            }
                        >
                            "Custom…"
                        </option>
                    </select>
                </label>
                <label>
                    "Instance URL"
                    <input
                        prop:value=move || state.settings.f_instance.get()
                        on:input=move |ev| state.settings.f_instance.set(event_target_value(&ev))
                    />
                    {move || {
                        state.settings.f_instance.with(|i| util::instance_url_hint(i))
                            .map(|msg| view! { <span class="field-hint" role="alert">{msg}</span> })
                    }}
                </label>
                <label>
                    "Client ID"
                    <input
                        prop:value=move || state.settings.f_client_id.get()
                        on:input=move |ev| state.settings.f_client_id.set(event_target_value(&ev))
                    />
                    <span class="settings-hint">
                        "From your API app in NinjaOne: Administration → Apps → API."
                    </span>
                </label>
                <label>
                    {move || {
                        if state.settings.has_secret.get() {
                            "Client secret (leave blank to keep)"
                        } else {
                            "Client secret (only for a Web app; leave empty for a Native app)"
                        }
                    }}
                    <input
                        type="password"
                        prop:value=move || state.settings.f_client_secret.get()
                        on:input=move |ev| state.settings.f_client_secret.set(event_target_value(&ev))
                    />
                </label>
                <label>
                    "Callback port"
                    <input
                        type="number"
                        min="1024"
                        max="65535"
                        prop:value=move || state.settings.f_port.get().to_string()
                        on:change=move |ev| {
                            let v = parse_clamped(
                                &event_target_value(&ev),
                                state.settings.f_port.get_untracked(),
                                1024,
                                65535,
                            );
                            state.settings.f_port.set(v);
                        }
                    />
                    <span class="settings-hint">
                        "Sign-in comes back to this port on your computer. Register this "
                        "redirect URI on the NinjaOne API app:"
                    </span>
                    <span class="redirect-uri">
                        <code>{redirect_uri}</code>
                        <button
                            type="button"
                            class="link-btn"
                            on:click=move |_| {
                                let uri = redirect_uri();
                                spawn_local(async move {
                                    match api::copy_to_clipboard(&uri).await {
                                        Ok(()) => state.notify(Toast::ok("Redirect URI copied")),
                                        Err(_) => state.notify(Toast::err(
                                            "Couldn't reach the clipboard — select the address and copy it",
                                        )),
                                    }
                                });
                            }
                        >
                            "Copy"
                        </button>
                    </span>
                </label>
            </div>
            // What the app reads and downloads, apart from how it connects: these
            // three used to trail the connection fields in the same grid, a number
            // field and two checkboxes each landing wherever the row broke.
            <h3 class="settings-section" id="set-data">"Data and updates"</h3>
            <div class="settings-stack">
                <label class="settings-inline-field">
                    "Install history window (days)"
                    <input
                        type="number"
                        class="narrow"
                        min="1"
                        max="3650"
                        prop:value=move || state.settings.f_install_days.get().to_string()
                        on:change=move |ev| {
                            let v = parse_clamped(
                                &event_target_value(&ev),
                                state.settings.f_install_days.get_untracked(),
                                1,
                                3650,
                            );
                            state.settings.f_install_days.set(v);
                        }
                    />
                    <span class="settings-hint">
                        "How far back Installed and Failed patches are read by default."
                    </span>
                </label>
                <div>
                    <label class="inline">
                        <input
                            type="checkbox"
                            prop:checked=move || state.settings.f_exploit_data.get()
                            on:change=move |ev| state.settings.f_exploit_data.set(event_target_checked(&ev))
                        />
                        "Mark Windows updates that fix exploited vulnerabilities"
                    </label>
                    <p class="settings-hint">
                        "Downloads public data from Microsoft (about 250 MB the first time, then "
                        "only revisions) and CISA's Known Exploited Vulnerabilities catalog. "
                        "Nothing about your fleet is sent."
                    </p>
                </div>
                <label class="inline">
                    <input
                        type="checkbox"
                        prop:checked=move || state.settings.f_auto_update.get()
                        on:change=move |ev| state.settings.f_auto_update.set(event_target_checked(&ev))
                    />
                    "Automatically check for updates on launch"
                </label>
            </div>
            <SlaSettingsFields/>
            <ActionSettingsFields/>
            <div class="settings-footer">
                // First, on a line of its own above the buttons. Always mounted, so it
                // is read out when it lands (see `Toaster`).
                <div class="settings-footer__error" role="alert">
                    {move || {
                        save_error.get().map(|e| view! { <p class="modal-error">{e}</p> })
                    }}
                </div>
                <button class="btn btn-primary" prop:disabled=move || saving.get() on:click=save>
                    {move || if saving.get() { "Saving…" } else { "Save settings" }}
                </button>
                <Show when=move || state.settings.dirty.get()>
                    <span class="field-hint" role="status">"Unsaved changes"</span>
                </Show>
                <button class="btn" on:click=move |_| close()>
                    "Close"
                </button>
                // Everything that is not "save or leave", pushed to the far side.
                <span class="settings-footer__util">
                <Show when=move || state.settings.has_secret.get()>
                    <button
                        class=move || {
                            if clear_armed.get() { "btn btn-ghost btn-armed" } else { "btn btn-ghost" }
                        }
                        on:click=move |ev| {
                            if clear_armed.get_untracked() {
                                clear_armed.set(false);
                                clear_secret(ev);
                            } else {
                                clear_armed.set(true);
                            }
                        }
                        on:mouseleave=move |_| clear_armed.set(false)
                        on:blur=move |_| clear_armed.set(false)
                    >
                        {move || {
                            if clear_armed.get() {
                                "Really clear? Click again"
                            } else {
                                "Clear stored secret"
                            }
                        }}
                    </button>
                </Show>
                <button
                    class="btn btn-ghost"
                    prop:disabled=move || state.updates.update_busy.get()
                    on:click=check_now
                >
                    {move || {
                        if state.updates.update_busy.get() { "Checking…" } else { "Check for updates" }
                    }}
                </button>
                // Logs are the only evidence a bug report can carry: stdout goes
                // nowhere for a bundled app launched from Finder or the Start menu,
                // and an operator will not relaunch their patching tool from a shell.
                <button
                    class="btn btn-ghost"
                    prop:disabled=move || !api::is_tauri()
                    title="Opens the folder holding this app's rolling log files, to attach to a bug report"
                    on:click=move |_| {
                        spawn_local(async move {
                            match api::open_diagnostics_folder().await {
                                Ok(path) => state.notify(Toast::ok(format!("Diagnostics: {path}"))),
                                Err(e) => state.notify(Toast::err(e)),
                            }
                        });
                    }
                >
                    "Open diagnostics folder"
                </button>
                <span class="app-version">
                    {concat!("NinjaOne Patch Toolkit v", env!("CARGO_PKG_VERSION"))}
                </span>
                </span>
            </div>
        </div>
        </div>
    }
}

/// A link that opens Settings, for a sentence that sends the operator there.
#[component]
pub(crate) fn SettingsLink(label: &'static str) -> impl IntoView {
    let state = expect_context::<AppState>();
    view! {
        <button
            type="button"
            class="link-btn"
            on:click=move |_| state.ui.show_settings.set(true)
        >
            {label}
        </button>
    }
}

/// "Open Settings" beside the "Patch actions are disabled" note — the one blocked
/// reason whose fix is a Settings switch. Renders nothing otherwise.
#[component]
pub(crate) fn EnableActionsLink() -> impl IntoView {
    let state = expect_context::<AppState>();
    let actions_off = move || {
        !state.session.web_mode.get()
            && state.session.auth.with(|a| {
                a.as_ref()
                    .is_some_and(|a| a.authenticated && !a.actions_enabled)
            })
    };
    view! {
        <Show when=actions_off>
            <SettingsLink label="Open Settings"/>
        </Show>
    }
}

/// The save payload from the form's current fields. "Clear stored secret" does not
/// use it: see `util::clear_secret_args`.
fn save_args(state: AppState, client_secret: Option<String>) -> SaveSettingsArgs {
    SaveSettingsArgs {
        instance_base_url: state.settings.f_instance.get_untracked(),
        client_id: non_empty(state.settings.f_client_id.get_untracked()),
        callback_port: state.settings.f_port.get_untracked(),
        install_window_days: state.settings.f_install_days.get_untracked(),
        sla_days: state.settings.f_sla.get_untracked(),
        sla_by_severity: state.settings.f_sla_by_severity.get_untracked(),
        sla_exempt: state.settings.f_sla_exempt.get_untracked(),
        client_secret,
        clear_secret: false,
        auto_check_updates: state.settings.f_auto_update.get_untracked(),
        exploit_data: state.settings.f_exploit_data.get_untracked(),
        actions: state.settings.f_actions.get_untracked(),
    }
}

/// The SLA policy: a default window, an optional override per severity band, and a
/// "No SLA" switch per band.
///
/// A blank band uses the default. A band switched to No SLA disables its days input
/// but keeps the typed value, so switching it back restores the window. Saving here
/// clears no cache — the policy is read when a query is assembled, so the next Run
/// query (a re-filter over the cached fleet data, no refetch) reflects it; the
/// result on screen keeps the policy it was computed with, which the Compliance tab
/// states.
#[component]
fn SlaSettingsFields() -> impl IntoView {
    let state = expect_context::<AppState>();
    let bands = state.settings.f_sla_by_severity;
    let exempt = state.settings.f_sla_exempt;
    view! {
        <fieldset class="settings-sla" id="set-sla">
            <legend>"Patch SLA"</legend>
            <p class="settings-hint">
                "How long a patch may stay pending, counted from NinjaOne's release date for the patch or from when it was first seen, whichever is earlier, before it counts as past SLA. Leave a severity blank to use the default. Tick No SLA for a severity that should never count as past SLA — its patches still count as pending, so a device with them is not fully patched. Unrated (Unknown) patches always use the default. Applies from the next Run query."
            </p>
            <div class="grid">
                <label>
                    "Default SLA (days)"
                    <input
                        type="number"
                        min="1"
                        max="3650"
                        prop:value=move || state.settings.f_sla.get().to_string()
                        on:change=move |ev| {
                            let v = parse_clamped(
                                &event_target_value(&ev),
                                state.settings.f_sla.get_untracked(),
                                1,
                                3650,
                            );
                            state.settings.f_sla.set(v);
                        }
                    />
                </label>
                {SlaBySeverity::BANDS
                    .iter()
                    .zip(SlaExempt::BANDS.iter())
                    .map(|(&(label, get, set), &(_, is_exempt, set_exempt))| {
                        let no_sla = move || exempt.with(is_exempt);
                        view! {
                            <div class="sla-band">
                                <label class:settings-disabled=no_sla>
                                    {format!("{label} (days)")}
                                    <input
                                        type="number"
                                        min="1"
                                        max="3650"
                                        prop:disabled=no_sla
                                        placeholder=move || {
                                            if no_sla() {
                                                "no SLA".to_string()
                                            } else {
                                                format!("default ({})", state.settings.f_sla.get())
                                            }
                                        }
                                        prop:value=move || {
                                            bands.with(get).map(|d| d.to_string()).unwrap_or_default()
                                        }
                                        on:change=move |ev| {
                                            let raw = event_target_value(&ev);
                                            bands.update(|b| {
                                                let slot = set(b);
                                                *slot = util::parse_optional_days(&raw, *slot);
                                            });
                                        }
                                    />
                                </label>
                                <label
                                    class="inline sla-none"
                                    title="Patches of this severity never count as past SLA"
                                >
                                    <input
                                        type="checkbox"
                                        aria-label=format!("No SLA for {label}")
                                        prop:checked=no_sla
                                        on:change=move |ev| {
                                            let on = event_target_checked(&ev);
                                            exempt.update(|e| *set_exempt(e) = on);
                                        }
                                    />
                                    "No SLA"
                                </label>
                            </div>
                        }
                    })
                    .collect_view()}
            </div>
        </fieldset>
    }
}

/// The write-path guardrail knobs.
///
/// Every value here is re-validated and re-enforced by the backend; the panel only
/// decides what the operator is offered. Enabling actions also changes the OAuth
/// scope requested at the *next* sign-in, which is why the hint below points at
/// re-authorization rather than implying the toggle alone is enough.
#[component]
fn ActionSettingsFields() -> impl IntoView {
    let state = expect_context::<AppState>();
    let a = state.settings.f_actions;

    // Each control edits one field of the block, leaving the rest untouched, so a
    // setting the panel doesn't surface survives a save.
    let enabled = move || a.with(|s| s.enabled);

    view! {
        <fieldset class="settings-actions" id="set-actions">
            <legend>"Patch actions"</legend>
            <p class="settings-hint">
                "Off by default. Turning this on makes the next sign-in request the "
                <strong>"Management"</strong>
                " scope, which the patch/reboot/script endpoints require — enable that scope on the API app in NinjaOne, then Re-authorize."
                // The link the sentence refers to, right here rather than only in
                // the action bar (which needs a populated query to render at all).
                <ReauthorizeLink/>
            </p>

            <label class="inline">
                <input
                    type="checkbox"
                    prop:checked=enabled
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        a.update(|s| s.enabled = on);
                    }
                />
                "Enable patch actions (apply, reboot, run scripts)"
            </label>

            <div class="row" class:settings-disabled=move || !enabled()>
                <label>
                    "Max devices per action"
                    <input
                        type="number"
                        min="1"
                        max="500"
                        prop:disabled=move || !enabled()
                        prop:value=move || a.with(|s| s.max_devices_per_action).to_string()
                        on:change=move |ev| {
                            let raw = event_target_value(&ev);
                            a.update(|s| {
                                s.max_devices_per_action =
                                    parse_clamped(&raw, s.max_devices_per_action, 1, 500)
                            });
                        }
                    />
                </label>
                <label>
                    "Max organizations per action"
                    <input
                        type="number"
                        min="1"
                        max="50"
                        prop:disabled=move || !enabled()
                        prop:value=move || a.with(|s| s.max_orgs_per_action).to_string()
                        on:change=move |ev| {
                            let raw = event_target_value(&ev);
                            a.update(|s| {
                                s.max_orgs_per_action =
                                    parse_clamped(&raw, s.max_orgs_per_action, 1, 50)
                            });
                        }
                    />
                </label>
                <label>
                    "Dispatch concurrency"
                    <input
                        type="number"
                        min="1"
                        max="16"
                        prop:disabled=move || !enabled()
                        prop:value=move || a.with(|s| s.concurrency).to_string()
                        on:change=move |ev| {
                            let raw = event_target_value(&ev);
                            a.update(|s| s.concurrency = parse_clamped(&raw, s.concurrency, 1, 16));
                        }
                    />
                </label>
                <label title="The default for scripts and installs of selected patches. A specific stored credential can be picked per dispatch in the action bar.">
                    "Run as"
                    <select
                        prop:disabled=move || !enabled()
                        on:change=move |ev| {
                            let v = event_target_value(&ev);
                            a.update(|s| s.run_as = v);
                        }
                    >
                        {move || {
                            a.with(|s| util::settings_run_as_choices(&s.run_as))
                                .into_iter()
                                .map(|c| {
                                    let value = c.value.clone();
                                    view! {
                                        <option
                                            value=c.value
                                            prop:selected=move || a.with(|s| s.run_as.trim() == value)
                                        >
                                            {c.label}
                                        </option>
                                    }
                                })
                                .collect_view()
                        }}
                    </select>
                </label>
            </div>

            <div class="row" class:settings-disabled=move || !enabled()>
                <label>
                    "OS remediation script ID"
                    <input
                        type="number"
                        min="1"
                        placeholder="from the library URL"
                        prop:disabled=move || !enabled()
                        prop:value=move || {
                            a.with(|s| s.os_patch_script_id).map(|v| v.to_string()).unwrap_or_default()
                        }
                        on:change=move |ev| {
                            let raw = event_target_value(&ev);
                            a.update(|s| {
                                s.os_patch_script_id = parse_optional_id(&raw, s.os_patch_script_id)
                            });
                        }
                    />
                </label>
                <label>
                    "Software remediation script ID"
                    <input
                        type="number"
                        min="1"
                        prop:disabled=move || !enabled()
                        prop:value=move || {
                            a.with(|s| s.software_patch_script_id)
                                .map(|v| v.to_string())
                                .unwrap_or_default()
                        }
                        on:change=move |ev| {
                            let raw = event_target_value(&ev);
                            a.update(|s| {
                                s.software_patch_script_id =
                                    parse_optional_id(&raw, s.software_patch_script_id)
                            });
                        }
                    />
                </label>
            </div>
            <p class="settings-hint">
                "These enable \"Apply selected\" in the action bar. NinjaOne's own apply endpoints install everything approved on a device and cannot be told which patches to install, so targeting specific ones needs a library script that accepts a target list — "
                <code>"kbAllowList"</code>
                " (comma-separated KB numbers) for OS patches, "
                <code>"productAllowListB64"</code>
                " (base64 of the product titles joined by \"|\") for software. Leave either blank and only the all-approved apply is offered for that family."
            </p>
            <p class="settings-hint">
                "NinjaOne has no script-upload API, so add the script by hand under Administration → Library → Automation and copy the numeric ID out of its URL."
            </p>

            <label class="inline" class:settings-disabled=move || !enabled()>
                <input
                    type="checkbox"
                    prop:disabled=move || !enabled()
                    prop:checked=move || a.with(|s| s.allow_offline_targets)
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        a.update(|s| s.allow_offline_targets = on);
                    }
                />
                "Allow offline devices as targets (NinjaOne queues the action until they reconnect)"
            </label>
            <label class="inline" class:settings-disabled=move || !enabled()>
                <input
                    type="checkbox"
                    prop:disabled=move || !enabled()
                    prop:checked=move || a.with(|s| s.require_maintenance_window)
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        a.update(|s| s.require_maintenance_window = on);
                    }
                />
                "Only allow changes inside a maintenance window"
            </label>
            <MaintenanceWindowFields/>
            <label class="inline" class:settings-disabled=move || !enabled()>
                <input
                    type="checkbox"
                    prop:disabled=move || !enabled()
                    prop:checked=move || a.with(|s| s.allow_window_override)
                    on:change=move |ev| {
                        let on = event_target_checked(&ev);
                        a.update(|s| s.allow_window_override = on);
                    }
                />
                "Allow overriding the maintenance window"
            </label>
            <p class="settings-hint">
                "When allowed, the action bar offers \"Override the maintenance window for this dispatch\". It applies to one dispatch only and is recorded on the audit trail."
            </p>
        </fieldset>
    }
}

/// The maintenance window's days and hours.
///
/// These fields existed in `ActionSettings` with no editor, so the only window an
/// operator could enforce was the built-in Mon–Fri 02:00–05:00. The backend
/// re-validates on save (times inside a day, days 0–6, at least one day when
/// enforced) and stores the days sorted and de-duplicated.
#[component]
fn MaintenanceWindowFields() -> impl IntoView {
    let state = expect_context::<AppState>();
    let a = state.settings.f_actions;
    let enabled = move || a.with(|s| s.enabled);

    view! {
        <div class="settings-window" class:settings-disabled=move || !enabled()>
            <div class="settings-window-days" role="group" aria-label="Maintenance window days">
                <span class="settings-window-label">"Window opens on"</span>
                {util::WINDOW_DAY_NAMES
                    .iter()
                    .enumerate()
                    .map(|(i, name)| {
                        let day = i as u8;
                        view! {
                            <label class="inline">
                                <input
                                    type="checkbox"
                                    prop:disabled=move || !enabled()
                                    prop:checked=move || a.with(|s| s.window_days.contains(&day))
                                    on:change=move |ev| {
                                        let on = event_target_checked(&ev);
                                        a.update(|s| {
                                            s.window_days = util::toggle_window_day(
                                                &s.window_days,
                                                day,
                                                on,
                                            )
                                        });
                                    }
                                />
                                {*name}
                            </label>
                        }
                    })
                    .collect_view()}
            </div>
            <div class="row">
                <label>
                    "Opens at"
                    <input
                        type="time"
                        prop:disabled=move || !enabled()
                        prop:value=move || util::minutes_to_hhmm(a.with(|s| s.window_start_minute))
                        on:change=move |ev| {
                            if let Some(m) = util::parse_hhmm(&event_target_value(&ev)) {
                                a.update(|s| s.window_start_minute = m);
                            }
                        }
                    />
                </label>
                <label>
                    "Closes at"
                    <input
                        type="time"
                        prop:disabled=move || !enabled()
                        prop:value=move || util::minutes_to_hhmm(a.with(|s| s.window_end_minute))
                        on:change=move |ev| {
                            if let Some(m) = util::parse_hhmm(&event_target_value(&ev)) {
                                a.update(|s| s.window_end_minute = m);
                            }
                        }
                    />
                </label>
            </div>
            <p class="settings-hint">
                <strong>{move || a.with(util::window_summary)}</strong>
                // `actions::window_is_open` reads the clock of the machine running
                // the toolkit — NinjaOne exposes no device time zone here — so the
                // hint says whose clock, rather than a bare "local".
                " — in this computer's local time, which is what the toolkit checks before dispatching; not the devices' time zones. A closing time earlier than the opening time wraps past midnight, and the day is the day the window opens."
            </p>
            {move || {
                a.with(util::window_settings_problem)
                    .map(|problem| {
                        view! {
                            <p class="settings-hint settings-problem" role="alert">
                                {problem}
                            </p>
                        }
                    })
            }}
        </div>
    }
}
