//! Device-action dispatch: remediation-script config, the script library, the
//! blocked/visible verdicts, building and planning a request, the confirm/re-plan
//! flow, and the Jobs list.

use super::*;

impl AppState {
    /// Whether a library script id is configured for this remediation kind's patch
    /// family. Advisory — the backend re-reads the same setting and blocks without
    /// one; this is what lets the button explain itself instead of failing on click.
    pub(in crate::app) fn remediation_script_configured(self, kind: ActionKind) -> bool {
        self.settings.saved_actions.with(|a| {
            if kind.is_os_family() {
                a.os_patch_script_id.is_some()
            } else {
                a.software_patch_script_id.is_some()
            }
        })
    }

    /// The library script `kind` would run: the configured remediation script for
    /// its family, or the one picked in the script picker. Tracked.
    fn dispatched_script_id(self, kind: ActionKind) -> Option<i64> {
        if kind.is_remediation() {
            self.settings.saved_actions.with(|a| {
                if kind.is_os_family() {
                    a.os_patch_script_id
                } else {
                    a.software_patch_script_id
                }
            })
        } else if kind == ActionKind::Script {
            self.actions.script_id.get()
        } else {
            None
        }
    }

    /// Whether the script `kind` would run declares `dryRun`: `None` when unknown
    /// (no script, library not loaded, or the id is not in it). Tracked.
    pub(in crate::app) fn script_declares_dry_run(self, kind: ActionKind) -> Option<bool> {
        let id = self.dispatched_script_id(kind)?;
        self.actions
            .scripts
            .with(|list| list.iter().find(|s| s.id == id).map(|s| s.accepts_dry_run))
    }

    /// Why Dry run makes `kind` unavailable right now, if the UI can tell. Tracked.
    pub(in crate::app) fn dry_run_reason(self, kind: ActionKind) -> Option<String> {
        util::dry_run_disabled_reason(
            kind,
            self.actions.dry_run.get(),
            self.script_declares_dry_run(kind),
            self.actions.script_params.with(|p| !p.trim().is_empty()),
        )
    }

    /// (what it is, whether it declares `dryRun`) for every script the Dry run
    /// checkbox currently reaches, for its caveat line. Tracked.
    pub(in crate::app) fn dry_run_scripts(self) -> Vec<(String, Option<bool>)> {
        let name = |id: i64| {
            self.actions.scripts.with(|list| {
                list.iter()
                    .find(|s| s.id == id)
                    .map(|s| format!("\"{}\"", s.name))
                    .unwrap_or_else(|| format!("script #{id}"))
            })
        };
        [
            (ActionKind::OsPatchRemediate, "OS remediation"),
            (ActionKind::SoftwarePatchRemediate, "software remediation"),
            (ActionKind::Script, "picked"),
        ]
        .into_iter()
        .filter_map(|(kind, what)| {
            let id = self.dispatched_script_id(kind)?;
            Some((
                format!("{what} script {}", name(id)),
                self.script_declares_dry_run(kind),
            ))
        })
        .collect()
    }

    pub(in crate::app) fn load_scripts(self) {
        if !self.can_act() {
            return;
        }
        let epoch = self.session.epoch();
        self.actions.scripts_loading.set(true);
        self.actions.scripts_error.set(None);
        spawn_local(async move {
            let reply = api::list_scripts().await;
            // The previous session's library (maybe the previous tenant's). Its
            // loading flag went with it in `clear_session`.
            if self.session.outlived(epoch) {
                return;
            }
            match reply {
                Ok(list) => self.actions.scripts.set(list),
                Err(e) => {
                    self.notify(Toast::err(format!("Couldn't load scripts: {e}")));
                    self.actions.scripts_error.set(Some(e));
                }
            }
            self.actions.scripts_loading.set(false);
        });
    }

    /// Why actions are unavailable, if they are — tracked, so a view reading this
    /// re-renders when the operator signs in or flips the Settings toggle.
    pub(in crate::app) fn blocked_reason(self) -> Option<String> {
        self.session.auth.with(|auth| {
            action_blocked_reason(
                self.session.web_mode.get(),
                self.session.is_demo(),
                auth.as_ref(),
            )
        })
    }

    /// Same verdict without subscribing — for event handlers, which run outside a
    /// reactive scope and would otherwise register a spurious dependency.
    pub(in crate::app) fn blocked_reason_untracked(self) -> Option<String> {
        self.session.auth.with_untracked(|auth| {
            action_blocked_reason(
                self.session.web_mode.get_untracked(),
                self.session.is_demo_untracked(),
                auth.as_ref(),
            )
        })
    }

    /// Whether the action bar should be rendered at all.
    ///
    /// Distinct from [`can_act`](Self::can_act), which is whether the buttons work.
    /// An install that never switched patch actions on in Settings is a read-only
    /// reporting tool, and ~95px of permanently disabled dispatch controls sat above
    /// the table on every query — in a layout where the table was already below the
    /// fold. Demo and browser mode keep it: the hosted page showing an action
    /// surface it cannot use is an honest advertisement, and hiding it there would
    /// make the demo misrepresent the product.
    pub(in crate::app) fn action_surface_visible(self) -> bool {
        self.session.web_mode.get()
            || self.session.is_demo()
            || self
                .session
                .auth
                .with(|a| a.as_ref().is_some_and(|a| a.actions_enabled))
    }

    /// Whether the action affordances should be live. The backend re-checks all of
    /// this — this only decides what the UI offers.
    pub(in crate::app) fn can_act(self) -> bool {
        self.blocked_reason_untracked().is_none()
    }

    /// Builds the request for `kind` from the current selection and form state.
    /// Reads the run options out of the signals and hands them to the pure
    /// `util::build_action_request`.
    ///
    /// The branching this used to do inline decides which devices get dispatched to
    /// and what each is told to install — including the rule that a remediation kind
    /// skips devices with nothing ticked of its family, which exists because handing
    /// one an empty allow list produces a job that reports success having installed
    /// nothing. That belongs somewhere a test can reach it; this file has no test
    /// module, and the crate's only gates are a compile check and clippy.
    ///
    /// `None` when `kind` is not available from `source` — a device-level selection
    /// has no patch rows to target (`util::build_device_action_request`).
    pub(in crate::app) fn build_request(
        self,
        kind: ActionKind,
        source: SelectionSource,
    ) -> Option<ActionRequest> {
        let opts = util::RunOptions {
            // Only for a script that declares a kbAllowList: the checkbox is hidden
            // for any other, and a hidden tick must not decide what is sent.
            use_kb_targeting: self.actions.use_kb_targeting.get_untracked()
                && self.picked_script_accepts_kb_allow_list(),
            // Only while Settings allows offline targets, like the window override
            // below: the checkbox is disabled otherwise, and its old tick stays.
            include_offline: self.actions.include_offline.get_untracked()
                && self
                    .settings
                    .saved_actions
                    .with_untracked(util::offline_targets_offered),
            // Only while the checkbox is on screen: a tick left behind after the
            // window stopped being enforced (or overridable) must not ride along.
            override_window: self.actions.override_window.get_untracked()
                && self
                    .settings
                    .saved_actions
                    .with_untracked(util::window_override_offered),
            dry_run: self.actions.dry_run.get_untracked(),
            script_reboot: self.actions.script_reboot.get_untracked(),
            run_as: self.actions.run_as.get_untracked(),
            reboot_mode_forced: self.actions.reboot_mode.get_untracked() == "FORCED",
            reason: self.actions.reason.get_untracked(),
            script_id: self.actions.script_id.get_untracked(),
            script_name: {
                let id = self.actions.script_id.get_untracked();
                self.actions
                    .scripts
                    .with_untracked(|s| s.iter().find(|s| Some(s.id) == id).map(|s| s.name.clone()))
            },
            script_params: self.actions.script_params.get_untracked(),
        };
        match source {
            SelectionSource::PatchRows => Some(
                self.actions
                    .selected
                    .with_untracked(|sel| util::build_action_request(kind, sel, &opts)),
            ),
            SelectionSource::Devices => self
                .actions
                .device_selected
                .with_untracked(|sel| util::build_device_action_request(kind, sel, &opts)),
        }
    }

    /// Whether the script picked in the script picker declares a `kbAllowList`
    /// (unknown or unpicked is no). Untracked, for `build_request`.
    fn picked_script_accepts_kb_allow_list(self) -> bool {
        let id = self.actions.script_id.get_untracked();
        self.actions.scripts.with_untracked(|list| {
            list.iter()
                .any(|s| Some(s.id) == id && s.accepts_kb_allow_list)
        })
    }

    /// Asks the backend what `kind` would do against `source`'s selection and opens
    /// the confirmation modal.
    pub(in crate::app) fn open_plan(self, kind: ActionKind, source: SelectionSource) {
        if !self.can_act() {
            if let Some(reason) = self.blocked_reason_untracked() {
                self.notify(Toast::err(reason));
            }
            return;
        }
        let Some(request) = self.build_request(kind, source) else {
            if let Some(why) = util::source_disabled_reason(source, kind) {
                self.notify(Toast::err(why));
            }
            return;
        };
        if request.device_ids.is_empty() {
            self.notify(Toast::err(util::nothing_selected_reason(source)));
            return;
        }
        self.plan_request(request, source == SelectionSource::PatchRows);
    }

    /// Re-opens the plan → confirm flow for failed jobs, rebuilt from what each job
    /// recorded (`util::retry_request`). Never dispatches: the rebuilt request has no
    /// confirm token, so the backend re-plans it, re-runs every guardrail and binds a
    /// fresh approval to it exactly as for a first dispatch.
    pub(in crate::app) fn retry_jobs(self, job_ids: &[u64]) {
        if !self.can_act() {
            if let Some(reason) = self.blocked_reason_untracked() {
                self.notify(Toast::err(reason));
            }
            return;
        }
        let rebuilt = self.actions.jobs.with_untracked(|jobs| {
            let picked: Vec<&JobReport> = job_ids
                .iter()
                .filter_map(|id| jobs.iter().find(|j| j.id == *id))
                .collect();
            util::retry_request(&picked)
        });
        match rebuilt {
            Ok(request) => self.plan_request(request, false),
            Err(e) => self.notify(Toast::err(e)),
        }
    }

    /// Plans `request` and holds it in the confirmation modal.
    fn plan_request(self, request: ActionRequest, dry_run_shown: bool) {
        self.actions.confirm_input.set(String::new());
        self.actions.dispatch_error.set(None);
        self.actions.dispatching.set(true);
        self.actions.planning.set(true);
        let epoch = self.session.epoch();
        spawn_local(async move {
            let reply = api::plan_action(request.clone()).await;
            self.actions.planning.set(false);
            // The flag is this task's to release either way: `clear_session` leaves
            // it alone because a dispatch in flight owns it too, and nothing else
            // can plan while it is set.
            self.actions.dispatching.set(false);
            // A plan for the ended session (maybe another tenant's) must not reopen
            // its dialog over the new one; the backend would refuse its token anyway.
            if self.session.outlived(epoch) {
                return;
            }
            match reply {
                Ok(plan) => self.actions.pending.set(Some(PendingAction {
                    request,
                    plan,
                    dry_run_shown,
                })),
                Err(e) => self.notify(Toast::err(e)),
            }
        });
    }

    pub(in crate::app) fn cancel_plan(self) {
        self.actions.pending.set(None);
        self.actions.confirm_input.set(String::new());
        self.actions.dispatch_error.set(None);
    }

    /// Asks for a fresh plan — and so a fresh confirm token — for the request held
    /// in the dialog, after a dispatch from it failed and spent the old token.
    ///
    /// Re-plans the *same* request rather than rebuilding it from the selection:
    /// the dialog is still showing what the operator approved, and the backend
    /// re-checks every guardrail against current state either way.
    pub(in crate::app) fn replan(self) {
        let Some(pending) = self.actions.pending.get_untracked() else {
            return;
        };
        let mut request = pending.request;
        request.confirm_token = None;
        let dry_run_shown = pending.dry_run_shown;
        self.actions.dispatching.set(true);
        let epoch = self.session.epoch();
        spawn_local(async move {
            let reply = api::plan_action(request.clone()).await;
            // As in `plan_request`: release the flag, then drop a reply from an
            // ended session — `clear_session` already closed this dialog.
            self.actions.dispatching.set(false);
            if self.session.outlived(epoch) {
                return;
            }
            match reply {
                Ok(plan) => {
                    self.actions.dispatch_error.set(None);
                    self.actions.confirm_input.set(String::new());
                    self.actions.pending.set(Some(PendingAction {
                        request,
                        plan,
                        dry_run_shown,
                    }));
                }
                Err(e) => self
                    .actions
                    .dispatch_error
                    .set(Some(format!("Couldn't re-plan: {e}"))),
            }
        });
    }

    /// Dispatches the plan currently held in the modal.
    pub(in crate::app) fn confirm_plan(self) {
        let Some(pending) = self.actions.pending.get_untracked() else {
            return;
        };
        let mut request = pending.request;
        request.confirm_token = pending.plan.confirm_token.clone();
        // A dry run changes nothing on the device, so the results on screen are not
        // stale after it. `dry_run` defaults on, so without this every default
        // "Preview on N devices" raised the amber banner and its Refresh link forced
        // a whole-fleet refetch for nothing.
        let mutating = request.kind.is_mutating() && !request.dry_run;
        let dry_run = request.dry_run;
        let label = request.kind.label().to_string();

        self.actions.dispatching.set(true);
        spawn_local(async move {
            match api::run_action(request).await {
                Ok(batch) => {
                    self.actions.pending.set(None);
                    self.actions.confirm_input.set(String::new());
                    // An override is for *this* dispatch. Left ticked, it would
                    // silently bypass the window for every later one too.
                    self.actions.override_window.set(false);
                    // Seed from the response rather than re-fetching; the backend
                    // poller advances these rows over `action:progress`, which may
                    // already have delivered them — hence merge, not append.
                    self.actions
                        .jobs
                        .update(|jobs| util::merge_jobs(jobs, batch.jobs.clone()));
                    if mutating && batch.dispatched > 0 {
                        // The on-screen result predates the change we just made.
                        self.actions.results_stale.set(true);
                    }
                    if batch.dispatched > 0 {
                        self.live_jobs.wake();
                    }
                    // Stays on this tab: the operator often has a second dispatch
                    // to send from the same selection (Software after OS). It used
                    // to switch to Jobs, so every follow-up was a round trip. The
                    // toast offers Jobs, the tab counts what is in flight, and the
                    // batch is announced when it settles.
                    let failed = batch
                        .jobs
                        .iter()
                        .filter(|j| matches!(j.state, JobState::Failed(_)))
                        .count();
                    let msg =
                        util::dispatch_toast(batch.dispatched, failed, batch.skipped, dry_run);
                    let toast = if util::dispatch_toast_is_error(batch.dispatched, failed) {
                        Toast::err(msg)
                    } else {
                        Toast::ok(msg)
                    };
                    self.notify(toast.with_action(ToastAction::ViewJobs));
                    // A batch already settled as it returned (every device skipped,
                    // say) is said by the toast above; watching it would only announce
                    // it later, on some unrelated job's update.
                    if batch.jobs.iter().any(|j| !j.state.is_terminal()) {
                        self.actions.watched.update(|w| {
                            w.push(util::WatchedBatch {
                                job_ids: batch.jobs.iter().map(|j| j.id).collect(),
                                label,
                                dry_run,
                            })
                        });
                    }
                }
                // Kept in the dialog, which stays open: a toast behind the overlay
                // vanished after a few seconds and left a Run button that could
                // only fail again, its single-use token already spent.
                Err(e) if util::dispatch_error_keeps_dialog(e.code.as_deref()) => {
                    self.actions.dispatch_error.set(Some(e.message));
                }
                // The batch went out; only its reply failed to decode. Re-plan would
                // send it again, so close the dialog and point at Jobs, which the
                // backend's job store fills regardless. Treated like the Ok arm
                // without the count: a spurious stale banner is the worst case.
                Err(e) if e.code.as_deref() == Some(crate::types::ERR_REPLY_UNREADABLE) => {
                    self.actions.pending.set(None);
                    self.actions.confirm_input.set(String::new());
                    self.actions.dispatch_error.set(None);
                    self.actions.override_window.set(false);
                    if mutating {
                        self.actions.results_stale.set(true);
                    }
                    self.live_jobs.wake();
                    self.notify(
                        Toast::err(format!(
                            "Dispatched, but the reply could not be read ({}). Check Jobs before sending again.",
                            e.message
                        ))
                        .with_action(ToastAction::ViewJobs),
                    );
                    self.refresh_jobs();
                }
                // A partial dispatch from an ended session: `clear_session` has
                // usually closed the dialog already, so an error set there would never
                // be seen, and the dialog's Re-plan would re-send to devices that
                // already acted. Close it and say what happened where it is seen.
                Err(e) => {
                    self.actions.pending.set(None);
                    self.actions.confirm_input.set(String::new());
                    self.actions.dispatch_error.set(None);
                    self.notify(Toast::err(e.message));
                }
            }
            self.actions.dispatching.set(false);
            self.actions.dispatch_progress.set(None);
        });
    }

    /// Announces every watched dispatch whose jobs have all settled, in one toast.
    /// Called after every merge of job rows. The toast slot holds one message, so
    /// an error on screen is not replaced: the batches stay watched and this tries
    /// again once the error has had its time.
    pub(in crate::app) fn announce_settled_batches(self) {
        let error_showing = self
            .ui
            .toast
            .with_untracked(|t| t.as_ref().is_some_and(|t| t.error));
        if error_showing {
            gloo_timers::callback::Timeout::new(12_500, move || self.announce_settled_batches())
                .forget();
            return;
        }
        let mut done = Vec::new();
        self.actions.jobs.with_untracked(|jobs| {
            self.actions
                .watched
                .update(|w| done = util::take_finished_batches(w, jobs));
        });
        if !done.is_empty() {
            self.notify(Toast::ok(done.join(" ")).with_action(ToastAction::ViewJobs));
        }
    }

    pub(in crate::app) fn refresh_jobs(self) {
        if self.session.web_mode.get_untracked() || self.session.is_demo_untracked() {
            return;
        }
        let epoch = self.session.epoch();
        spawn_local(async move {
            let reply = api::list_jobs().await;
            // `clear_session` emptied the list the backend had just dropped.
            if self.session.outlived(epoch) {
                return;
            }
            if let Ok(jobs) = reply {
                self.actions.jobs.set(jobs);
                self.announce_settled_batches();
            }
        });
    }

    pub(in crate::app) fn clear_job_history(self) {
        spawn_local(async move {
            match api::clear_jobs().await {
                Ok(jobs) => self.actions.jobs.set(jobs),
                Err(e) => self.notify(Toast::err(e)),
            }
        });
    }
}
