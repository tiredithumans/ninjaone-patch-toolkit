use serde::Serialize;
use tauri::State;

use crate::error::UiError;
use crate::state::AppState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    pub authenticated: bool,
    pub client_id: Option<String>,
    pub has_client_secret: bool,
    pub instance_base_url: String,
    /// Whether patch actions are switched on in Settings. Independent of whether
    /// the *current* grant can actually perform them.
    pub actions_enabled: bool,
    /// Whether the current OAuth grant carries the `management` scope, i.e. the
    /// write endpoints will accept us. False with `actions_enabled` true means the
    /// operator needs to re-authorize.
    pub write_enabled: bool,
    /// Whether the grant's scope could be determined at all. An opaque access token
    /// leaves this false, in which case `write_enabled` being false means "unknown",
    /// not "denied" — the UI words the two differently rather than telling the
    /// operator their consent was wrong when we simply cannot tell.
    pub scope_known: bool,
}

/// Signs in: reuses the saved sign-in when it still works, otherwise launches the
/// interactive PKCE browser flow and waits for the callback.
///
/// Clears the session first. Signing in is not necessarily a *new* session
/// continuing an old one — on a shared workstation it is routinely a different
/// operator on the same instance, which every tenant stamp in the app reads as
/// identical. Anything left in the caches at this point belongs to whoever was here
/// before.
///
/// The silent attempt comes first because a saved refresh token for this tenant is
/// a sign-in the operator already completed; sending them back through the browser
/// for it was the "sign in on every launch" bug. It does not widen who can get in:
/// a saved token exists only until someone signs out — which deletes every
/// tenant's, not just the configured one's, so switching Settings back to another
/// instance cannot revive the previous operator's sign-in there — and
/// `auth_status` already reports such a session as signed in. `reauthorize` is the
/// path that must not reuse it, and does not.
#[tauri::command]
pub async fn sign_in(state: State<'_, AppState>) -> Result<(), UiError> {
    clear_session_state(&state).await;
    if state.auth.restore_session().await {
        return Ok(());
    }
    state.auth.login_pkce().await.map_err(UiError::from)
}

/// Forces a fresh consent round trip.
///
/// The refresh grant never re-sends `scope`, so an install that signed in before
/// patch actions were enabled keeps its read-only grant indefinitely. Dropping the
/// stored refresh token first is what makes the browser flow issue a *new* grant
/// rather than silently reusing the narrow one. That is a full sign-out, so every
/// tenant's saved sign-in goes with it — the operator who completes the consent
/// may not be the one whose sign-ins were saved.
#[tauri::command]
pub async fn reauthorize(state: State<'_, AppState>) -> Result<(), UiError> {
    // Same reason as `sign_in`: re-consent runs the full browser flow, so the
    // operator who comes back may not be the one who left. Cleared only once the
    // login gate is held, so a second click neither clears nor signs out under
    // the consent the first one is waiting on.
    state
        .auth
        .reauthorize(clear_session_state(&state))
        .await
        .map_err(UiError::from)
}

#[tauri::command]
pub async fn sign_out(state: State<'_, AppState>) -> Result<(), UiError> {
    clear_session_state(&state).await;
    state.auth.logout_async().await.map_err(UiError::from)
}

/// Drops every piece of tenant-scoped state a sign-out must not leave behind.
///
/// Split out from the command so it can be tested — `sign_out` needs a Tauri
/// `State`, so nothing asserted that all of these actually ran, and each is a
/// separate call that a future edit could drop silently. On a shared operator
/// workstation the consequence is the next person seeing the previous one's rows:
/// the caches are tenant-stamped, but signing out and back in as a *different
/// operator on the same instance* is the same tenant, so the stamp does not help
/// here. These clears are the only defense — which is why every path that starts or
/// ends a session calls this, not just `sign_out`: `sign_in` and `reauthorize` both
/// run the interactive flow and can hand the process to a different operator.
///
/// `clear_last_result` also bumps the result-cache epoch, so a whole-fleet query
/// still in flight cannot store the departing operator's rows after this returns.
///
/// Async only to write the closing audit records for jobs it drops unsettled.
async fn clear_session_state(state: &AppState) {
    // Also drops the whole-fleet device and current-patch caches.
    state.clear_lookups_cache();
    state.clear_last_result();
    // Also clears any pending confirmation token.
    crate::actions::audit::record_off_runtime(state.clear_jobs()).await;
}

/// The session as the UI should render it.
///
/// Async because it may refresh: the access token lives in memory only, so right
/// after launch there is none even when the keyring holds a working sign-in, and
/// reporting that as "signed out" left the app looking logged out until the operator
/// went through the browser again. [`AuthState::restore_session`] tries the saved
/// credential; any failure is simply "not signed in". The grant is read *after* it,
/// so `write_enabled` describes the token just obtained.
///
/// [`AuthState::restore_session`]: crate::auth::AuthState::restore_session
#[tauri::command]
pub async fn auth_status(state: State<'_, AppState>) -> Result<AuthStatus, UiError> {
    let authenticated = state.auth.restore_session().await;
    let grant = state.auth.management_grant();
    Ok(AuthStatus {
        authenticated,
        client_id: state.auth.client_id(),
        has_client_secret: state.auth.has_client_secret(),
        instance_base_url: state.auth.base_url(),
        actions_enabled: state.settings_snapshot().actions.enabled,
        write_enabled: grant.unwrap_or(false),
        scope_known: grant.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{ActionKind, JobReport, JobState};
    use crate::rows::{PatchFamilies, QueryResult};

    fn sample_result() -> QueryResult {
        QueryResult {
            rows: Vec::new(),
            devices: Vec::new(),
            compliance: Vec::new(),
            compliance_total: Default::default(),
            uncounted_orgs: Vec::new(),
            compliance_by_os: Vec::new(),
            failures: Vec::new(),
            severity_by_org: Vec::new(),
            age_buckets: Vec::new(),
            worst_devices: Default::default(),
            offline_backlog: Default::default(),
            time_to_install: Default::default(),
            first_seen: Default::default(),
            sla_policy: Default::default(),
            instance: "https://app.ninjarmm.com".into(),
            approvals: Default::default(),
            devices_total: 0,
            devices_offline: 0,
            devices_unpatchable: 0,
            patch_families: PatchFamilies {
                os: true,
                software: true,
            },
            scope: Default::default(),
            changes: Default::default(),
            sla_aged_from_release: 0,
            generated_at: "2026-01-01 00:00:00 UTC".into(),
            data_fetched_at: "2026-01-01 00:00:00 UTC".into(),
            exploit_data: Default::default(),
        }
    }

    fn sample_job() -> JobReport {
        JobReport {
            id: 1,
            batch_id: 1,
            device_id: 7,
            device_name: "srv-1".into(),
            organization: "Contoso".into(),
            kind: ActionKind::OsPatchApply,
            detail: "Apply OS patches".into(),
            dry_run: false,
            state: JobState::Completed,
            dispatched_at: "2026-01-01 00:00:00 UTC".into(),
            dispatched_ts: 0,
            finished_at: None,
            duration_seconds: None,
            activity_id: None,
            series_uid: None,
            exit_code: None,
            request: None,
        }
    }

    /// Signing out has to leave nothing readable behind. The tenant stamp does not
    /// cover this case — a second operator signing in on the same instance is the
    /// same tenant — so a dropped clear here means their predecessor's patch rows
    /// and dispatch history stay on screen.
    #[tokio::test]
    async fn signing_out_drops_the_cached_result_and_the_job_history() {
        let state = AppState::new().expect("build state");
        state.store_last_result_if_current(state.begin_query(), sample_result());
        assert!(state.append_jobs(&state.job_session(), vec![sample_job()]));

        assert!(state.with_current_result(|_| ()).unwrap().is_some());
        assert_eq!(state.jobs_snapshot().len(), 1);

        clear_session_state(&state).await;

        assert!(
            state.with_current_result(|_| ()).unwrap().is_none(),
            "the cached rows behind paging and export must be gone"
        );
        assert!(
            state.jobs_snapshot().is_empty(),
            "dispatch history must not survive a sign-out"
        );
    }
}
