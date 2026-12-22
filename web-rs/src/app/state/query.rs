//! Running a query and owning its result: the Run/refresh/auto-refresh paths, the
//! queued run, the post-refresh selection prune, the demo query, drill-downs from
//! the rollups, and clearing the result on a session change.

use super::*;

impl AppState {
    /// Snapshots the active filters for the applied-filter labels, resolving org/loc/role
    /// ids to display names and severity raw values to labels. All reads are untracked
    /// (this runs imperatively at Run time, not inside a reactive scope).
    pub(in crate::app) fn snapshot_filters(self) -> AppliedFilters {
        let statuses = self.filters.statuses.get_untracked();
        // An operator reading "12 failures" must be able to see it meant "12 in 30
        // days" — see `util::needs_install_window`.
        let install_window = util::needs_install_window(&statuses).then(|| {
            util::install_window_label(
                self.filters.install_custom.get_untracked(),
                self.filters.install_days.get_untracked(),
                &self.filters.install_after_date.get_untracked(),
                &self.filters.install_before_date.get_untracked(),
            )
        });

        let organizations = util::names_for(
            &self.filters.org_ids.get_untracked(),
            self.lookups.orgs.get_untracked().into_iter(),
        );
        let locations = util::names_for(
            &self.filters.loc_ids.get_untracked(),
            self.lookups.locations.get_untracked().into_iter(),
        );
        let roles = util::names_for(
            &self.filters.role_ids.get_untracked(),
            self.lookups.roles.get_untracked().into_iter(),
        );
        let device_groups = util::names_for(
            &self.filters.group_ids.get_untracked(),
            self.lookups.device_groups.get_untracked().into_iter(),
        );
        let selected = self.filters.selected_classes.get_untracked();
        let os_types = self
            .lookups
            .node_classes
            .get_untracked()
            .into_iter()
            .filter(|nc| selected.contains(&nc.value))
            .map(|nc| nc.label)
            .collect();
        let sev_raw = self.filters.selected_severities.get_untracked();
        let severities = SEVERITY_OPTIONS
            .iter()
            .filter(|(v, _)| sev_raw.iter().any(|s| s == v))
            .map(|(_, label)| label.to_string())
            .collect();

        AppliedFilters {
            organizations,
            locations,
            roles,
            device_groups,
            os_types,
            os_name: non_empty(self.filters.os_name.get_untracked()),
            patch_type: self.filters.patch_type.get_untracked(),
            statuses,
            severities,
            search: non_empty(self.filters.search.get_untracked()),
            exploited_only: self.filters.exploited_only.get_untracked(),
            detected_window: self.filters.detected_window.get_untracked(),
            detected_after: self.filters.detected_after_date.get_untracked(),
            detected_before: self.filters.detected_before_date.get_untracked(),
            install_window,
        }
    }

    /// Manual **Run query** / filter change: re-scopes the cached whole-fleet data
    /// client-side (no refetch unless the cache is cold or past its staleness bound).
    pub(in crate::app) fn run_query(self) {
        self.run_query_inner(false, false);
    }

    /// Auto-refresh variant: flags a subtle `refreshing` state instead of the main
    /// `busy` one (so the Run-query button doesn't flicker each tick) and stays
    /// quiet about precondition failures. Forces a refetch of the live patch data —
    /// the point of the cadence is fresh patch state during a patching operation.
    pub(in crate::app) fn run_query_auto(self) {
        self.run_query_inner(true, true);
    }

    /// Manual ↻ **Refresh**: user-initiated refetch of the live patch data for the
    /// current filter (shows the main busy/progress, unlike the silent auto tick).
    pub(in crate::app) fn refresh_now(self) {
        self.run_query_inner(false, true);
    }

    /// Stops the query in flight. The backend drops its fetch and the pending
    /// `query_patches` call comes back cancelled, which is what clears the busy
    /// state — so a cancel the backend never hears leaves the run as it was. A run
    /// queued behind this one goes too: it was asked for before the cancel.
    pub(in crate::app) fn cancel_query(self) {
        self.run.queued.set(None);
        spawn_local(async move {
            if let Err(e) = api::cancel_query().await {
                self.notify(Toast::err(format!("Couldn't cancel the query: {e}")));
            }
        });
    }

    pub(in crate::app) fn run_query_inner(self, silent: bool, force: bool) {
        // An automatic refresh re-runs the query on screen, not whatever the controls
        // say now: a filter edited but not yet applied would otherwise land on the
        // next tick, re-scoping the results (and the selection kept across the
        // refresh) behind the operator's back. Every other run applies the controls.
        let reapply = silent
            .then(|| self.query.applied_args.get_untracked())
            .flatten();
        let args = reapply.clone().unwrap_or_else(|| self.filters.query_args());
        let statuses = args.statuses.clone();
        // The guard chain lives in `util::run_decision` so its ordering is testable;
        // this method only carries out the decision.
        match util::run_decision(
            self.run.busy.get_untracked(),
            self.run.refreshing.get_untracked(),
            silent,
            self.session.is_demo_untracked(),
            self.is_authed(),
            statuses.is_empty(),
        ) {
            util::RunDecision::AlreadyRunning => return,
            util::RunDecision::Queue => {
                self.run.queued.update(|q| *q = util::queue_run(*q, force));
                return;
            }
            util::RunDecision::Demo => {
                self.run_demo_query(silent);
                return;
            }
            util::RunDecision::NotSignedIn => {
                if !silent {
                    self.notify(Toast::err("Sign in to run a query"));
                }
                return;
            }
            util::RunDecision::NoStatusSelected => {
                if !silent {
                    self.notify(Toast::err("Select at least one status"));
                }
                return;
            }
            util::RunDecision::Run => {}
        }
        // Snapshot the filters driving this run; applied only if the query succeeds, so
        // a failed run leaves the snapshot matching the still-displayed prior result.
        // A re-run of the applied query keeps the snapshot it already has.
        let applied = reapply
            .is_none()
            .then(|| (args.clone(), self.snapshot_filters()));
        // Stamp this run so progress events from a superseded run are ignored, and
        // clear the previous run's counts.
        let seq = util::next_query_seq(self.run.query_seq.get_untracked());
        self.run.query_seq.set(seq);
        self.run.progress.set(Progress::default());
        let flag = if silent {
            self.run.refreshing
        } else {
            self.run.busy
        };
        let started = js_sys::Date::now();
        self.run.query_started_ms.set(started);
        flag.set(true);
        let sent = args.clone();
        let live_batches = self.actions.live_batches.get_untracked();
        spawn_local(async move {
            let outcome = api::query_patches(args, seq, force).await;
            // Apply only if this is still the newest run. Queries overlap routinely
            // (an auto-refresh tick fires while a manual Run is still paging the
            // fleet) and they do not resolve in start order, so without this a
            // superseded response could overwrite a newer one on screen — while the
            // backend, which now drops the superseded *cache* write, kept the newer
            // rows. The table would then disagree with paging and export.
            //
            // Not an early return: this run still owns the busy/refreshing flag it
            // set, and a manual Run superseded by a refresh tick would otherwise
            // leave `busy` stuck on forever.
            let superseded = util::is_superseded(self.run.query_seq.get_untracked(), seq);
            if superseded {
                flag.set(false);
                self.run_queued();
                return;
            }
            match outcome {
                Ok(r) => {
                    // The decisions — page, sort, what to fetch, what to keep — are
                    // `util::run_plan`'s, so they are testable; this arm carries
                    // them out. The page bound comes from whichever collection this
                    // view pages (`util::paged_total`, which also sizes the pager).
                    let grouped = self.query.group_by.get_untracked().is_some();
                    let same_query = self
                        .query
                        .applied_args
                        .with_untracked(|a| util::same_query(a.as_ref(), &sent));
                    let plan = util::run_plan(util::RunContext {
                        silent,
                        same_query,
                        grouped,
                        rows_total: r.rows_total,
                        groups_total: self.query.groups_total.get_untracked(),
                        page_size: PATCHES_PAGE_SIZE,
                        current_page: self.query.patches_page.get_untracked(),
                        current_sort: self.query.patches_sort.get_untracked(),
                        sort_on_next_run: self.query.sort_on_next_run.get_untracked(),
                    });
                    self.query.patches_page.set(plan.page);
                    if !silent {
                        // A manual run lands on the sort a just-applied view link
                        // asked for (consumed here) or the canonical order; a silent
                        // one keeps the operator's sort and leaves the slot for the
                        // next manual run.
                        self.query.sort_on_next_run.set(None);
                        self.query.patches_sort.set(plan.sort);
                    }
                    // Fetch only the collection the active view renders, mirroring
                    // `set_group_by`. A grouped view is built from group headers and
                    // per-group member pages, none of which ride along with the
                    // summary — so without this the previous query's headers and
                    // cached members stayed on screen against the new result's counts,
                    // and re-ticking a checkbox could select a device/patch pair that
                    // isn't in the current result at all. `reset_members` also
                    // invalidates a member fetch still in flight, which would
                    // otherwise land old-result rows in the new view (and, from a
                    // group checkbox, in the selection). The flat rows behind a
                    // grouped view are never drawn, so fetching them alongside was a
                    // wasted round trip on every auto-refresh tick; switching back to
                    // flat re-fetches page 0 through `set_group_by`.
                    //
                    // The groups the operator had open survive a silent refresh: they
                    // stay open on their old members, each replaced once the new
                    // headers land. Every tick used to collapse them under the
                    // operator, then refetch and rebuild them.
                    if plan.reopen_groups {
                        self.query.keep_open_members();
                    } else {
                        self.query.reset_members();
                    }
                    match plan.fetch {
                        util::ViewFetch::Groups(page) => self.fetch_groups(page),
                        util::ViewFetch::SeedFirstPage => {
                            // Page 0 ships inline with the summary (canonical order),
                            // so seed it directly. Stamped like a fetch, so a page
                            // request still in flight cannot overwrite it.
                            self.query.next_view_seq();
                            self.query
                                .page_rows
                                .set(r.rows.iter().cloned().map(Arc::new).collect());
                        }
                        util::ViewFetch::Rows(page) => self.fetch_page(page),
                    }
                    self.query.result.set(Some(r));
                    if let Some((args, snapshot)) = applied {
                        self.query.applied_args.set(Some(args));
                        self.query.applied_filters.set(Some(snapshot));
                    }
                    self.query.query_error.set(None);
                    if plan.keep_selection {
                        // Same query, fresher data: keep what the operator ticked,
                        // minus anything this refresh no longer lists.
                        self.prune_selection_after_refresh(seq, SelectionSource::PatchRows);
                        self.prune_selection_after_refresh(seq, SelectionSource::Devices);
                    } else {
                        // A new scope: a selection made against the previous result
                        // no longer describes what is on screen. Said out loud: it
                        // used to vanish without a word, and a run or a drill-down
                        // is easy to start with rows still ticked.
                        let had = self.actions.selected.with_untracked(|s| !s.is_empty())
                            || self
                                .actions
                                .device_selected
                                .with_untracked(|s| !s.is_empty());
                        self.clear_selection();
                        if had {
                            self.notify(Toast::ok(
                                "Selection cleared: it was made on the previous results.",
                            ));
                        }
                    }
                    if util::result_is_current(
                        self.actions.live_batches.get_untracked(),
                        live_batches,
                    ) {
                        self.actions.results_stale.set(false);
                    }
                    self.reload_device_detail();
                }
                // The operator's own Cancel: nothing failed, so no banner, and the
                // result on screen (if any) stands. The run's short life says
                // nothing about how long a query takes, so it is not recorded.
                Err(e) if util::query_was_cancelled(e.code.as_deref()) => {
                    self.notify(Toast::ok("Query cancelled."));
                    flag.set(false);
                    self.run_queued();
                    return;
                }
                // The toast announces the failure (aria-live); the banner keeps it
                // visible after the toast auto-dismisses, with the details and Retry.
                Err(e) => {
                    let announce = util::failure_cause(e.code.as_deref())
                        .map_or_else(|| e.message.clone(), str::to_string);
                    self.query.error_is_paging.set(false);
                    self.query.query_error_code.set(e.code);
                    self.query.query_error.set(Some(e.message));
                    self.notify(Toast::err(announce));
                    // A dead sign-in fails the query and signs the backend out;
                    // re-read the status so the top bar stops saying Connected.
                    self.session.refresh_auth();
                }
            }
            // Record the round-trip so the next run can show "Last run took Ns"
            // and drive the estimated progress bar.
            let now = js_sys::Date::now();
            self.run.last_duration_ms.set(Some(now - started));
            // A run restarts the cadence whether or not the one-second ticker saw
            // it in flight: a warm-cache Run lands between two ticks, and on the
            // `Running` hold alone the next automatic refresh could then fire
            // seconds after the result the operator just asked for.
            self.run.refresh_clock.set(util::RefreshClock::start(
                self.run.refresh_secs.get_untracked(),
                now,
            ));
            flag.set(false);
            self.run_queued();
        });
    }

    /// Starts the manual run queued behind the one that just settled, if any.
    fn run_queued(self) {
        let mut queued = self.run.queued.get_untracked();
        if let Some(force) = util::take_queued_run(
            &mut queued,
            self.run.busy.get_untracked(),
            self.run.refreshing.get_untracked(),
        ) {
            self.run.queued.set(queued);
            self.run_query_inner(false, force);
        }
    }

    /// Narrows the filters to one organization and shows the matching patch rows.
    ///
    /// The rollup tabs used to be terminal: reading "Contoso · 63% · 41 pending
    /// Critical/Important" gave the operator no way to reach those 41 rows except to
    /// scroll back to Filters, re-pick the org by hand, tick Severity, press Run and
    /// switch tabs. That is what made five tabs read as five disconnected reports
    /// rather than one console — and it was self-inflicted, because the whole fleet is
    /// already cached backend-side, so an org/severity narrowing is a client-side
    /// re-filter with zero HTTP calls.
    ///
    /// Matching on the display name is deliberate: the compliance rollup is keyed by
    /// org *name* (`ComplianceBucket.organization`) because that is what labels a row,
    /// and the backend's synthetic `(unknown)` bucket has no id at all. An unmatched
    /// name leaves the org scope alone rather than silently clearing it.
    pub(in crate::app) fn drill_to_org(self, organization: String) {
        let id = self
            .lookups
            .orgs
            .with_untracked(|orgs| orgs.iter().find(|o| o.name == organization).map(|o| o.id));
        match id {
            // Replaces the org scope rather than adding to it: a drill-down means
            // "show me this org's rows", not "add this org to whatever was picked".
            Some(id) => {
                self.filters.org_ids.set(vec![id]);
                self.reload_locations();
            }
            None => self.notify(Toast::err(format!(
                "No organization named \"{organization}\" in the current scope — showing every org."
            ))),
        }
        self.drill_run();
    }

    /// Narrows to a single severity band and shows the matching patch rows. Replaces
    /// the selection rather than adding to it, so clicking a chart segment shows that
    /// segment and not an accumulation of everything clicked before it.
    pub(in crate::app) fn drill_to_severity(self, severity: String) {
        self.filters.selected_severities.set(vec![severity]);
        self.drill_run();
    }

    /// Narrows to one patch by KB (or by name when the patch carries no KB — third
    /// party patches have no `kbNumber`) and shows the affected rows. `search_allowed`
    /// matches the needle against both fields, so one control covers both cases.
    pub(in crate::app) fn drill_to_patch(self, needle: String) {
        self.filters.search.set(needle);
        self.drill_run();
    }

    /// "Reset filters": the controls back on the starting query, the location list
    /// re-derived for the now-empty org scope. Not run — "Filters changed · Apply"
    /// says so, like any other edit.
    pub(in crate::app) fn reset_filters(self) {
        self.filters.reset();
        self.reload_locations();
    }

    /// Shared tail of every drill-down: re-run and land the operator on the rows.
    ///
    /// Flat view on purpose — a drill-down is a request to see *the rows behind this
    /// number*, and a grouped view would re-collapse them behind headers. The scope
    /// bar's pickers and the patch filter bar show what the drill-down applied, and
    /// "Reset filters" is the way back out.
    fn drill_run(self) {
        self.query.patches_page.set(0);
        self.set_group_by(None);
        self.ui.active_tab.set(Tab::Patches);
        self.run_query();
    }

    /// Adds `status` to the status filter and runs: the empty Failures tab's one
    /// click, instead of a trip to the Status picker and back.
    pub(in crate::app) fn include_status_and_run(self, status: &str) {
        self.filters.statuses.update(|s| {
            if !s.iter().any(|x| x == status) {
                s.push(status.to_string());
            }
        });
        self.run_query();
    }

    /// Demo-mode counterpart to `run_query`: filters the in-memory sample with the
    /// current facets (no backend, no auth) and recomputes the row count.
    pub(in crate::app) fn run_demo_query(self, silent: bool) {
        let statuses = self.filters.statuses.get_untracked();
        if statuses.is_empty() {
            if !silent {
                self.notify(Toast::err("Select at least one status"));
            }
            return;
        }
        let r = demo::filtered_result(
            &self.current_filter(),
            &self.filters.patch_type.get_untracked(),
            &statuses,
            Some(self.filters.install_days.get_untracked()),
        );
        self.query.patches_page.set(0);
        // A run returns to the canonical order — or the one a just-applied view link
        // asked for, consumed here — as on the live path; leaving the sort in place
        // drew a ▲ on a header over rows that were not sorted by it.
        self.query
            .patches_sort
            .set(self.query.sort_on_next_run.get_untracked());
        self.query.sort_on_next_run.set(None);
        // No backend to poll: the sample's running jobs, scoped to this result.
        self.live_jobs
            .jobs
            .set(Some(demo::sample_running_jobs(&r.rows)));
        self.query.result.set(Some(r));
        // Same reason as the live path: a grouped view's headers and members don't
        // ride along with the result, so they'd otherwise describe the last query.
        // Both fetches re-derive from `demo_rows()`, which reads the result just set.
        self.query.reset_members();
        if self.query.group_by.get_untracked().is_some() {
            self.fetch_groups(0);
        } else {
            self.fetch_page(0);
        }
        self.clear_selection();
        self.query.applied_args.set(Some(self.filters.query_args()));
        self.query
            .applied_filters
            .set(Some(self.snapshot_filters()));
        self.query.query_error.set(None);
        self.reload_device_detail();
    }

    /// Everything the backend drops on sign-out, sign-in, re-authorization and a
    /// tenant switch (`commands::auth::clear_session_state`): the cached result
    /// *and* the job store *and* any pending confirmation. The frontend used to
    /// refresh only the auth badge, so the table, the selection and the Jobs list
    /// stayed rendered over a cache that was already gone — the next page came back
    /// blank under "Rows 101–200 of N", and Export said "Run a query before
    /// exporting" beside a visible table.
    pub(in crate::app) fn clear_session(self) {
        self.clear_results();
        // A run from the ended session may still be in flight. The backend refuses
        // a store that lands after its own clear, but one that won *before* it
        // (and then awaited the baseline save) comes back `Ok` and would repaint
        // the old rows over a cache that is already gone. Moving the stamp makes
        // that reply superseded; the run still owns its busy flag and releases it
        // on the superseded path, so a Run pressed after the clear is queued, not
        // lost.
        self.run.query_seq.update(|s| *s = util::next_query_seq(*s));
        self.run.progress.set(Progress::default());
        // The same for every lookup-like load (the pickers, the script library,
        // the job list): a reply asked for in the ended session is dropped on
        // landing, so it cannot repaint the previous tenant's names. Its count
        // goes with it; a load started after this owns the counter.
        self.session.epoch.update(|e| *e = util::next_query_seq(*e));
        self.lookups.lookups_pending.set(0);
        self.lookups.lookups_failed.set(Vec::new());
        self.actions.scripts_loading.set(false);
        self.actions.scripts_error.set(None);
        self.actions.jobs.set(Vec::new());
        self.actions.watched.set(Vec::new());
        self.actions.script_dialog.set(false);
        self.actions.pending.set(None);
        self.actions.confirm_input.set(String::new());
        self.actions.dispatch_error.set(None);
        // A batch still being sent belongs to the session that ended. Its call goes on,
        // and says how it ended when it returns.
        self.actions.run.set(util::RunPhase::Idle);
        // Consent for one dispatch. It is cleared once sending starts, but a session can
        // end before that, and a tick must not carry into another operator's (or
        // tenant's) first dispatch.
        self.actions.override_window.set(false);
        // A library script id names a script in *this* tenant's library; carried
        // over it ran nothing (the picker showed "Select a script…" over it) or
        // another tenant's script that happens to share the number.
        self.actions.script_id.set(None);
        self.actions.script_params.set(String::new());
        self.actions.scripts.set(Vec::new());
        // A stored credential's id belongs to the tenant that issued it, like the
        // script id above: carried over it named another tenant's credential.
        self.actions.run_as.set(String::new());
        self.live_jobs.clear();
        // A run queued behind one from the old session would fire into the new
        // one (or, signed out, just to say "Sign in first").
        self.run.queued.set(None);
        self.query.sort_on_next_run.set(None);
    }

    /// [`clear_session`](Self::clear_session) for a session that goes on signed in:
    /// a sign-in that reused the saved grant, or a re-authorization. The auth
    /// effects in `App` load the lookups and scripts on a *transition* to signed in
    /// (or to able-to-act), and here the status may already have made it — the
    /// backend held a session at launch, its status landed while Sign in was
    /// pending, and both effects fired. The clear drops their replies (and empties
    /// the script list), and nothing would fire again, so the pickers stayed empty
    /// all session. Reload what was in flight, and the script list whenever
    /// actions are already available (`load_scripts` is a no-op otherwise, and the
    /// can-act effect loads it once they become so).
    pub(in crate::app) fn clear_session_and_reload(self) {
        let lookups_in_flight = self.lookups.lookups_pending.get_untracked() > 0;
        self.clear_session();
        if lookups_in_flight {
            self.load_lookups();
        }
        // The backend dropped its inventory with the session it cleared.
        self.prewarm_fleet();
        self.load_scripts();
    }

    /// Why auto-refresh is holding right now, if it is — see `util::refresh_hold`
    /// for the order. The signals make the label react at once; the DOM check
    /// covers any modal not listed here, and — like `hidden`, which is not a
    /// signal either — is picked up by the next one-second tick.
    pub(in crate::app) fn refresh_hold(self) -> Option<util::RefreshHold> {
        let dialog_open = util::confirmation_holds(
            self.actions.pending.with(Option::is_some),
            self.actions.dispatching.get(),
        ) || self.updates.update.with(Option::is_some)
            || self.ui.shortcuts_open.get()
            || self.ui.pending_view.with(Option::is_some)
            || self.ui.show_settings.get()
            || modal::any_modal_open();
        util::refresh_hold(
            self.run.refresh_paused.get(),
            self.sending().is_some(),
            dialog_open,
            api::document_hidden(),
            self.run.busy.get() || self.run.refreshing.get(),
        )
    }

    /// One tick of the auto-refresh ticker: advance the countdown and fire when it
    /// runs out. Off, or signed out, keeps the clock parked at a full cadence.
    pub(in crate::app) fn tick_auto_refresh(self) {
        let secs = self.run.refresh_secs.get_untracked();
        let now = js_sys::Date::now();
        // Untracked: this runs from a timer, outside any reactive context, and
        // `is_authed` / `refresh_hold` read tracked for the label's sake.
        if secs == 0 || !untrack(|| self.is_authed()) {
            self.run
                .refresh_clock
                .set(util::RefreshClock::start(secs, now));
            return;
        }
        let (clock, fire) = util::advance_refresh(
            self.run.refresh_clock.get_untracked(),
            secs,
            now,
            untrack(|| self.refresh_hold()),
        );
        self.run.refresh_clock.set(clock);
        if fire {
            self.run_query_auto();
        }
    }

    /// Picks a cadence (0 = Off). Restarts the countdown from the full cadence and
    /// lifts a pause: choosing a cadence is asking for it to run.
    pub(in crate::app) fn set_refresh_cadence(self, secs: u32) {
        self.run.refresh_secs.set(secs);
        self.run.refresh_paused.set(false);
        self.run
            .refresh_clock
            .set(util::RefreshClock::start(secs, js_sys::Date::now()));
    }

    /// Pause / Resume without losing the cadence. Says so when there is nothing to
    /// pause, since a shortcut gives no other feedback.
    pub(in crate::app) fn toggle_refresh_pause(self) {
        if self.run.refresh_secs.get_untracked() == 0 {
            self.notify(Toast::ok("Auto-refresh is off — pick a cadence to use it"));
            return;
        }
        self.run.refresh_paused.update(|p| *p = !*p);
    }

    /// Drops everything derived from the last query: the summary, the current page,
    /// grouping state, the applied-filter snapshot and any device selection made
    /// against those rows.
    pub(in crate::app) fn clear_results(self) {
        self.query.result.set(None);
        self.query.page_rows.set(Vec::new());
        self.query.patches_page.set(0);
        self.query.patches_sort.set(None);
        self.query.clear_groups();
        self.query.reset_members();
        // Invalidates a page/header request still in flight for the dropped result.
        self.query.next_view_seq();
        self.query.applied_filters.set(None);
        self.query.applied_args.set(None);
        self.query.query_error.set(None);
        self.clear_selection();
        self.actions.results_stale.set(false);
        self.close_device();
    }
}
