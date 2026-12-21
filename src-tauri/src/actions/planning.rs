//! Pure planning: `plan()` guardrails, the plan types, the "Apply all" preview.

use super::parameters::{is_sendable_title, kb_number, target_list_variable, uses_kb_encoding};
use super::*;
use crate::model::{Device, Patch, PatchStatus, RebootMode};
use crate::settings::{ActionSettings, MAX_DEVICES_PER_ACTION_CEILING};
use jiff::Timestamp;
use jiff::ZonedDateTime;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A device the action will be dispatched to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedTarget {
    pub device_id: i64,
    pub device_name: String,
    pub organization: String,
    pub offline: bool,
}

/// A device that was asked for but will not be dispatched to, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedTarget {
    pub device_id: i64,
    pub device_name: String,
    pub reason: String,
}

/// The outcome of planning an action: exactly what would happen, and whether it is
/// allowed to happen at all.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionPlan {
    pub summary: String,
    pub eligible: Vec<PlannedTarget>,
    pub skipped: Vec<SkippedTarget>,
    pub organizations: Vec<String>,
    /// Soft advisories — the action proceeds.
    pub warnings: Vec<String>,
    /// Hard stops. Non-empty means nothing will be dispatched and no confirmation
    /// token is issued.
    pub blockers: Vec<String>,
    pub reboot_expected: bool,
    pub dry_run: bool,
    /// The exact `parameters` string that will be sent, for scripts. Shown verbatim
    /// in the confirmation dialog — the toolkit never sends a string the operator
    /// has not seen.
    pub parameters_preview: Option<String>,
    /// The script this dispatch runs, as the library names it ("Name (#142)"), and
    /// the identity it runs as. Both are bound into the confirmation; shown so the
    /// operator approves what the token binds, not just a kind label. `None` for
    /// the native endpoints.
    pub script: Option<String>,
    pub run_as: Option<String>,
    /// What a native "Apply all" will install, per device, from the cached current
    /// patches. `None` for every other kind.
    pub apply_preview: Option<ApplyPreview>,
    /// True when this dispatch goes out *because* the operator overrode a closed
    /// maintenance window — recorded on the audit trail, so a bypass is never silent.
    pub window_overridden: bool,
    /// When the device inventory the offline check read was fetched — it is served
    /// from a cache up to 15 minutes old, so the dialog says how current "online"
    /// is. Set by `build_plan`; `None` from the pure planner.
    pub devices_fetched_at: Option<String>,
    pub confirm_token: Option<String>,
}

impl ActionPlan {
    pub fn is_blocked(&self) -> bool {
        !self.blockers.is_empty()
    }

    /// The ids of the devices this plan dispatches to, sorted: what the operator was
    /// shown it would run on, and what an approval of it is bound to.
    pub fn eligible_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self.eligible.iter().map(|t| t.device_id).collect();
        ids.sort_unstable();
        ids
    }
}

/// What a confirmation token is bound to: the fingerprint of the request as it was
/// planned, which covers the eligible devices too, and those devices' ids.
///
/// The ids are the plan's *eligible* set, not the request's. `run_action` re-plans,
/// and whether a requested device is eligible depends on state the request does not
/// carry. A device that was offline (skipped) when the dialog was drawn can be back
/// online by the time Run is pressed. An approval bound only to the request then
/// dispatched to a device the dialog said would be skipped, with parameters it never
/// showed. The fingerprint alone already refuses that dispatch. The ids are kept
/// beside it so the refusal can say which devices moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmBinding {
    pub hash: String,
    /// Sorted, as [`ActionPlan::eligible_ids`] returns them.
    pub targets: Vec<i64>,
}

/// A bare fingerprint with no recorded devices, for the job-store tests that
/// exercise the token slot without a plan.
#[cfg(test)]
impl From<&str> for ConfirmBinding {
    fn from(hash: &str) -> Self {
        Self {
            hash: hash.to_string(),
            targets: Vec::new(),
        }
    }
}

/// What spending a confirmation token found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmCheck {
    /// The token authorizes exactly this dispatch.
    Confirmed,
    /// The token was valid and live, but the re-plan would dispatch to devices other
    /// than the ones reviewed. Carries the reviewed ids, so the refusal can name what
    /// moved.
    TargetsChanged { reviewed: Vec<i64> },
    /// No token, a wrong, expired or spent one, another session's, or another request.
    Refused,
}

/// Everything [`plan`] needs. Borrowed rather than owned so the caller can pass
/// slices straight out of the warm fleet cache.
pub struct PlanInput<'a> {
    pub kind: ActionKind,
    pub device_ids: &'a [i64],
    pub devices: &'a [Device],
    pub org_names: &'a HashMap<i64, String>,
    pub settings: &'a ActionSettings,
    pub include_offline: bool,
    pub override_window: bool,
    pub reboot_mode: Option<RebootMode>,
    /// Whether a dispatched *script* will restart the device when it finishes.
    /// Distinct from `reboot_mode`, which addresses the reboot endpoint.
    pub reboot: RebootChoice,
    pub dry_run: bool,
    /// Every target that will be composed into a parameter string, across the
    /// requested devices — empty when nothing is composed (a native endpoint, or
    /// hand-typed parameters). The remediation kinds need at least one; the
    /// KB-encoded kinds need each to be a KB number (see [`kb_number`]).
    pub targets: &'a [&'a str],
    /// Whether the resolved script can honor `dryRun`. Consulted only for a dry run
    /// of a script-running kind; see [`DryRunSupport`].
    pub dry_run_support: DryRunSupport,
    /// Whether the resolved script can be told which patches to install. Consulted
    /// whenever `targets` is not empty, live or dry; see [`TargetListSupport`].
    pub target_list_support: TargetListSupport,
    /// The *cached* whole-fleet current patches of the family a native apply
    /// installs or a remediation targets, or `None` when that cache is cold (and for
    /// every other kind). Only a native apply's preview reads it here. The
    /// planner never fetches: a plan that paged a six-figure feed to draw a preview
    /// would make the confirm dialog wait on it.
    pub current_patches: Option<CachedFamily<'a>>,
    /// Injected so the maintenance-window check is testable.
    pub now: ZonedDateTime,
}

/// One family of the cached whole-fleet current patches, as [`plan`] reads it.
#[derive(Clone, Copy)]
pub struct CachedFamily<'a> {
    pub patches: &'a [Patch],
    pub fetched_at: Timestamp,
}

/// Whether the script a request resolves to can be told to preview.
///
/// A dry run appends `dryRun=true` to the composed parameter string, and that is
/// all it does — NinjaOne has no preview mode of its own. A script that never reads
/// `dryRun` simply runs for real while the Jobs tab says "Dry run". So a dry run is
/// allowed only for a library script that *declares* a `dryRun` variable or
/// parameter, the same evidence [`AutomationScript::accepts_kb_allow_list`] uses to
/// gate per-KB targeting.
///
/// [`AutomationScript::accepts_kb_allow_list`]: crate::model::AutomationScript::accepts_kb_allow_list
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DryRunSupport {
    /// Not evaluated because the request is not a dry run of a script. If a dry run
    /// ever arrives with this, it is treated as unverified and blocked.
    NotChecked,
    /// The library entry declares `dryRun`.
    Declared,
    /// The library entry declares no `dryRun`; carries its name for the message.
    NotDeclared { script: String },
    /// A NinjaOne built-in action, which takes no `dryRun` at all.
    BuiltInAction,
    /// The operator typed the parameter string, which is sent verbatim — the toolkit
    /// never rewrites it, so it cannot add `dryRun=true` to it.
    TypedParameters,
    /// The library could not be read, or no longer lists the script.
    Unverified(String),
}

/// Whether the script a request resolves to can be told *which* patches to install.
///
/// The targets travel as one parameter (`kbAllowList` or `productAllowListB64`), and
/// a script that never reads it installs whatever it finds while the dialog names the
/// few patches that were ticked. So a composed list goes only to a library script that
/// declares that variable, the same evidence [`DryRunSupport`] asks for `dryRun`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetListSupport {
    /// Nothing to check, or nothing to check it against: no targets are composed, the
    /// script is no library script, or the library could not be read (a warning, so an
    /// outage does not stop a live run) or does not list it (its own blocker). Unlike
    /// [`DryRunSupport::NotChecked`] this does not block.
    NotChecked,
    /// The library entry declares the variable.
    Declared,
    /// The library entry does not; carries its name for the message.
    NotDeclared { script: String },
}

/// What a native apply will install on one device, counted from the cached
/// current patches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyPreviewDevice {
    pub device_id: i64,
    pub device_name: String,
    /// Records with status `APPROVED` — what the apply endpoint installs.
    pub approved: usize,
    /// Records with status `MANUAL` (NinjaOne's "pending approval"), which the apply
    /// endpoint does *not* install until someone approves them in NinjaOne.
    pub pending_manual: usize,
}

/// The confirm dialog's "what will this install" block for a native apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyPreview {
    /// `"OS"` or `"software"`.
    pub family: String,
    /// False when the family's current patches were not cached — the counts are
    /// then unknown rather than zero, and `devices` is empty.
    pub known: bool,
    /// One row per eligible device, in plan order.
    pub devices: Vec<ApplyPreviewDevice>,
    pub approved_total: usize,
    pub pending_manual_total: usize,
    /// When the counted patch data was fetched, so the dialog can say how old the
    /// counts are. `None` when unknown.
    pub data_fetched_at: Option<String>,
}

/// Counts what a native apply of `kind` would install on each eligible device.
///
/// `None` for anything but the two native applies. The status comparison is
/// case-insensitive and uses [`PatchStatus::api_value`], so "pending approval" is
/// NinjaOne's `MANUAL`, not the operator-facing "Pending".
pub fn apply_preview(
    kind: ActionKind,
    eligible: &[PlannedTarget],
    cached: Option<CachedFamily<'_>>,
) -> Option<ApplyPreview> {
    if !kind.exceeds_selection() {
        return None;
    }
    let family = patch_family_label(kind).to_string();
    let Some(cached) = cached else {
        return Some(ApplyPreview {
            family,
            known: false,
            devices: Vec::new(),
            approved_total: 0,
            pending_manual_total: 0,
            data_fetched_at: None,
        });
    };
    // One pass over the whole-fleet feed, counting only the devices in the plan.
    let mut counts: HashMap<i64, (usize, usize)> =
        eligible.iter().map(|t| (t.device_id, (0, 0))).collect();
    let approved = PatchStatus::Approved.api_value();
    let manual = PatchStatus::Pending.api_value();
    for p in cached.patches {
        let (Some(id), Some(status)) = (p.device_id, p.status.as_deref()) else {
            continue;
        };
        let Some(c) = counts.get_mut(&id) else {
            continue;
        };
        let status = status.trim();
        if status.eq_ignore_ascii_case(approved) {
            c.0 += 1;
        } else if status.eq_ignore_ascii_case(manual) {
            c.1 += 1;
        }
    }
    let devices: Vec<ApplyPreviewDevice> = eligible
        .iter()
        .map(|t| {
            let (approved, pending_manual) = counts.get(&t.device_id).copied().unwrap_or_default();
            ApplyPreviewDevice {
                device_id: t.device_id,
                device_name: t.device_name.clone(),
                approved,
                pending_manual,
            }
        })
        .collect();
    Some(ApplyPreview {
        family,
        known: true,
        approved_total: devices.iter().map(|d| d.approved).sum(),
        pending_manual_total: devices.iter().map(|d| d.pending_manual).sum(),
        devices,
        data_fetched_at: Some(fmt_ts(cached.fetched_at)),
    })
}

/// The warning for ticked patches NinjaOne has REJECTED on the device a remediation
/// would send them to, or `None` when there are none (or `kind` is not a remediation).
///
/// A rejection is NinjaOne's record that someone decided against the patch, and a
/// remediation script installs whatever it is told regardless — nothing on the write
/// path read the status, so the dialog said nothing. It warns rather than blocks: an
/// operator may mean to override it. Matched by KB number for OS patches and by
/// title for software, the same identities the targets are sent as.
pub fn rejected_targets_warning(
    kind: ActionKind,
    eligible: &[PlannedTarget],
    device_targets: &HashMap<i64, Vec<String>>,
    patches: &[Patch],
) -> Option<String> {
    if !kind.is_remediation() {
        return None;
    }
    let os = uses_kb_encoding(kind);
    let identity = |target: &str| -> Option<String> {
        if os {
            kb_number(target).map(str::to_string)
        } else {
            Some(target.to_string())
        }
    };
    let rejected_status = PatchStatus::Rejected.api_value();
    let rejected: HashSet<(i64, String)> = patches
        .iter()
        .filter(|p| {
            p.status
                .as_deref()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(rejected_status))
        })
        .filter_map(|p| {
            let key = if os {
                p.kb_number.as_deref().and_then(identity)
            } else {
                p.name.clone()
            };
            Some((p.device_id?, key?))
        })
        .collect();
    let found: Vec<String> = eligible
        .iter()
        .flat_map(|t| {
            device_targets
                .get(&t.device_id)
                .into_iter()
                .flatten()
                .filter(|target| {
                    identity(target).is_some_and(|key| rejected.contains(&(t.device_id, key)))
                })
                .map(move |target| format!("{}: {target}", t.device_name))
        })
        .collect();
    if found.is_empty() {
        return None;
    }
    let shown: Vec<&str> = found.iter().map(String::as_str).collect();
    Some(format!(
        "{} selected patch(es) are REJECTED in NinjaOne ({}). The remediation script installs \
         them anyway, overriding that rejection — untick them to respect it.",
        found.len(),
        summarize_names(&shown)
    ))
}

/// "OS" or "software", for the messages about a patch family.
pub(crate) fn patch_family_label(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::SoftwarePatchScan
        | ActionKind::SoftwarePatchApply
        | ActionKind::SoftwarePatchRemediate => "software",
        _ => "OS",
    }
}

/// A device-name list for a message, capped so a 25-device batch stays one sentence.
pub fn summarize_names(names: &[&str]) -> String {
    const SHOWN: usize = 5;
    if names.len() <= SHOWN {
        return names.join(", ");
    }
    format!(
        "{}, and {} more",
        names[..SHOWN].join(", "),
        names.len() - SHOWN
    )
}

/// Decides what an action would do and whether the guardrails permit it.
///
/// Pure: no I/O, no ambient clock. Every guardrail lives here rather than in the
/// webview, so a stale or modified frontend cannot talk the backend into a bigger
/// blast radius than Settings allows.
pub fn plan(input: PlanInput<'_>) -> ActionPlan {
    let by_id: HashMap<i64, &Device> = input.devices.iter().map(|d| (d.id, d)).collect();
    let s = input.settings;

    let mut eligible: Vec<PlannedTarget> = Vec::new();
    let mut skipped: Vec<SkippedTarget> = Vec::new();
    // Every organization the eligible devices belong to, by id, with its name.
    let mut orgs: BTreeMap<OrgKey, String> = BTreeMap::new();

    for id in input.device_ids {
        let Some(device) = by_id.get(id) else {
            skipped.push(SkippedTarget {
                device_id: *id,
                device_name: format!("Device {id}"),
                reason: "not in the current device inventory".into(),
            });
            continue;
        };
        let name = device.label().to_string();
        let offline = device.is_offline();
        // NinjaOne *queues* work for an offline device rather than rejecting it, so
        // an action dispatched now can restart the machine hours later when it
        // reconnects — long after the operator stopped watching.
        if offline && !(input.include_offline && s.allow_offline_targets) {
            // Two switches gate this, and the reason names the one that is off: the
            // action bar's checkbox was offered whatever Settings said, so "device is
            // offline" alone left an operator who had ticked it with no way forward.
            let reason = if s.allow_offline_targets {
                "device is offline — tick \"Include offline devices\" to queue the action \
                 until it reconnects"
            } else {
                "device is offline — offline targets are switched off in Settings → Patch \
                 actions"
            };
            skipped.push(SkippedTarget {
                device_id: *id,
                device_name: name,
                reason: reason.into(),
            });
            continue;
        }
        let organization = org_name(input.org_names, device);
        orgs.insert(org_key(device), organization.clone());
        eligible.push(PlannedTarget {
            device_id: *id,
            device_name: name,
            organization,
            offline,
        });
    }

    let organizations = org_labels(&orgs);

    let mut warnings = Vec::new();
    let mut blockers = Vec::new();
    let mut window_overridden = false;

    if eligible.is_empty() {
        blockers.push("No eligible devices — nothing would be dispatched.".into());
    }
    // A repeated id would be dispatched to once per occurrence — the same script run
    // twice on one machine — while the operator's selection names it once. The
    // confirmation hash used to de-duplicate the ids, so an approval for `[5]`
    // validated `[5, 5]`; refusing the request is what keeps the two in agreement.
    let mut seen = HashSet::new();
    let duplicates: BTreeSet<i64> = input
        .device_ids
        .iter()
        .copied()
        .filter(|id| !seen.insert(*id))
        .collect();
    if !duplicates.is_empty() {
        blockers.push(format!(
            "The request lists device(s) {} more than once, so they would be dispatched to \
             repeatedly. Clear the selection and select the devices again.",
            duplicates
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    // NinjaOne splits `parameters` on spaces into `key=value` tokens, so a KB target
    // is spliced into the string unquoted: "123 dryRun=false" would add a key of its
    // own. The frontend only sends `kbNumber`s, but the backend is the boundary.
    if uses_kb_encoding(input.kind) {
        let malformed: BTreeSet<&str> = input
            .targets
            .iter()
            .copied()
            .filter(|t| kb_number(t).is_none())
            .collect();
        if !malformed.is_empty() {
            blockers.push(format!(
                "Not a KB number: {}. OS patches are targeted by KB (e.g. KB5040434); \
                 re-select the patch rows.",
                malformed
                    .iter()
                    .map(|t| format!("\"{t}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    } else {
        // Base64 keeps a title's spaces out of the space-split string, but inside it
        // the titles are joined by `|`, and the script splits on `|` again. A title
        // that contains one would arrive as several products the dialog never listed,
        // and a blank one makes the script refuse the whole device's list.
        let unsendable: BTreeSet<&str> = input
            .targets
            .iter()
            .copied()
            .filter(|t| !is_sendable_title(t))
            .collect();
        if !unsendable.is_empty() {
            blockers.push(format!(
                "Can't send these product titles: {}. The titles travel as one \"|\"-separated \
                 list, so a title containing \"|\" would reach the remediation script as \
                 several products, and a blank one makes it refuse the whole list. Untick \
                 those rows.",
                unsendable
                    .iter()
                    .map(|t| format!("\"{t}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    if input.kind.is_mutating() {
        if eligible.len() > s.max_devices_per_action {
            blockers.push(format!(
                "{} devices exceeds the {}-device limit for one action. Narrow the selection, \
                 or raise the limit in Settings → Patch actions.",
                eligible.len(),
                s.max_devices_per_action
            ));
        }
        // Counted by id. Counting names let two organizations that share one, or any
        // number missing from the lookup cache ("(unknown organization)"), pass as one.
        if orgs.len() > s.max_orgs_per_action {
            blockers.push(format!(
                "Selection spans {} organizations ({}), above the limit of {}. \
                 Dispatch one organization at a time.",
                orgs.len(),
                organizations.join(", "),
                s.max_orgs_per_action
            ));
        }
        if s.require_maintenance_window && !window_is_open(s, &input.now) {
            let window = window_label(s, &input.now);
            if input.override_window && s.allow_window_override {
                window_overridden = true;
                warnings.push(format!(
                    "Outside the maintenance window ({window}) — proceeding only because this \
                     dispatch overrides it. The override is recorded in the audit trail."
                ));
            } else if s.allow_window_override {
                // A retry never carries the override (it was approved for the original
                // moment), so the way round the window is named for a new dispatch only;
                // this used to send a retry to a checkbox that could not reach it.
                blockers.push(format!(
                    "Outside the maintenance window ({window}). Wait for the window to open. A \
                     retry never carries an override; for a new dispatch, tick \"Override the \
                     maintenance window for this dispatch\" in the action bar's options and plan \
                     again."
                ));
            } else {
                // This used to say "enable the override in Settings", which named only
                // half of it: the Settings checkbox merely *permits* an override, and
                // the per-dispatch one that requests it had no control at all.
                blockers.push(format!(
                    "Outside the maintenance window ({window}). Wait for the window to open. \
                     Overriding it is switched off — to allow it, tick \"Allow overriding the \
                     maintenance window\" in Settings → Patch actions and save, then, for a new \
                     dispatch, tick \"Override the maintenance window for this dispatch\" in the \
                     action bar's options and plan again. A retry never carries an override."
                ));
            }
        }
    } else if eligible.len() > MAX_DEVICES_PER_ACTION_CEILING {
        // A scan changes nothing on the device, so it skips the Settings cap and the
        // confirmation, but it still costs a POST per device and an activity read per
        // device every poll tick until it settles, and its jobs are never evicted while
        // they run. Nothing else bounded it: ticking a handful of 500-row groups and
        // pressing Scan sent thousands. The ceiling is the most Settings would allow a
        // mutating action, so no scan is wider than any action can be.
        blockers.push(format!(
            "{} devices exceeds the {MAX_DEVICES_PER_ACTION_CEILING}-device limit for one scan. \
             Narrow the selection and scan in batches.",
            eligible.len()
        ));
    }

    // A dry run of a native endpoint would be a lie: there is no preview mode, so
    // nothing is sent at all. Say so rather than letting the operator believe they
    // previewed something.
    let dry_run = input.dry_run;
    if dry_run && !input.kind.supports_dry_run() {
        blockers.push(format!(
            "\"{}\" has no preview mode in the NinjaOne API — a dry run would dispatch nothing. \
             Turn off Dry run to send it for real.",
            input.kind.label()
        ));
    } else if dry_run && let Some(why) = dry_run_refusal(&input.dry_run_support) {
        // The opposite failure: a script that ignores `dryRun` *does* dispatch, and
        // runs for real while every surface says "Dry run".
        blockers.push(why);
    }

    // The native apply endpoints (`/device/{id}/patch/{os,software}/apply`) have no
    // per-patch variant — they install everything approved on the device, and the
    // ticked rows only chose *which devices* to dispatch to. Grouping the table
    // "By patch" and ticking one row makes the opposite reading the obvious one, so
    // say it outright rather than leaving it to a code comment.
    if let Some(targeted) = input.kind.targeted_counterpart() {
        let family = patch_family_label(input.kind);
        warnings.push(format!(
            "Installs every approved {family} patch on each device, not just the selected rows — \
             NinjaOne has no per-patch apply endpoint. The selection only chose the {} device(s) \
             below. {}",
            eligible.len(),
            if remediation_script_id(targeted, s).is_some() {
                format!(
                    "To install only the selected patches, use \"{}\".",
                    targeted.label()
                )
            } else {
                format!(
                    "To install only the selected patches, configure a remediation script in \
                     Settings → Patch actions and use \"{}\".",
                    targeted.label()
                )
            }
        ));
    }

    // What that backlog actually is, per device. A device with nothing approved is
    // the surprising case: the apply "succeeds" and installs nothing, while the
    // patches the operator was looking at sit in MANUAL waiting for approval.
    let apply_preview = apply_preview(input.kind, &eligible, input.current_patches);
    if let Some(preview) = apply_preview.as_ref().filter(|p| p.known) {
        let empty: Vec<&str> = preview
            .devices
            .iter()
            .filter(|d| d.approved == 0)
            .map(|d| d.device_name.as_str())
            .collect();
        if !empty.is_empty() {
            warnings.push(format!(
                "{} device(s) have no approved {} patches, so nothing will install on them ({}). \
                 Patches pending approval (NinjaOne status MANUAL) must be approved in NinjaOne \
                 first.",
                empty.len(),
                preview.family,
                summarize_names(&empty)
            ));
        }
    }

    // The targeted half of the pair. Both blockers describe a request that cannot
    // install anything, so they fail closed rather than dispatching a script with an
    // empty allow list — which reads in NinjaOne's activity feed exactly like a
    // successful run that installed nothing.
    if input.kind.is_remediation() {
        let untargeted = input.kind.untargeted_counterpart();
        if remediation_script_id(input.kind, s).is_none() {
            blockers.push(format!(
                "No remediation script configured for this patch family. NinjaOne has no per-patch \
                 apply endpoint, so targeting specific patches needs a library script that accepts \
                 a target list — add one, then paste its id into Settings → Patch actions.{}",
                untargeted
                    .map(|k| format!(
                        " To install the full approved backlog instead, use \"{}\".",
                        k.label()
                    ))
                    .unwrap_or_default()
            ));
        }
        if input.targets.is_empty() {
            blockers.push(format!(
                "No patches selected — this would run the remediation script with an empty target \
                 list and install nothing. Tick the patch rows to install.{}",
                untargeted
                    .map(|k| format!(
                        " To install everything approved instead, use \"{}\".",
                        k.label()
                    ))
                    .unwrap_or_default()
            ));
        }
    }

    // A script that never reads the list installs everything it finds under a dialog
    // that names a few patches. A dry run is held to it as well: its report would cover
    // patches nobody ticked, and vouch for a live run that does the same.
    if !input.targets.is_empty()
        && let TargetListSupport::NotDeclared { script } = &input.target_list_support
    {
        let variable = target_list_variable(input.kind);
        blockers.push(format!(
            "\"{script}\" declares no {variable} script variable or parameter, so it cannot be \
             told which patches to install and could install everything it finds. Add {variable} \
             to the script's variables in the NinjaOne library, as \"Importing into NinjaOne\" in \
             remediation/README.md describes."
        ));
    }

    // A reboot, an untargeted apply (which installs a whole approved backlog and so
    // routinely reboots), or a script told to reboot. The apply half was spelled as
    // its own `matches!` list naming the same two kinds as `targeted_counterpart`;
    // `exceeds_selection` is now that one definition.
    let reboot_expected = !dry_run
        && (input.kind == ActionKind::Reboot
            || input.kind.exceeds_selection()
            || (input.kind.runs_a_script() && input.reboot == RebootChoice::Auto));
    if reboot_expected {
        warnings.push(match input.reboot_mode {
            Some(RebootMode::Forced) => format!(
                "Forced reboot discards unsaved work on {} device(s).",
                eligible.len()
            ),
            _ => format!("{} device(s) may restart.", eligible.len()),
        });
    }
    let offline_count = eligible.iter().filter(|t| t.offline).count();
    if offline_count > 0 {
        warnings.push(format!(
            "{offline_count} offline device(s) included — NinjaOne will queue the action until \
             they reconnect."
        ));
    }

    ActionPlan {
        summary: format!(
            "{} on {} {}",
            input.kind.label(),
            eligible.len(),
            if eligible.len() == 1 {
                "device"
            } else {
                "devices"
            }
        ),
        organizations,
        eligible,
        skipped,
        warnings,
        blockers,
        reboot_expected,
        dry_run,
        parameters_preview: None,
        script: None,
        run_as: None,
        apply_preview,
        window_overridden,
        devices_fetched_at: None,
        confirm_token: None,
    }
}

/// Why a dry run of a script cannot be honored, or `None` when it can.
fn dry_run_refusal(support: &DryRunSupport) -> Option<String> {
    const OFF: &str = "Turn off Dry run to send it for real.";
    match support {
        DryRunSupport::Declared => None,
        DryRunSupport::NotDeclared { script } => Some(format!(
            "\"{script}\" declares no dryRun script variable or parameter, so it cannot be told \
             to preview — a dry run would run it for real. {OFF} To preview with it, add a dryRun \
             variable to the script in the NinjaOne library."
        )),
        DryRunSupport::BuiltInAction => Some(format!(
            "NinjaOne built-in actions take no dryRun parameter — a dry run would run it for \
             real. {OFF}"
        )),
        DryRunSupport::TypedParameters => Some(format!(
            "Hand-typed parameters are sent verbatim, so the toolkit cannot add dryRun=true to \
             them — a dry run would run the script for real. Clear the Parameters box to compose \
             them from the selection (which adds dryRun=true), or {}",
            OFF.to_lowercase()
        )),
        DryRunSupport::Unverified(why) => Some(format!(
            "Couldn't confirm that the script declares a dryRun variable ({why}), so a dry run \
             could run it for real. Try again, or {}",
            OFF.to_lowercase()
        )),
        DryRunSupport::NotChecked => Some(format!(
            "Couldn't confirm that the script declares a dryRun variable, so a dry run could run \
             it for real. {OFF}"
        )),
    }
}

fn org_name(names: &HashMap<i64, String>, device: &Device) -> String {
    device
        .organization_id
        .and_then(|id| names.get(&id).cloned())
        .unwrap_or_else(|| "(unknown organization)".to_string())
}

/// Which organization a device belongs to, as the org-span cap counts them.
///
/// The cap used to count distinct organization *names*, so two organizations sharing
/// one counted once, and so did any number of organizations missing from the
/// cached lookup (all named "(unknown organization)"). A device that reports no
/// organization at all counts as one of its own, since nothing shows it shares one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum OrgKey {
    Id(i64),
    Unreported { device_id: i64 },
}

fn org_key(device: &Device) -> OrgKey {
    device.organization_id.map_or(
        OrgKey::Unreported {
            device_id: device.id,
        },
        OrgKey::Id,
    )
}

/// One label per organization, sorted: its name, plus its id wherever the name alone
/// would read as one organization when it is several.
fn org_labels(orgs: &BTreeMap<OrgKey, String>) -> Vec<String> {
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for name in orgs.values() {
        *uses.entry(name.as_str()).or_default() += 1;
    }
    orgs.iter()
        .map(|(key, name)| match key {
            _ if uses[name.as_str()] == 1 => name.clone(),
            OrgKey::Id(id) => format!("{name} (#{id})"),
            OrgKey::Unreported { device_id } => format!("{name} (device {device_id})"),
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Whether `now` falls inside the configured window. A start later than the end
/// means the window wraps past midnight (e.g. 22:00–04:00), in which case the day
/// check applies to the day the window *opened*.
///
/// A clock whose zone could not be read is never inside the window: jiff falls back
/// to UTC then (on Windows, for a zone name it cannot map), and the window would
/// open hours off this computer's real time.
pub fn window_is_open(s: &ActionSettings, now: &ZonedDateTime) -> bool {
    if s.window_days.is_empty() || now.time_zone().is_unknown() {
        return false;
    }
    let minute = now.hour() as u16 * 60 + now.minute() as u16;
    let today = now.weekday().to_sunday_zero_offset() as u8;
    let yesterday = (today + 6) % 7;

    if s.window_start_minute <= s.window_end_minute {
        s.window_days.contains(&today)
            && minute >= s.window_start_minute
            && minute < s.window_end_minute
    } else {
        // Wrapping window: before midnight belongs to today, after midnight to the
        // day the window opened.
        (s.window_days.contains(&today) && minute >= s.window_start_minute)
            || (s.window_days.contains(&yesterday) && minute < s.window_end_minute)
    }
}

/// The window as the operator configured it, e.g. `Mon/Tue 02:00–05:00`, followed
/// by the clock it is checked against. [`window_is_open`] reads *this computer's*
/// local time — not the devices' time zones, which NinjaOne does not expose here —
/// so the label says so, with the offset, rather than a bare "local".
fn window_label(s: &ActionSettings, now: &ZonedDateTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let days: Vec<&str> = s
        .window_days
        .iter()
        .filter_map(|d| DAYS.get(*d as usize).copied())
        .collect();
    let hhmm = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
    let clock = if now.time_zone().is_unknown() {
        "but this computer's time zone could not be read, so the window stays closed".to_string()
    } else {
        format!("this computer's time (UTC{})", now.strftime("%:z"))
    };
    format!(
        "{} {}–{}, {clock}",
        if days.is_empty() {
            "no days".to_string()
        } else {
            days.join("/")
        },
        hhmm(s.window_start_minute),
        hhmm(s.window_end_minute),
    )
}
