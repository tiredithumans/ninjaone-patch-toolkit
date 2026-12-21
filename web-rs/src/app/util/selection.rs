//! The per-row selection model and everything that turns a selection into an
//! `ActionRequest`: per-device targets, remediation summaries, the disabled /
//! blocked reasons the action bar shows, and the confirm-dialog gate.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::types::{
    ActionKind, ActionRequest, AuthStatus, DeviceSummary, PatchRow, PlannedTarget, RebootChoice,
    RebootMode, SelectionProbe, SelectionStatus,
};

use super::super::state::{DeviceSelection, SelectedPatch};
use super::*;

/// Mirrors `rows::join::ORPHAN_DEVICE_ID`: the device id of a patch row whose
/// record named no device.
pub(crate) const ORPHAN_DEVICE_ID: i64 = 0;

/// Whether a row can be ticked at all. The orphan row is listed so the fleet total
/// adds up, but it is never a dispatch target. One predicate for the row checkbox,
/// the selection and the header counts, so they cannot disagree: when the header
/// counted orphans that the checkbox refused, a page holding one could never read
/// fully checked.
pub(crate) fn row_selectable(row: &PatchRow) -> bool {
    row.device_id != ORPHAN_DEVICE_ID
}

/// Applies one row's checkbox to the selection map.
///
/// Pure map surgery, lifted out of the signal closure so it can be tested: this is
/// the load-bearing half of the selection model. A device enters the selection with
/// its first ticked row and leaves with its last, and ticking one row must affect
/// **only** that row — an earlier shape swept every KB on the device into the
/// selection, which made the one path capable of per-patch targeting unable to
/// receive a subset.
pub(crate) fn apply_row_selection(
    sel: &mut BTreeMap<i64, DeviceSelection>,
    row: &PatchRow,
    checked: bool,
) {
    // A row with no device id is joined under a sentinel id the backend never
    // dispatches to; letting it into the selection would offer a phantom target.
    if checked && !row_selectable(row) {
        return;
    }
    let key = patch_key(row);
    if checked {
        sel.entry(row.device_id)
            .or_insert_with(|| DeviceSelection {
                name: row.device_name.clone(),
                organization: row.organization.clone(),
                offline: row.offline,
                patches: BTreeMap::new(),
            })
            .patches
            .insert(
                key,
                SelectedPatch {
                    kb: row.kb.clone().filter(|k| !k.is_empty()),
                    name: row.name.clone(),
                    is_os: row.patch_type.eq_ignore_ascii_case("OS"),
                },
            );
    } else if let Some(entry) = sel.get_mut(&row.device_id) {
        entry.patches.remove(&key);
        // The device leaves with its last ticked row, so a device with nothing
        // ticked is never dispatched against.
        if entry.patches.is_empty() {
            sel.remove(&row.device_id);
        }
    }
}

/// Applies one checkbox to every row of a page or group in one pass over the map.
///
/// Row by row this is [`apply_row_selection`]; the point of the batch is at the
/// call site, where the whole slice lands in a single signal update. A select-all
/// that ticked rows one update at a time notified every subscriber (the action
/// bar, the header and group memos, each row's checkbox) once per row.
pub(crate) fn apply_rows_selection<R: Borrow<PatchRow>>(
    sel: &mut BTreeMap<i64, DeviceSelection>,
    rows: &[R],
    checked: bool,
) {
    for row in rows {
        apply_row_selection(sel, row.borrow(), checked);
    }
}

/// The rows a Shift-click reaches: from the row clicked before it (`anchor`) to the
/// one clicked now, inclusive, in page order. `None` when either is not on this
/// page — no earlier click, or one made on a page since left — and the click is
/// then an ordinary one.
///
/// Only the range is decided here. The caller ticks it through the same
/// [`apply_rows_selection`] / [`apply_device_selection`] as any other tick, so a
/// row that cannot be selected stays out of a range too.
pub(crate) fn shift_click_range(
    anchor: Option<usize>,
    clicked: Option<usize>,
) -> Option<std::ops::RangeInclusive<usize>> {
    let (anchor, clicked) = (anchor?, clicked?);
    Some(anchor.min(clicked)..=anchor.max(clicked))
}

/// Where the patch row `key` on `device_id` sits on a page, by the identity the
/// selection keys it by ([`patch_key`]).
pub(crate) fn row_position<R: Borrow<PatchRow>>(
    rows: &[R],
    device_id: i64,
    key: &str,
) -> Option<usize> {
    rows.iter().position(|r| {
        let r = r.borrow();
        r.device_id == device_id && patch_key(r) == key
    })
}

/// The probes `selection_status` answers for a selection: each selected device with
/// the keys of its ticked patches ([`patch_key`]) — none for a Needs Reboot pick,
/// which ticks no patch.
pub(crate) fn selection_probes(sel: &BTreeMap<i64, DeviceSelection>) -> Vec<SelectionProbe> {
    sel.iter()
        .map(|(device_id, entry)| SelectionProbe {
            device_id: *device_id,
            keys: entry.patches.keys().cloned().collect(),
        })
        .collect()
}

/// Re-checks the patch-row selection against the backend's answer after a refresh,
/// dropping the ticked patches each device no longer lists. Returns how many ticked
/// rows it dropped.
///
/// This is what lets an auto-refresh keep the operator's selection. Clearing it on
/// every tick meant a 5-minute cadence wiped a hand-built 20-device selection while
/// they were still building it; keeping it blindly would dispatch against patches
/// the refresh just showed as installed. A ticked row is dropped only if it was in
/// the `probes` sent and the answer no longer lists it on the same device (by
/// [`patch_key`]); the device's offline flag is taken from the answer so the
/// summary's offline count stays true. A device with nothing left, or no longer in
/// scope, loses what was probed. A device the answer does not mention is left as it
/// was: a cache miss answers nothing, and nothing is not "gone".
///
/// Only *probed* keys can be dropped: the read is async, and a row ticked while it
/// was in flight was never asked about — its absence from `present` means nothing.
pub(crate) fn prune_selection_from_status(
    sel: &mut BTreeMap<i64, DeviceSelection>,
    probes: &[SelectionProbe],
    status: &[SelectionStatus],
) -> usize {
    let mut removed = 0;
    for s in status {
        let Some(probe) = probes.iter().find(|p| p.device_id == s.device_id) else {
            continue;
        };
        let Some(entry) = sel.get_mut(&s.device_id) else {
            continue;
        };
        let present: BTreeSet<&str> = if s.in_scope {
            entry.offline = s.offline;
            s.present.iter().map(String::as_str).collect()
        } else {
            BTreeSet::new()
        };
        for key in &probe.keys {
            if !present.contains(key.as_str()) && entry.patches.remove(key).is_some() {
                removed += 1;
            }
        }
        if entry.patches.is_empty() {
            sel.remove(&s.device_id);
        }
    }
    removed
}

/// Identity of a patch *within a device's selection*.
///
/// The same `(patch_type, kb, name)` tuple the backend groups patches by, so a row
/// ticked in the flat view and the same patch ticked inside a grouped view refer to
/// one thing. Joined with a unit separator, which can't occur in a patch name, so
/// two distinct patches can never produce the same key.
pub(crate) fn patch_key(row: &PatchRow) -> String {
    format!(
        "{}\u{1f}{}\u{1f}{}",
        row.patch_type,
        row.kb.as_deref().unwrap_or(""),
        row.name
    )
}

/// `(all, some)` ticked state of a set of rows against the selection — the
/// checked/indeterminate pair a header checkbox (the page's, or a group's) shows.
/// `None`, an empty set and a set with nothing selectable are `(false, false)`:
/// there is nothing to tick. Orphan rows are not counted at all — they cannot be
/// ticked, so counting them held the box at indeterminate forever.
///
/// Takes borrows so a caller can evaluate it inside nested `.with` reads instead of
/// cloning up to `GROUP_MEMBER_LIMIT` rows and the whole selection map per tick.
/// Generic over `Borrow` because the page holds `Arc<PatchRow>`s and a group's
/// members plain rows.
pub(crate) fn rows_selection_state<R: Borrow<PatchRow>>(
    rows: Option<&[R]>,
    selected: &BTreeMap<i64, DeviceSelection>,
) -> (bool, bool) {
    let Some(rows) = rows else {
        return (false, false);
    };
    // Counts ticked *rows*, not devices: with per-row selection a device can be
    // partly ticked, and the header box must read indeterminate for that.
    let (selectable, ticked) = rows
        .iter()
        .map(Borrow::borrow)
        .filter(|r: &&PatchRow| row_selectable(r))
        .fold((0usize, 0usize), |(n, t), r| {
            let hit = selected
                .get(&r.device_id)
                .is_some_and(|d| d.patches.contains_key(&patch_key(r)));
            (n + 1, t + usize::from(hit))
        });
    if selectable == 0 {
        return (false, false);
    }
    (ticked == selectable, ticked > 0 && ticked < selectable)
}

/// One group's member slot once its load has answered.
#[derive(Debug)]
pub(crate) enum MemberLoad {
    Ready(Arc<Vec<PatchRow>>),
    /// Why the rows are not here, shown in the open group with a Retry. A failed
    /// load used to be stored as an empty list, which read "No patches here."
    /// under a header still counting them.
    Failed(String),
}

impl MemberLoad {
    /// What a load came back with. No rows is a failure too: only a group with rows
    /// gets a header, so an empty answer means the backend no longer holds the
    /// result the header came from.
    pub(crate) fn from_reply(reply: Result<Vec<PatchRow>, String>) -> Self {
        match reply {
            Ok(rows) if rows.is_empty() => {
                Self::Failed("the app no longer holds these rows. Run the query again.".to_string())
            }
            Ok(rows) => Self::Ready(Arc::new(rows)),
            Err(e) => Self::Failed(e),
        }
    }

    pub(crate) fn rows(&self) -> Option<&Arc<Vec<PatchRow>>> {
        match self {
            Self::Ready(rows) => Some(rows),
            Self::Failed(_) => None,
        }
    }
}

/// Whether a group's member slot still needs a load. `None` was never loaded; a
/// failed one must retry on the next open or header tick — treating it as final
/// left the header checkbox dead for the rest of the result.
pub(crate) fn needs_member_fetch(entry: Option<&MemberLoad>) -> bool {
    entry.and_then(MemberLoad::rows).is_none()
}

/// The `Memo` comparator for one group's slot in the members map: changed only
/// when the slot appears, disappears, or holds a different `Arc`. Entries are
/// replaced, never mutated in place, so pointer identity is the whole story —
/// and `PatchRow` has no `PartialEq` to compare by value anyway.
pub(crate) fn member_entry_changed<T>(
    old: Option<&Option<Arc<T>>>,
    new: Option<&Option<Arc<T>>>,
) -> bool {
    match (old, new) {
        (Some(Some(a)), Some(Some(b))) => !Arc::ptr_eq(a, b),
        (Some(None), Some(None)) => false,
        _ => true,
    }
}

/// The per-device target list a script dispatch would send, keyed by device id.
///
/// Devices with nothing ticked *of that family* are omitted entirely rather than
/// mapped to an empty list — for a remediation action they are not dispatched to at
/// all, so the confirmation dialog's device count is the number of devices that will
/// actually install something. Third-party patches carry no KB, so an OS target list
/// silently skips them and vice versa; that is the same asymmetry the two NinjaOne
/// feeds have.
///
/// Every path that sends an allow list goes through this — the two remediation kinds
/// and the hand-picked script's "Target only the selected KBs". Nothing hands a
/// device the batch-wide union of the selection any more.
pub(crate) fn targets_by_device(
    selected: &BTreeMap<i64, DeviceSelection>,
    want_os: bool,
) -> BTreeMap<i64, Vec<String>> {
    selected
        .iter()
        .filter_map(|(id, device)| {
            let targets: Vec<String> = device
                .patches
                .values()
                .filter(|p| p.is_os == want_os)
                // OS patches are targeted by KB, software by product title.
                .filter_map(|p| {
                    if want_os {
                        p.kb.clone()
                    } else {
                        Some(p.name.clone())
                    }
                })
                .filter(|t| !t.trim().is_empty())
                // The same patch can appear on a device via two rows (an install
                // attempt and the pending record); the allow list wants it once.
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            (!targets.is_empty()).then_some((*id, targets))
        })
        .collect()
}

/// The run options the ActionBar renders once and every dispatch reads.
///
/// Plain data, read out of the signals by the caller. `build_action_request` is then
/// pure and host-testable — which is the whole point: the branching below decides
/// which devices are dispatched to and what each is told to install, and it lived
/// inside an `AppState` method in a file with no test module at all, in a crate whose
/// only gates are a compile check and clippy.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct RunOptions {
    pub use_kb_targeting: bool,
    pub include_offline: bool,
    pub override_window: bool,
    pub dry_run: bool,
    pub script_reboot: RebootChoice,
    pub run_as: String,
    pub reboot_mode_forced: bool,
    pub reason: String,
    pub script_id: Option<i64>,
    pub script_name: Option<String>,
    pub script_params: String,
}

/// Assembles the dispatch for `kind` from the current selection and run options.
///
/// Two rules here are load-bearing and are what the tests pin:
///
/// A remediation kind dispatches only to devices with a ticked patch **of its own
/// family**. Sending it the whole selection would hand a device with only software
/// rows ticked an empty OS allow list — a job that reports success having installed
/// nothing. A hand-picked script keeps every selected device, because the operator
/// chose them and the script may do something useful without a target list;
/// `plan()` warns about the ones that get an empty one.
///
/// The three shared run options reach every `runs_a_script()` kind and no other. The
/// native endpoints take no parameters, have no preview mode (a dry run of one is a
/// `plan()` blocker) and run as NinjaOne's agent, so setting them there would claim
/// protection those endpoints cannot give.
pub(crate) fn build_action_request(
    kind: ActionKind,
    selected: &BTreeMap<i64, DeviceSelection>,
    opts: &RunOptions,
) -> ActionRequest {
    // Which patches each device is told to install. A remediation kind takes its own
    // family; the hand-picked script path takes KBs, which is what its "Target only
    // the selected KBs" checkbox means and all a `kbAllowList` script can accept.
    let device_targets = if kind.is_remediation() {
        remediation_targets(selected, kind)
    } else if kind == ActionKind::Script && opts.use_kb_targeting {
        targets_by_device(selected, true)
    } else {
        BTreeMap::new()
    };

    let device_ids: Vec<i64> = if kind.is_remediation() {
        device_targets.keys().copied().collect()
    } else {
        selected.keys().copied().collect()
    };

    let mut req = ActionRequest::new(kind, device_ids);
    req.device_targets = device_targets;
    req.include_offline = opts.include_offline;
    req.override_window = opts.override_window;

    if kind.runs_a_script() {
        req.dry_run = opts.dry_run;
        req.reboot = opts.script_reboot;
        req.run_as = (!opts.run_as.trim().is_empty()).then(|| opts.run_as.clone());
    }

    if kind == ActionKind::Reboot {
        req.reboot_mode = Some(if opts.reboot_mode_forced {
            RebootMode::Forced
        } else {
            RebootMode::Normal
        });
        req.reason = Some(opts.reason.clone());
    }
    if kind == ActionKind::Script {
        req.script_id = opts.script_id;
        req.script_name = opts.script_name.clone();
        req.parameters =
            (!opts.script_params.trim().is_empty()).then(|| opts.script_params.clone());
    }
    req
}

/// [`targets_by_device`] for a remediation kind, which picks the family. Empty for
/// any other kind — the native endpoints take no target list at all.
pub(crate) fn remediation_targets(
    selected: &BTreeMap<i64, DeviceSelection>,
    kind: ActionKind,
) -> BTreeMap<i64, Vec<String>> {
    if !kind.is_remediation() {
        return BTreeMap::new();
    }
    targets_by_device(selected, kind.is_os_family())
}

/// What "install only the selected patches" would send, in one line per family.
///
/// `None` when the family has nothing ticked, so a selection of pure OS patches
/// doesn't render an empty "Software: 0" next to it.
pub(crate) fn remediation_summary(
    kind: ActionKind,
    targets: &BTreeMap<i64, Vec<String>>,
) -> Option<String> {
    if targets.is_empty() {
        return None;
    }
    let family = if kind.is_os_family() {
        "OS"
    } else {
        "Software"
    };
    // Distinct patches, not the sum of per-device lists: the same KB ticked on ten
    // devices is one patch going to ten devices, and reporting "10 patches" for it
    // is the batch-wide reading this whole path exists to replace.
    let distinct: BTreeSet<&String> = targets.values().flatten().collect();
    Some(format!(
        "{family}: {} on {}",
        count_of(distinct.len(), "patch", "patches"),
        count_of(targets.len(), "device", "devices"),
    ))
}

/// What the script picker's "Target only the selected KBs" would actually send.
///
/// Spells out *per device* because that is the whole correction: the checkbox used to
/// hand every device the combined list from the entire selection.
pub(crate) fn kb_targeting_summary(targets: &BTreeMap<i64, Vec<String>>) -> String {
    if targets.is_empty() {
        return "No KBs selected — every device would be sent an empty allow list.".to_string();
    }
    let distinct: BTreeSet<&String> = targets.values().flatten().collect();
    format!(
        "Each device is sent only its own KBs — {} across {}.",
        count_of(distinct.len(), "distinct KB", "distinct KBs"),
        count_of(targets.len(), "device", "devices"),
    )
}

/// Ticked OS rows that carry no KB number, which "Install only the selected OS
/// patches" cannot send — it targets by KB, and macOS and Linux OS patches have none.
/// They are dropped from its list by [`targets_by_device`]; this is what lets the
/// action bar say so instead of showing a count smaller than what was ticked.
pub(crate) fn untargetable_os_note(selected: &BTreeMap<i64, DeviceSelection>) -> Option<String> {
    let n = selected
        .values()
        .flat_map(|d| d.patches.values())
        .filter(|p| p.is_os && p.kb.as_deref().is_none_or(|k| k.trim().is_empty()))
        .count();
    (n > 0).then(|| {
        if n == 1 {
            "1 ticked OS row has no KB number, so \"Selected OS\" can't send it.".to_string()
        } else {
            format!(
                "{} ticked OS rows have no KB number, so \"Selected OS\" can't send them.",
                group_thousands(n)
            )
        }
    })
}

/// What each device will be told to install, one line per eligible device in plan
/// order: `srv-01 → KB5040434, KB5039212`.
///
/// The confirm dialog's parameter block is the literal string sent, and for software
/// that is base64 — the operator could not read which products a device would get.
/// These are the same targets in words, read from the request the backend composes
/// them from. Empty when the request sends no allow list: a native endpoint, or a
/// script sent hand-typed parameters.
pub(crate) fn target_lines(request: &ActionRequest, eligible: &[PlannedTarget]) -> Vec<String> {
    let composes = request.kind.is_remediation()
        || (request.kind == ActionKind::Script
            && !request.device_targets.is_empty()
            && request
                .parameters
                .as_deref()
                .is_none_or(|p| p.trim().is_empty()));
    if !composes {
        return Vec::new();
    }
    eligible
        .iter()
        .map(|t| {
            let targets = request
                .device_targets
                .get(&t.device_id)
                .filter(|v| !v.is_empty())
                .map_or_else(|| "nothing — an empty list".to_string(), |v| v.join(", "));
            format!("{} → {targets}", t.device_name)
        })
        .collect()
}

/// Why a specific action is unavailable, beyond the reasons that block all of them.
///
/// Separate from [`action_disabled_reason`] because these depend on the kind and on
/// what is ticked: the remediation actions need a configured script *and* a ticked
/// patch of their own family, and an operator who has ticked only software rows
/// needs to be told that, not left with a button that looks broken.
pub(crate) fn kind_disabled_reason(
    kind: ActionKind,
    script_configured: bool,
    matching_targets: usize,
) -> Option<String> {
    if !kind.is_remediation() {
        return None;
    }
    let family = if kind.is_os_family() {
        "OS"
    } else {
        "software"
    };
    if !script_configured {
        return Some(format!(
            "No {family} remediation script configured. NinjaOne has no per-patch apply endpoint, \
             so installing specific patches needs a library script that accepts a target list — \
             add its id in Settings → Patch actions."
        ));
    }
    if matching_targets == 0 {
        return Some(format!(
            "No {family} patches selected. Tick the {family} patch rows to install."
        ));
    }
    None
}

/// Why the patch-action affordances are unavailable, or `None` when they're live.
///
/// Pure and derived on demand rather than cached in a signal: it was previously
/// stored and recomputed by hand at two call sites, so signing in (or enabling
/// actions in Settings) left the startup verdict — "Sign in to run patch actions."
/// — on screen until the app was restarted. Deriving it means every input change
/// is picked up for free. The backend re-checks all of this; this only decides
/// what the UI offers.
///
/// `auth` is `None` before the first `auth_status` reply, which is treated as
/// not-yet-signed-in so the controls read as blocked while we don't know, rather
/// than briefly offering actions that would be rejected.
pub(crate) fn action_blocked_reason(
    web_mode: bool,
    demo: bool,
    auth: Option<&AuthStatus>,
) -> Option<String> {
    if web_mode || demo {
        return Some("Patch actions run only in the desktop app.".to_string());
    }
    let Some(status) = auth.filter(|a| a.authenticated) else {
        return Some("Sign in to run patch actions.".to_string());
    };
    if !status.actions_enabled {
        return Some("Patch actions are disabled — enable them in Settings.".to_string());
    }
    if !status.write_enabled {
        // Distinguish "we know it's read-only" from "we can't tell", so the
        // operator isn't told their consent was wrong when it may be fine.
        return Some(if status.scope_known {
            "Your NinjaOne sign-in is read-only. Re-authorize to enable actions.".to_string()
        } else {
            "Couldn't confirm your sign-in grants the Management scope. Re-authorize to be sure."
                .to_string()
        });
    }
    None
}

/// Why one action-bar button is disabled, as its tooltip says it, or `None`.
///
/// Four reasons stack in a fixed order: `base` (what blocks every button — see
/// [`action_disabled_reason`]), then whether this selection source can reach the
/// kind at all (a device-level selection has no patch rows), then the kind's own
/// (no remediation script, nothing of its family ticked), then Dry run. The later
/// checks are closures so they run — and, inside a `Memo`, are tracked — only
/// when the earlier ones pass; the selection is not walked for a blocked bar or a
/// kind that has no targets.
pub(crate) fn action_button_reason(
    base: Option<String>,
    source: SelectionSource,
    kind: ActionKind,
    script_configured: impl FnOnce() -> bool,
    matching_targets: impl FnOnce() -> usize,
    dry_run: impl FnOnce() -> Option<String>,
) -> Option<String> {
    base.or_else(|| source_disabled_reason(source, kind))
        .or_else(|| {
            kind.is_remediation()
                .then(|| kind_disabled_reason(kind, script_configured(), matching_targets()))
                .flatten()
        })
        .or_else(dry_run)
}

/// Why every action button is disabled, or `None` when they are live.
///
/// The precedence is the point and is why this is not inline: the tooltip must
/// name the most *fundamental* obstacle, so "sign in" outranks "select a device",
/// which outranks "an action is already running". Reordering these silently tells
/// an operator to pick devices when the real problem is that they are signed out.
/// `blocked` is [`action_blocked_reason`]'s verdict. `busy` covers planning as well
/// as dispatching — both hold the one in-flight slot.
pub(crate) fn action_disabled_reason(
    blocked: Option<String>,
    source: SelectionSource,
    selected_devices: usize,
    busy: bool,
) -> Option<String> {
    if blocked.is_some() {
        return blocked;
    }
    if selected_devices == 0 {
        return Some(nothing_selected_reason(source).to_string());
    }
    if busy {
        return Some("Wait for the current plan or dispatch to finish".to_string());
    }
    None
}

/// What to select before anything can be dispatched, in the words of the tab the
/// action bar is on: the Patches tab selects patch rows, not devices.
pub(crate) fn nothing_selected_reason(source: SelectionSource) -> &'static str {
    match source {
        SelectionSource::PatchRows => "Select at least one patch row first",
        SelectionSource::Devices => "Select at least one device first",
    }
}

/// The action bar's one line while nothing is ticked. The buttons are out of sight
/// until then, so the hint names what a selection can reach from this tab — the
/// kinds `source_disabled_reason` lets through. `None` while every action is
/// blocked: the bar then says why, and asking for a selection beside that sent the
/// operator to buttons that stay unavailable.
pub(crate) fn action_bar_hint(source: SelectionSource, blocked: bool) -> Option<&'static str> {
    if blocked {
        return None;
    }
    Some(match source {
        SelectionSource::PatchRows => {
            "Select patch rows to scan, patch, reboot or run a script on their devices."
        }
        SelectionSource::Devices => "Select devices to reboot or scan them.",
    })
}

/// The action bar's selection summary. `None` when nothing is selected, so the
/// caller renders the hint instead.
///
/// The offline clause is load-bearing for the operator's expectations: an action
/// against an offline device is *queued*, not run, so the count has to be visible
/// before they confirm — but only when it is non-zero, or every selection carries
/// a distracting "0 offline".
pub(crate) fn selection_summary(devices: usize, rows: usize, offline: usize) -> Option<String> {
    if devices == 0 {
        return None;
    }
    let mut text = format!(
        "{} selected · {}",
        count_of(devices, "device", "devices"),
        count_of(rows, "patch row", "patch rows"),
    );
    if offline > 0 {
        text.push_str(&format!(" · {offline} offline"));
    }
    Some(text)
}

/// Whether the confirm dialog must demand a typed device count rather than a
/// single click. A forced reboot is the one action here that destroys unsaved work
/// on machines the operator may not own, so it is deliberately harder to fire.
///
/// A blocked plan never needs it: the dispatch button is disabled anyway, and
/// asking someone to type a count that cannot be submitted reads as a bug.
pub(crate) fn needs_typed_confirmation(
    blocked: bool,
    kind: ActionKind,
    reboot_mode: Option<RebootMode>,
) -> bool {
    !blocked && kind == ActionKind::Reboot && reboot_mode == Some(RebootMode::Forced)
}

/// Whether the confirm button may fire. Extracted from the modal body so the rule
/// that guards the destructive path is host-testable rather than only reachable by
/// clicking through a browser.
///
/// `token_spent` is a failed dispatch from this dialog: the confirm token is
/// single-use and already consumed, so only a fresh plan can re-enable it.
pub(crate) fn can_confirm_action(
    blocked: bool,
    dispatching: bool,
    token_spent: bool,
    needs_typed: bool,
    typed: &str,
    expected: &str,
) -> bool {
    !blocked && !dispatching && !token_spent && (!needs_typed || typed.trim() == expected)
}

/// Whether a failed dispatch's error stays in the confirmation dialog, whose way
/// forward is Re-plan. Two do not, because devices may already have acted and a
/// re-plan would send to them again: a partial dispatch (the session that opened
/// the dialog has ended anyway), and a dispatch whose reply could not be read (the
/// backend ran it; only the decode failed). Those close the dialog and say so in
/// a toast.
pub(crate) fn dispatch_error_keeps_dialog(code: Option<&str>) -> bool {
    !matches!(
        code,
        Some(crate::types::ERR_PARTIAL_DISPATCH | crate::types::ERR_REPLY_UNREADABLE)
    )
}

/// The toast after ticking a group whose members were never on screen: how many
/// rows the click took, and whether the group had more than one click may take.
pub(crate) fn group_selection_note(label: &str, rows: usize, capped: bool) -> String {
    if capped {
        format!(
            "Selected the first {} patch rows in {label} — the group has more; narrow the filters to reach them.",
            group_thousands(rows)
        )
    } else {
        format!(
            "Selected {} in {label}.",
            count_of(rows, "patch row", "patch rows")
        )
    }
}

// --- Device-level selection (the Needs Reboot tab) -----------------------------

/// Which selection the action bar is dispatching against.
///
/// The Patches tab selects **patch rows**, and a device is implied by its ticked
/// rows. The Needs Reboot tab lists devices, not patches, so it selects **devices**
/// — a separate map, so ticking a device there can never tick any of its patch rows
/// (or vice versa), and the per-row rule the remediation path depends on stays
/// intact. Both feed the same `ActionBar`: one dispatch surface, told which
/// selection it is looking at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum SelectionSource {
    #[default]
    PatchRows,
    Devices,
}

/// Whether `kind` can be dispatched from a device-level selection.
///
/// Only the kinds that act on a device as a whole *and* whose reach the Needs
/// Reboot tab actually shows: a reboot and the two scans. The remediation kinds need
/// per-patch targets a device row does not carry; the native "Apply all" needs none,
/// but it installs a backlog this tab never lists, so it stays where the patches it
/// reaches are on screen; a library script is chosen next to the patch selection it
/// may target.
pub(crate) fn device_selection_allows(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Reboot | ActionKind::OsPatchScan | ActionKind::SoftwarePatchScan
    )
}

/// Why `kind` is unavailable from this selection source, if it is.
pub(crate) fn source_disabled_reason(source: SelectionSource, kind: ActionKind) -> Option<String> {
    match source {
        SelectionSource::PatchRows => None,
        SelectionSource::Devices if device_selection_allows(kind) => None,
        SelectionSource::Devices => Some(format!(
            "\"{}\" needs the patch rows it installs — select them on the Patches tab. From \
             here you can reboot or scan the selected devices.",
            kind.label()
        )),
    }
}

/// Ticks or unticks one device on the Needs Reboot tab. The entry carries no patch
/// rows: a device-level selection has none, and nothing built from it may target any.
pub(crate) fn apply_device_selection(
    sel: &mut BTreeMap<i64, DeviceSelection>,
    device: &DeviceSummary,
    checked: bool,
) {
    // Same guard as the row path: the sentinel id is never a real dispatch target.
    if checked && device.device_id == ORPHAN_DEVICE_ID {
        return;
    }
    if checked {
        sel.insert(
            device.device_id,
            DeviceSelection {
                name: device.device_name.clone(),
                organization: device.organization.clone(),
                offline: device.offline,
                patches: BTreeMap::new(),
            },
        );
    } else {
        sel.remove(&device.device_id);
    }
}

/// Re-checks a device-level (Needs Reboot) selection against the backend's answer,
/// dropping every device no longer flagged for reboot (it rebooted, or left the
/// scope) and refreshing the offline flag of the rest. Returns how many devices it
/// dropped.
///
/// Same reasoning as [`prune_selection_from_status`]: an auto-refresh keeps the
/// operator's selection, but never one that points at a device the refresh just
/// showed no longer needs the action — and a device the answer does not mention is
/// left alone.
pub(crate) fn prune_device_level_from_status(
    sel: &mut BTreeMap<i64, DeviceSelection>,
    status: &[SelectionStatus],
) -> usize {
    let before = sel.len();
    for s in status {
        if s.in_scope && s.needs_reboot {
            if let Some(entry) = sel.get_mut(&s.device_id) {
                entry.offline = s.offline;
            }
        } else {
            sel.remove(&s.device_id);
        }
    }
    before - sel.len()
}

/// `(all checked, some checked)` for a page of devices — the header checkbox's
/// checked/indeterminate state.
pub(crate) fn device_page_selection_state(
    sel: &BTreeMap<i64, DeviceSelection>,
    page: &[DeviceSummary],
) -> (bool, bool) {
    if page.is_empty() {
        return (false, false);
    }
    let selected = page
        .iter()
        .filter(|d| sel.contains_key(&d.device_id))
        .count();
    (
        selected == page.len(),
        selected > 0 && selected < page.len(),
    )
}

/// The action bar's summary for a device-level selection. `None` when nothing is
/// selected. No patch-row count: there are none, and "0 patch row(s)" would read as
/// a selection that targets nothing.
pub(crate) fn device_selection_summary(devices: usize, offline: usize) -> Option<String> {
    if devices == 0 {
        return None;
    }
    let mut text = format!("{} selected", count_of(devices, "device", "devices"));
    if offline > 0 {
        text.push_str(&format!(" · {offline} offline"));
    }
    Some(text)
}

/// The request a device-level selection dispatches for `kind`, or `None` when
/// `kind` is not available from it ([`device_selection_allows`]).
///
/// Goes through [`build_action_request`] rather than assembling its own, so the run
/// options reach exactly the kinds they reach from the Patches tab. For the allowed
/// kinds that means `device_ids` plus the reboot mode/reason and "Include offline" —
/// never a target list, never a script.
pub(crate) fn build_device_action_request(
    kind: ActionKind,
    selected: &BTreeMap<i64, DeviceSelection>,
    opts: &RunOptions,
) -> Option<ActionRequest> {
    device_selection_allows(kind).then(|| build_action_request(kind, selected, opts))
}

/// The compact count beside "Apply selected": distinct patches per family, e.g.
/// `"OS 2 · Software 1"`. `None` when neither family has anything ticked.
pub(crate) fn remediation_short(
    os: &BTreeMap<i64, Vec<String>>,
    software: &BTreeMap<i64, Vec<String>>,
) -> Option<String> {
    let distinct =
        |t: &BTreeMap<i64, Vec<String>>| t.values().flatten().collect::<BTreeSet<_>>().len();
    let parts: Vec<String> = [("OS", distinct(os)), ("Software", distinct(software))]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(family, n)| format!("{family} {n}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}
