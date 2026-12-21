//! Planning: resolves a request down to exactly what would be dispatched, so
//! `plan_action` and `run_action` share one answer.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::ActionRequest;
use super::confirm::{canonical_parameters, request_hash};
use crate::actions::{
    ActionKind, ActionPlan, CachedFamily, ConfirmBinding, DryRunSupport, PlanInput, PlannedTarget,
    TargetListSupport, accepts_target_list, fmt_ts, plan,
};
use crate::api::actions::ScriptRef;
use crate::error::UiError;
use crate::model::{AutomationScript, PatchType};
use crate::settings::ActionSettings;
use crate::state::AppState;

/// The `parameters` string sent to each device, keyed by device id.
///
/// `BTreeMap` rather than `HashMap` so the canonical rendering below — and thus the
/// confirmation hash — does not depend on iteration order.
///
/// Three shapes, one function, because they must agree: `Script` sends one
/// hand-composed string to every device; a remediation kind composes a *distinct*
/// string per device from that device's ticked patches; a native endpoint takes no
/// parameters at all.
pub(super) fn per_device_parameters(req: &ActionRequest) -> BTreeMap<i64, String> {
    if !req.kind.runs_a_script() {
        return BTreeMap::new();
    }
    if let Some(verbatim) = typed_parameters(req) {
        return req
            .device_ids
            .iter()
            .map(|id| (*id, verbatim.to_string()))
            .collect();
    }
    // Otherwise compose from that device's own targets. `device_targets` is empty
    // when nothing is being targeted (KB targeting off, or a script that takes no
    // allow list), which yields the same empty-list string for every device.
    req.device_ids
        .iter()
        .map(|id| {
            let targets = req.device_targets.get(id).cloned().unwrap_or_default();
            (
                *id,
                crate::actions::build_parameters(req.kind, &targets, req.reboot, req.dry_run),
            )
        })
        .collect()
}

/// The hand-typed `parameters` string, if this request sends one.
///
/// A hand-written string is batch-wide by nature and is sent verbatim — the toolkit
/// never rewrites what the operator typed. Only `Script` honors one: the remediation
/// kinds have no field to type it in, and honoring one there would silently discard
/// the per-device targeting that is their entire purpose.
pub(super) fn typed_parameters(req: &ActionRequest) -> Option<&str> {
    if req.kind != ActionKind::Script {
        return None;
    }
    req.parameters
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
}

/// The targets [`per_device_parameters`] will compose into parameter strings — only
/// those of devices in the request, and none when nothing is composed (a native
/// endpoint, or a typed string sent verbatim). This is what `plan()` checks, so the
/// guardrails see exactly the targets that reach NinjaOne.
pub(super) fn composed_targets(req: &ActionRequest) -> Vec<&str> {
    if !req.kind.runs_a_script() || typed_parameters(req).is_some() {
        return Vec::new();
    }
    // Only the targets belonging to devices actually in this request count — a
    // frontend that left stale entries in the map must not satisfy the "something is
    // selected" guardrail with patches for devices it is not dispatching to.
    req.device_ids
        .iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|id| req.device_targets.get(id))
        .flatten()
        .map(String::as_str)
        .collect()
}

/// A hand-picked script with KB targeting on, dispatched to a device that has
/// nothing ticked, receives an empty allow list. Not a blocker — the operator chose
/// those devices and the script may do something useful without a list — but a
/// remediation script would install nothing on them, and the per-device preview
/// alone is easy to skim past when it runs to 25 lines.
///
/// Only when the list is composed: a typed parameter string is sent verbatim and
/// composes nothing, so warning that some devices "would be sent an empty allow
/// list" described a string the dispatch never sends.
pub(super) fn empty_allow_list_warning(
    req: &ActionRequest,
    eligible: &[PlannedTarget],
) -> Option<String> {
    if req.kind != ActionKind::Script
        || req.device_targets.is_empty()
        || typed_parameters(req).is_some()
    {
        return None;
    }
    let empty = untargeted_names(eligible, &req.device_targets);
    (!empty.is_empty()).then(|| {
        format!(
            "{} device(s) have no selected patches and would be sent an empty allow list ({}). \
             A script that only installs from that list will do nothing on them.",
            empty.len(),
            summarize_names(&empty)
        )
    })
}

/// The execution identity a script-running request is dispatched with, `None` for
/// the native endpoints (they run as NinjaOne's agent). A blank Run-as means the
/// Settings default, resolved here once so the confirmation binds and the dispatch
/// sends the same value — `run_action` used to re-read Settings after the token
/// check, so the default could change under an approval.
pub(super) fn resolve_run_as(req: &ActionRequest, settings: &ActionSettings) -> Option<String> {
    req.kind.runs_a_script().then(|| {
        req.run_as
            .clone()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| settings.run_as.clone())
    })
}

/// What the operator is shown in the confirmation dialog.
///
/// One line per device when the strings differ (remediation), the bare string when
/// they don't (a hand-driven script) — the toolkit never sends a `parameters` string
/// the operator has not seen, and with per-device targeting that means all of them.
pub(super) fn parameters_preview(
    params: &BTreeMap<i64, String>,
    eligible: &[PlannedTarget],
) -> Option<String> {
    if params.is_empty() {
        return None;
    }
    let mut distinct = params.values().collect::<BTreeSet<_>>();
    if distinct.len() <= 1 {
        return distinct.pop_first().cloned();
    }
    Some(
        eligible
            .iter()
            .filter_map(|t| {
                params
                    .get(&t.device_id)
                    .map(|p| format!("{} → {p}", t.device_name))
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// Eligible devices that would be dispatched to with no target list of their own —
/// no entry, or an empty one.
pub(super) fn untargeted_names<'a>(
    eligible: &'a [PlannedTarget],
    device_targets: &HashMap<i64, Vec<String>>,
) -> Vec<&'a str> {
    eligible
        .iter()
        .filter(|t| {
            !device_targets
                .get(&t.device_id)
                .is_some_and(|targets| !targets.is_empty())
        })
        .map(|t| t.device_name.as_str())
        .collect()
}

/// The blocker for a remediation that would reach a device with nothing of its own
/// to install, or `None`.
///
/// `plan()` only sees the batch's targets as a whole, so a request naming a device
/// it held no targets for passed every check, and the dispatch-site refusal tested
/// the composed string — which is never empty, since it always carries
/// `rebootBehavior` and `dryRun`. The script then ran with an empty list. The
/// frontend never builds such a request; the backend is the boundary. When nothing
/// at all is targeted, `plan()`'s own "No patches selected" already says so.
pub(super) fn untargeted_remediation_blocker(
    kind: ActionKind,
    eligible: &[PlannedTarget],
    device_targets: &HashMap<i64, Vec<String>>,
    any_targets: bool,
) -> Option<String> {
    if !kind.is_remediation() || !any_targets {
        return None;
    }
    let empty = untargeted_names(eligible, device_targets);
    (!empty.is_empty()).then(|| {
        format!(
            "{} device(s) have no selected {} patches, so the remediation script would run there \
             with an empty list and install nothing ({}). Clear the selection and tick the patch \
             rows again.",
            empty.len(),
            crate::actions::patch_family_label(kind),
            summarize_names(&empty)
        )
    })
}

/// Lives beside `plan()` now, which needs it for the Apply-all preview warning.
pub(super) use crate::actions::summarize_names;

/// The script a request will actually run. For a remediation kind it comes from
/// Settings, never from the request — a stale frontend must not be able to name its
/// own script and inherit the remediation kind's guardrails.
fn resolve_script(req: &ActionRequest, settings: &ActionSettings) -> Option<ScriptRef> {
    if req.kind.is_remediation() {
        return crate::actions::remediation_script_id(req.kind, settings)
            .map(|id| ScriptRef::Script { id });
    }
    match (req.script_id, req.script_uid.clone()) {
        (Some(id), _) => Some(ScriptRef::Script { id }),
        (None, Some(uid)) => Some(ScriptRef::Action { uid }),
        _ => None,
    }
}

/// Whether the script `req` resolves to can honor a dry run — see [`DryRunSupport`].
///
/// Pure over the library listing so it is testable; `library` is `Err` when the
/// listing could not be read. Hand-typed parameters are refused before the library
/// is consulted: they are sent verbatim, so even a script that reads `dryRun` would
/// not be told to preview unless the operator happened to type it — and the toolkit
/// never rewrites what was typed. Refusing is the safer of the two options (the
/// other was appending `dryRun=true` when the string lacks it), because it keeps
/// "what you typed is what is sent" and leaves no parsing of a free-form string
/// between the operator and a live run.
pub(super) fn dry_run_support(
    req: &ActionRequest,
    script: Option<&ScriptRef>,
    library: Result<&[AutomationScript], &str>,
) -> DryRunSupport {
    if typed_parameters(req).is_some() {
        return DryRunSupport::TypedParameters;
    }
    let id = match script {
        Some(ScriptRef::Script { id }) => *id,
        Some(ScriptRef::Action { .. }) => return DryRunSupport::BuiltInAction,
        // No script at all is its own blocker ("No script selected", or the
        // remediation kind's "No remediation script configured").
        None => return DryRunSupport::NotChecked,
    };
    let library = match library {
        Ok(list) => list,
        Err(why) => return DryRunSupport::Unverified(format!("the script library: {why}")),
    };
    match library.iter().find(|s| s.id == id) {
        Some(s) if s.accepts_dry_run() => DryRunSupport::Declared,
        Some(s) => DryRunSupport::NotDeclared {
            script: s.name.clone().unwrap_or_else(|| format!("Script #{id}")),
        },
        None => DryRunSupport::Unverified(format!("script #{id} is not in the library")),
    }
}

/// Whether the script `req` resolves to can take the target list composed for it — see
/// [`TargetListSupport`].
///
/// Asked only when a list is composed: a typed string is sent verbatim, whatever is
/// ticked. `library` is as [`check_script`] takes it, which speaks for a library that
/// could not be read or does not hold the script.
pub(super) fn target_list_support(
    req: &ActionRequest,
    script: Option<&ScriptRef>,
    library: Option<Result<&[AutomationScript], &str>>,
) -> TargetListSupport {
    if composed_targets(req).is_empty() {
        return TargetListSupport::NotChecked;
    }
    let (Some(ScriptRef::Script { id }), Some(Ok(library))) = (script, library) else {
        return TargetListSupport::NotChecked;
    };
    match library.iter().find(|s| s.id == *id) {
        Some(s) if accepts_target_list(req.kind, s) => TargetListSupport::Declared,
        Some(s) => TargetListSupport::NotDeclared {
            script: s.name.clone().unwrap_or_else(|| format!("Script #{id}")),
        },
        None => TargetListSupport::NotChecked,
    }
}

/// What the library says about the script a request resolved to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ScriptCheck {
    /// How the confirmation dialog names it.
    pub(super) label: Option<String>,
    pub(super) blocker: Option<String>,
    pub(super) warning: Option<String>,
}

/// Holds a library script to the library before it is dispatched: one that is not
/// there, or is deactivated, is a blocker. `library` is `None` when it was not read
/// (a built-in action, or no script at all) and `Err` when the read failed — a
/// warning, not a blocker, so a listing outage does not stop a script NinjaOne
/// would still run.
pub(super) fn check_script(
    script: Option<&ScriptRef>,
    library: Option<Result<&[AutomationScript], &str>>,
) -> ScriptCheck {
    let id = match script {
        Some(ScriptRef::Script { id }) => *id,
        Some(ScriptRef::Action { uid }) => {
            return ScriptCheck {
                label: Some(format!("Built-in action {uid}")),
                ..ScriptCheck::default()
            };
        }
        None => return ScriptCheck::default(),
    };
    let unnamed = format!("Script #{id}");
    let found = match library {
        Some(Ok(list)) => list.iter().find(|s| s.id == id),
        Some(Err(why)) => {
            return ScriptCheck {
                warning: Some(format!(
                    "Could not read the automation library to confirm script #{id} ({why}). \
                     Check the id before running."
                )),
                label: Some(unnamed),
                blocker: None,
            };
        }
        None => {
            return ScriptCheck {
                label: Some(unnamed),
                ..ScriptCheck::default()
            };
        }
    };
    let Some(found) = found else {
        return ScriptCheck {
            blocker: Some(format!(
                "Script #{id} is not in the NinjaOne automation library. Check the script id \
                 in Settings."
            )),
            label: Some(unnamed),
            warning: None,
        };
    };
    let label = match found.name.as_deref() {
        Some(name) => format!("{name} (#{id})"),
        None => unnamed,
    };
    ScriptCheck {
        blocker: (found.active == Some(false))
            .then(|| format!("{label} is deactivated in the NinjaOne automation library.")),
        label: Some(label),
        warning: None,
    }
}

/// The patch family whose cached current patches a plan reads: the backlog a native
/// apply installs (the Apply-all preview) or the records a remediation's targets are
/// checked against (the REJECTED warning). `None` for every other kind.
fn cached_family(kind: ActionKind) -> Option<PatchType> {
    match kind {
        ActionKind::OsPatchApply | ActionKind::OsPatchRemediate => Some(PatchType::Os),
        ActionKind::SoftwarePatchApply | ActionKind::SoftwarePatchRemediate => {
            Some(PatchType::Software)
        }
        _ => None,
    }
}

/// A planned request, resolved down to exactly what would be dispatched.
///
/// The parameters and the script ride along with the plan because all three must be
/// derived from one pass: the confirmation hash covers them, and `run_action` sends
/// them. Recomputing any of them separately is how the approved request and the
/// dispatched one drift apart.
pub(super) struct PlannedAction {
    pub(super) plan: ActionPlan,
    /// Device id → the `parameters` string that device will be sent.
    pub(super) parameters: BTreeMap<i64, String>,
    pub(super) script: Option<ScriptRef>,
    /// The identity sent as `runAs`, after defaulting a blank request to Settings.
    /// `None` for the native endpoints.
    pub(super) run_as: Option<String>,
}

impl PlannedAction {
    /// The confirmation fingerprint of `req` as planned here, eligible devices
    /// included.
    pub(super) fn hash(&self, req: &ActionRequest) -> String {
        request_hash(
            req,
            &canonical_parameters(&self.parameters),
            self.script.as_ref(),
            self.run_as.as_deref(),
            &self.plan.eligible_ids(),
        )
    }

    /// What a token issued for this plan is bound to.
    pub(super) fn binding(&self, req: &ActionRequest) -> ConfirmBinding {
        ConfirmBinding {
            hash: self.hash(req),
            targets: self.plan.eligible_ids(),
        }
    }
}

/// Shared planning path for `plan_action` and `run_action`, so the two can never
/// disagree about what the guardrails say.
pub(super) async fn build_plan(
    state: &AppState,
    req: &ActionRequest,
) -> Result<PlannedAction, UiError> {
    let settings = state.settings_snapshot().actions;
    // Borrowed out of the warm caches: this runs on every plan *and* every confirm,
    // and used to deep-clone the whole fleet (and all three lookup lists) to read it.
    let (devices, devices_fetched_at) = state
        .fleet_devices_with_time(None)
        .await
        .map_err(UiError::from)?;
    let org_names = state.org_names().await.map_err(UiError::from)?;

    let targets = composed_targets(req);
    let script = resolve_script(req, &settings);
    // Only a dry run of a script needs the library, so nothing else pays for the
    // round trip. It is re-read on confirm too (`run_action` re-plans), so a script
    // edited to drop `dryRun` between review and confirm is refused rather than run.
    //
    // A live run of a library script reads it too. It used not to ("nothing else
    // pays for the round trip"), which left the dangerous half unchecked: a
    // remediation id mistyped in Settings ran whatever script held that number,
    // as SYSTEM, and the dialog named only the kind.
    let library = if req.kind.runs_a_script()
        && (req.dry_run || matches!(script, Some(ScriptRef::Script { .. })))
    {
        Some(
            state
                .api
                .automation_scripts()
                .await
                .map_err(|e| format!("{e:#}")),
        )
    } else {
        None
    };
    let library = library
        .as_ref()
        .map(|l| l.as_deref().map_err(String::as_str));
    let dry_run_support = match library {
        Some(library) if req.dry_run => dry_run_support(req, script.as_ref(), library),
        _ => DryRunSupport::NotChecked,
    };
    let target_list_support = target_list_support(req, script.as_ref(), library);
    let script_check = check_script(script.as_ref(), library);
    // Read-only peek at the patch caches: neither the preview nor the REJECTED
    // check ever triggers a fetch. A copy fetched for one scope is read only when
    // the inventory places every target in it — a target it never asked about
    // would otherwise preview as "nothing approved".
    let cached = cached_family(req.kind).and_then(|f| {
        state.cached_current_patches(f, |scope| {
            req.device_ids
                .iter()
                .all(|id| devices.iter().any(|d| d.id == *id && scope.names(d)))
        })
    });
    let mut p = plan(PlanInput {
        kind: req.kind,
        device_ids: &req.device_ids,
        devices: &devices,
        org_names: &org_names,
        settings: &settings,
        include_offline: req.include_offline,
        override_window: req.override_window,
        reboot_mode: req.reboot_mode,
        reboot: req.reboot,
        dry_run: req.dry_run,
        targets: &targets,
        dry_run_support,
        target_list_support,
        current_patches: cached.as_ref().map(|(patches, fetched_at)| CachedFamily {
            patches: patches.as_slice(),
            fetched_at: *fetched_at,
        }),
        now: jiff::ZonedDateTime::now(),
    });

    let parameters = per_device_parameters(req);
    p.parameters_preview = parameters_preview(&parameters, &p.eligible);
    p.devices_fetched_at = Some(fmt_ts(devices_fetched_at));
    let run_as = resolve_run_as(req, &settings);
    p.script = script_check.label;
    p.run_as = run_as.clone();
    p.blockers.extend(script_check.blocker);
    p.warnings.extend(script_check.warning);

    // Request-shape problems the pure planner can't see, since they depend on
    // settings and on which script was picked.
    if req.kind == ActionKind::Script && req.script_id.is_none() && req.script_uid.is_none() {
        p.blockers
            .push("No script selected. Choose one from the automation library.".into());
    }
    if let Some(blocker) = untargeted_remediation_blocker(
        req.kind,
        &p.eligible,
        &req.device_targets,
        !targets.is_empty(),
    ) {
        p.blockers.push(blocker);
    }
    // A cold cache is no warning rather than a guess: the rows the operator ticked
    // showed each patch's status.
    if let Some((patches, _)) = &cached
        && let Some(warning) = crate::actions::rejected_targets_warning(
            req.kind,
            &p.eligible,
            &req.device_targets,
            patches,
        )
    {
        p.warnings.push(warning);
    }
    p.warnings
        .extend(empty_allow_list_warning(req, &p.eligible));
    if req.kind == ActionKind::Reboot
        && req
            .reason
            .as_ref()
            .map(|r| r.trim().is_empty())
            .unwrap_or(true)
    {
        // The reason lands in NinjaOne's own activity feed, so it doubles as a
        // server-side audit record the toolkit can't forge or lose.
        p.blockers.push(
            "A reboot needs a stated reason — it is recorded in NinjaOne's activity feed.".into(),
        );
    }
    Ok(PlannedAction {
        plan: p,
        parameters,
        script,
        run_as,
    })
}
