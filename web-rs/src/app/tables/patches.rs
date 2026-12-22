//! The Patches tab: the flat detail table, the view-mode switch, the grouped
//! view with its on-demand members, and the per-row select checkbox both share.

use std::sync::Arc;

use super::super::menu::MenuButton;
use super::*;

/// Patches-table columns as (header label, sort key), in display order.
const PATCH_COLUMNS: [(&str, RowSortKey); 13] = [
    ("Organization", RowSortKey::Organization),
    ("Location", RowSortKey::Location),
    ("Role", RowSortKey::Role),
    ("Device", RowSortKey::Device),
    ("OS", RowSortKey::Os),
    ("Type", RowSortKey::PatchType),
    ("KB", RowSortKey::Kb),
    ("Patch", RowSortKey::Name),
    ("Severity", RowSortKey::Severity),
    ("CVEs", RowSortKey::Cves),
    ("Status", RowSortKey::Status),
    ("First seen", RowSortKey::FirstSeenDate),
    ("Installed", RowSortKey::InstalledDate),
];

/// Columns the chooser cannot hide (by `util::column_id`): without the device and
/// the patch a row no longer says what it is. The selection checkbox sits outside
/// `PATCH_COLUMNS` and is never hideable either.
const REQUIRED_COLUMNS: [&str; 2] = ["device", "patch"];

/// The class the column chooser's stylesheet targets.
const PATCHES_TABLE_CLASS: &str = "patches-table";

fn patch_column_labels() -> Vec<&'static str> {
    PATCH_COLUMNS.iter().map(|(label, _)| *label).collect()
}

#[component]
pub(super) fn PatchesTable() -> impl IntoView {
    let state = expect_context::<AppState>();
    let grouped = move || state.query.group_by.get().is_some();
    // Whether the query matched anything at all. Keyed on `rows_total` in both view
    // modes: it's the query-level truth, and it's already populated when the result
    // arrives, whereas `groups_total` is only filled once a header page lands — so
    // gating the empty state on the grouped total would flash "no patches matched"
    // over every grouped refetch.
    let rows_total = move || {
        state
            .query
            .result
            .with(|r| r.as_ref().map_or(0, |r| r.rows_total))
    };
    // The pager, by contrast, paginates whichever unit the active view mode shows:
    // flat rows or group headers. Sizing it from `rows_total` while grouped is what
    // left ~98% of groups unreachable — it read "Page 1 of 400" off 40,000 rows
    // while the grouped view only ever rendered the first 100 groups, and every
    // Next click fetched rows that were rendered nowhere.
    let total = move || util::paged_total(grouped(), rows_total(), state.query.groups_total.get());
    // Pager arithmetic lives in `util` so it can be host-tested; this component only
    // wires signals to it. The clamp matters because the stored page outlives the
    // result it was chosen against (an auto-refresh returning fewer rows, or a
    // switch between flat and grouped view, can both strand it past the end).
    let page_count = move || util::page_count(total(), PATCHES_PAGE_SIZE);
    let page = move || util::clamp_page(state.query.patches_page.get(), page_count());
    let rows = move || state.query.page_rows.get();
    // One evaluation per change, shared by both checkbox props; it only notifies
    // when the (all, some) pair actually flips.
    let page_selection = Memo::new(move |_| state.page_selection_state());
    let pager_summary = move || {
        util::pager_summary(
            if grouped() { "Groups" } else { "Rows" },
            page(),
            PATCHES_PAGE_SIZE,
            total(),
        )
    };
    // Page navigation updates the index and fetches that page on demand — of
    // headers or of rows, matching what the view is actually showing.
    let go_to = Callback::new(move |target: usize| state.go_to_patches_page(target));
    // The row whose box was clicked last, for a Shift-click range. Kept by row
    // identity, so one left behind on another page simply matches nothing.
    let range_anchor = RwSignal::new(None::<(i64, String)>);
    state.ui.refit_patch_columns();
    let refit = window_event_listener(leptos::ev::resize, move |_| state.ui.refit_patch_columns());
    on_cleanup(move || refit.remove());

    view! {
        // The view controls end the filter row rather than taking a row of their
        // own above the table. Only once there are rows to view.
        <PatchFilterBar>
            <Show when=move || { rows_total() > 0 }>
                <ViewModeSwitch/>
                <Show when=move || state.query.group_by.get().is_none()>
                    <ColumnMenu/>
                </Show>
                <CveSearch/>
                // In a narrow window these controls already wrap onto a line of
                // their own with room to spare, so the pager joins them there and
                // the footer below is not drawn (`.patch-filter-bar__pager`).
                <div class="patch-filter-bar__pager">
                    <Pager
                        page=Signal::derive(page)
                        page_count=Signal::derive(page_count)
                        summary=Signal::derive(pager_summary)
                        on_page=go_to
                    />
                </div>
            </Show>
        </PatchFilterBar>
        <Show
            when=move || state.query.result.with(|r| r.is_some())
            fallback=|| view! { <NoResult idle="Run a query to list patches."/> }
        >
            <ChangesPanel/>
            {move || {
                state.query.result.with(|r| {
                    let r = r.as_ref()?;
                    let exploited_only = state
                        .query
                        .applied_filters
                        .with(|a| a.as_ref().is_some_and(|a| a.exploited_only));
                    util::exploit_note(&r.exploit_data, exploited_only)
                        .map(|note| view! { <p class="scope-note">{note.to_string()}</p> })
                })
            }}
            <Show
                when=move || { rows_total() > 0 }
                fallback=move || {
                    view! {
                        <p class="empty">
                            {move || state.query.applied_filters.with(|a| util::no_match_note(a.as_ref()))}
                        </p>
                    }
                }
            >
                <Show when=move || state.action_surface_visible()>
                    <ActionBar/>
                </Show>
                <Show when=move || state.query.group_by.get().is_some()>
                    <GroupedPatches/>
                </Show>
                <Show when=move || state.query.group_by.get().is_none()>
                <div
                    class="table-wrap table-wrap--fill"
                    class:is-loading=move || state.query.view_loading.get()
                    aria-busy=move || state.query.view_loading.get().to_string()
                >
                // Hides the chosen columns by position; see `util::columns`.
                <style>
                    {move || {
                        state.ui.hidden_patch_columns.with(|hidden| {
                            util::hidden_columns_css(
                                PATCHES_TABLE_CLASS,
                                &patch_column_labels(),
                                1,
                                &REQUIRED_COLUMNS,
                                hidden,
                            )
                        })
                    }}
                </style>
                <table class=PATCHES_TABLE_CLASS>
                    <thead>
                        <tr>
                            // Deliberately outside PATCH_COLUMNS: the select column
                            // is not sortable, so it has no sort key.
                            <th scope="col" class="col-select">
                                <input
                                    type="checkbox"
                                    aria-label="Select every patch row on this page"
                                    prop:checked=move || page_selection.get().0
                                    prop:indeterminate=move || page_selection.get().1
                                    on:change=move |ev| {
                                        state.toggle_page_selection(event_target_checked(&ev));
                                        sync_header_box(&ev, page_selection.get_untracked());
                                    }
                                />
                            </th>
                            {PATCH_COLUMNS
                                .iter()
                                .map(|&(label, key)| {
                                    let help =
                                        if key == RowSortKey::Cves { util::CVES_HELP } else { "" };
                                    view! {
                                        <th
                                            scope="col"
                                            class:pin-left=key == RowSortKey::Device
                                            class:pin-right=key == RowSortKey::Status
                                            aria-sort=move || {
                                                aria_sort(state.query.patches_sort.get(), key)
                                            }
                                        >
                                            <button
                                                class="th-sort"
                                                aria-description=described(help)
                                                on:click=move |_| state.cycle_sort(key)
                                            >
                                                {sort_label(label, help)}
                                                <span aria-hidden="true">
                                                    {move || {
                                                        sort_glyph(state.query.patches_sort.get(), key)
                                                    }}
                                                </span>
                                            </button>
                                        </th>
                                    }
                                })
                                .collect_view()}
                        </tr>
                    </thead>
                    <tbody>
                        {move || {
                            rows()
                                .into_iter()
                                .map(|r| {
                                    // `r` is an `Arc` from the page signal: the
                                    // checkbox shares it, and each cell copies
                                    // only its own field.
                                    let sev = sev_class(&r.severity);
                                    let stat = status_class(&r.status);
                                    view! {
                                        <tr>
                                            <RowCheckbox row=Arc::clone(&r) range_anchor=range_anchor/>
                                            // The identity columns give way to the
                                            // patch name: cut with an ellipsis past
                                            // `.cell-clip`'s width, whole on hover.
                                            <td class="cell-clip" title=r.organization.clone()>
                                                {r.organization.clone()}
                                            </td>
                                            <td class="cell-clip" title=r.location.clone()>
                                                {r.location.clone().unwrap_or_default()}
                                            </td>
                                            <td class="cell-clip" title=r.device_role.clone()>
                                                {r.device_role.clone().unwrap_or_default()}
                                            </td>
                                            // The device and the status stay in view
                                            // while the rest scrolls under them.
                                            <td class="pin-left">
                                                <DeviceLink device_id=r.device_id name=r.device_name.clone()/>
                                                {reboot_pending_chip(r.needs_reboot)}
                                                <RunningJobChip device_id=r.device_id/>
                                            </td>
                                            <td class="cell-clip cell-os" title=r.os_name.clone()>
                                                {r.os_name.clone().unwrap_or_default()}
                                            </td>
                                            <td>{r.patch_type.clone()}</td>
                                            <td>{r.kb.clone().unwrap_or_default()}</td>
                                            // Two lines at most, the full name on hover: a long
                                            // cumulative-update title wrapped to six lines
                                            // and made every row ~100px tall. The flag sits
                                            // beside the name, not on a line under it.
                                            <td class="patch-name">
                                                <div class="patch-name__row">
                                                    <span class="clamp-2" title=r.name.clone()>{r.name.clone()}</span>
                                                    {reboot_expected_chip(r.reboot_expected)}
                                                </div>
                                            </td>
                                            <td>
                                                <span class=sev>{r.severity.clone()}</span>
                                            </td>
                                            <td>
                                                {r.cve_count.map(|n| n.to_string()).unwrap_or_default()}
                                                {exploited_chip(r.exploited_cves.clone())}
                                            </td>
                                            <td class="pin-right">
                                                <span class=stat>{r.status.clone()}</span>
                                            </td>
                                            // The day; the time is on hover. Ages are
                                            // counted in days, and the two times of day
                                            // cost the patch name 120px in every row.
                                            <DateCell stamp=r.first_seen_date.clone()/>
                                            <DateCell stamp=r.installed_date.clone()/>
                                        </tr>
                                    }
                                })
                                .collect_view()
                        }}
                    </tbody>
                </table>
                </div>
                </Show>
                // Under the table (or the groups), where it costs no row above
                // them. The pager renders nothing for a single page, and the key
                // nothing for a page without flags or for groups, which spell
                // their flags out.
                <div class="patches-footer">
                    <Show when=move || state.query.group_by.get().is_none()>
                        <FlagKey/>
                    </Show>
                    <Pager
                        page=Signal::derive(page)
                        page_count=Signal::derive(page_count)
                        summary=Signal::derive(pager_summary)
                        on_page=go_to
                    />
                </div>
            </Show>
        </Show>
    }
}

/// A timestamp cell showing its day (`util::date_part`), the whole value on hover.
#[component]
fn DateCell(stamp: Option<String>) -> impl IntoView {
    let day = stamp
        .as_deref()
        .map(util::date_part)
        .unwrap_or_default()
        .to_string();
    view! { <td title=stamp>{day}</td> }
}

/// Show/hide the Patches table's columns, in the same menu as the top bar's: Escape
/// and a press outside close it, and ticking a column keeps it open.
#[component]
fn ColumnMenu() -> impl IntoView {
    let state = expect_context::<AppState>();
    let hidden = state.ui.hidden_patch_columns;
    view! {
        <MenuButton label=String::from("Columns") class="btn-ghost" align_right=true>
            <div class="column-menu" role="group" aria-label="Visible columns">
                {PATCH_COLUMNS
                    .iter()
                    .map(|&(label, _)| {
                        let id = util::column_id(label);
                        let required = REQUIRED_COLUMNS.contains(&id.as_str());
                        let id_checked = id.clone();
                        view! {
                            <label class="column-menu__item">
                                <input
                                    type="checkbox"
                                    prop:disabled=required
                                    prop:checked=move || {
                                        hidden
                                            .with(|h| {
                                                util::column_visible(&id_checked, &REQUIRED_COLUMNS, h)
                                            })
                                    }
                                    on:change=move |_| {
                                        hidden.update(|h| util::toggle_column(h, &id, &REQUIRED_COLUMNS));
                                        hidden.with_untracked(|h| {
                                            api::set_ui_pref_str(
                                                api::PREF_PATCH_COLUMNS,
                                                &util::serialize_hidden_columns(h),
                                            )
                                        });
                                    }
                                />
                                {label}
                                {required.then_some(" (always shown)")}
                            </label>
                        }
                    })
                    .collect_view()}
                <p class="column-menu__note">
                    "Only this table on screen — the Excel export always writes every column."
                </p>
            </div>
        </MenuButton>
    }
}

/// Flat / By device / By patch switch for the Patches tab. Grouping is a backend
/// re-query over the cached rows, not a client-side regroup of the visible page.
#[component]
fn ViewModeSwitch() -> impl IntoView {
    let state = expect_context::<AppState>();
    // "By product" folds every version of a third-party product (NinjaOne's
    // `productIdentifier`) into one group; OS patches group as they do by patch.
    const MODES: [(Option<GroupBy>, &str); 4] = [
        (None, "Flat"),
        (Some(GroupBy::Device), "By device"),
        (Some(GroupBy::Patch), "By patch"),
        (Some(GroupBy::Product), "By product"),
    ];
    view! {
        // No visible "View" label: on the filter row the four modes name themselves,
        // and the label was the width that wrapped them under it.
        <div class="view-modes" role="group" aria-label="Patch view mode">
            {MODES
                .iter()
                .map(|(mode, label)| {
                    let mode = *mode;
                    let active = move || state.query.group_by.get() == mode;
                    view! {
                        <button
                            class=move || if active() { "chip chip-on" } else { "chip" }
                            aria-pressed=move || active().to_string()
                            on:click=move |_| state.set_group_by(mode)
                        >
                            {*label}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// The grouped Patches view: one expandable row per group, its members loaded on
/// demand. Selection stays per patch row — expanding a group and ticking one of
/// its members selects exactly that patch, the same as in the flat table.
#[component]
fn GroupedPatches() -> impl IntoView {
    let state = expect_context::<AppState>();
    let groups = move || state.query.groups.get();
    let by_device = move || state.query.group_by.get() == Some(GroupBy::Device);
    view! {
        <Show
            when=move || !groups().is_empty()
            fallback=|| view! { <p class="empty">"No groups to show."</p> }
        >
            <ul
                class="groups"
                class:is-loading=move || state.query.view_loading.get()
                aria-busy=move || state.query.view_loading.get().to_string()
            >
                {move || {
                    groups()
                        .into_iter()
                        .map(|g| {
                            let key = g.key.clone();
                            // Each closure below outlives the others, so every one
                            // takes its own clone of the key.
                            let (k_sel, k_tick, tog_key, mem_key, k_retry) =
                                (key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
                            let skip_at = TickedAt::Group(key.clone());
                            let ticked = skip_at.clone();
                            // Signal::derive is Copy, so the caret and the
                            // aria-expanded attribute can both read it.
                            let open = Signal::derive(move || {
                                state.query.expanded.with(|e| e.contains(&key))
                            });
                            // One evaluation per change for both checkbox props,
                            // notifying only when (all, some) flips.
                            let selection =
                                Memo::new(move |_| state.group_selection_state(&k_sel));
                            // This group's own entry, compared by pointer: another
                            // group loading or being ticked rewrites the map but
                            // not this `Arc`, so this body's table is not
                            // re-cloned or re-rendered.
                            let members = Memo::new_with_compare(
                                move |_| state.query.members.with(|m| m.get(&mem_key).cloned()),
                                util::member_entry_changed,
                            );
                            let sev = sev_class(&g.severity);
                            let count = util::group_count_label(by_device(), g.rows, g.devices);
                            let sub = g.sublabel.clone().unwrap_or_default();
                            let label = g.label.clone();
                            let aria = format!("Select all loaded patches in {label}");
                            let tick_label = label.clone();
                            view! {
                                <li class="group">
                                    <div class="group-head">
                                        <input
                                            type="checkbox"
                                            aria-label=aria
                                            prop:checked=move || selection.get().0
                                            prop:indeterminate=move || selection.get().1
                                            on:change=move |ev| {
                                                state
                                                    .toggle_group_selection(
                                                        &k_tick,
                                                        tick_label.clone(),
                                                        event_target_checked(&ev),
                                                    );
                                                sync_header_box(&ev, selection.get_untracked());
                                                state
                                                    .actions
                                                    .last_ticked
                                                    .set(event_target_checked(&ev).then(|| ticked.clone()));
                                            }
                                        />
                                        <SkipToActions at=skip_at/>
                                        <button
                                            class="group-toggle"
                                            aria-expanded=move || open.get().to_string()
                                            aria-description=g
                                                .exploited
                                                .then(|| util::exploited_title(None))
                                            on:click=move |_| state.toggle_group(tog_key.clone())
                                        >
                                            <span class="group-caret">
                                                {move || if open.get() { "▾" } else { "▸" }}
                                            </span>
                                            <span class="group-label">{g.label}</span>
                                            <span class="group-sub">{sub}</span>
                                            <span class=sev>{g.severity}</span>
                                            // Inside the group's button, so no
                                            // button of its own: focusing or tapping
                                            // that one shows what it means.
                                            {g.exploited.then(|| {
                                                let help = util::exploited_title(None);
                                                view! {
                                                    <span
                                                        class="chip-note chip-exploited"
                                                        title=help.clone()
                                                        data-help=help
                                                    >
                                                        "exploited"
                                                    </span>
                                                }
                                            })}
                                            <span class="group-count">{count}</span>
                                            {reboot_pending_chip(g.needs_reboot)}
                                            {reboot_expected_chip(g.reboot_expected)}
                                            {g.device_id.map(|id| view! { <RunningJobChip device_id=id/> })}
                                            <Show when=move || g.offline>
                                                <span class="chip-note">"offline"</span>
                                            </Show>
                                        </button>
                                    </div>
                                    <Show when=move || open.get()>
                                        {
                                            let k_retry = k_retry.clone();
                                            move || {
                                                match members.get().as_deref() {
                                                    None => {
                                                        view! {
                                                            <p class="empty">"Loading…"</p>
                                                        }
                                                            .into_any()
                                                    }
                                                    Some(util::MemberLoad::Failed(e)) => {
                                                        let k_retry = k_retry.clone();
                                                        view! {
                                                            <LoadFailed
                                                                message=format!("Couldn't load this group's patches: {e}")
                                                                on_retry=Callback::new(move |()| {
                                                                    state.retry_group(k_retry.clone())
                                                                })
                                                            />
                                                        }
                                                            .into_any()
                                                    }
                                                    Some(util::MemberLoad::Ready(rows)) => {
                                                        let rows = Arc::clone(rows);
                                                        let capped = rows.len() >= GROUP_MEMBER_LIMIT;
                                                        view! {
                                                            <>
                                                                <GroupMembers rows=rows/>
                                                                // Never imply a partial
                                                                // list is the whole group.
                                                                <Show when=move || capped>
                                                                    <p class="empty">
                                                                        "Showing the first "
                                                                        {group_thousands(
                                                                            GROUP_MEMBER_LIMIT,
                                                                        )}
                                                                        " — narrow the filters to see the rest."
                                                                    </p>
                                                                </Show>
                                                            </>
                                                        }
                                                            .into_any()
                                                    }
                                                }
                                            }
                                        }
                                    </Show>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </Show>
    }
}

/// The select cell of one patch row — the flat table and a group's members render
/// the same checkbox, which ticks exactly this patch on this device. `Apply` still
/// installs everything approved on the device; the per-row detail is what a
/// `kbAllowList` script is given.
///
/// Takes the row behind an `Arc`: both closures need an owned `'static` row, and
/// `PatchRow` carries a dozen-plus `String`s, so cloning it per closure meant ~200
/// row copies for every reactive re-render of a 100-row page. An `Arc` makes each
/// closure's copy a refcount bump.
///
/// With `range_anchor` (the flat table), a Shift-click also ticks or clears every
/// row between this one and the row clicked before it, to this box's new state
/// (`util::shift_click_range`). A group's members take no anchor: a range across
/// two groups' lists would tick rows the operator cannot see together.
#[component]
fn RowCheckbox(
    row: Arc<PatchRow>,
    #[prop(optional)] range_anchor: Option<RwSignal<Option<(i64, String)>>>,
) -> impl IntoView {
    let state = expect_context::<AppState>();
    let label = format!(
        "Select {} on {}",
        row.kb
            .clone()
            .filter(|k| !k.is_empty())
            .unwrap_or_else(|| row.name.clone()),
        row.device_name,
    );
    let checked_row = Arc::clone(&row);
    let clicked_row = Arc::clone(&row);
    let ticked = TickedAt::Row(row.device_id, patch_key(&row));
    let skip_at = ticked.clone();
    view! {
        <td class="col-select">
            <input
                type="checkbox"
                aria-label=label
                prop:disabled=!util::row_selectable(&row)
                prop:checked=move || state.is_row_selected(&checked_row)
                // Runs before `change`, with the box already flipped. The range
                // lands as one selection update; `change` then re-applies this
                // row's own tick, which is idempotent.
                on:click=move |ev| {
                    let Some(anchor) = range_anchor else {
                        return;
                    };
                    let me = (clicked_row.device_id, patch_key(&clicked_row));
                    if ev.shift_key() {
                        let rows = state.query.page_rows.get_untracked();
                        let range = util::shift_click_range(
                            anchor
                                .get_untracked()
                                .and_then(|(device, key)| util::row_position(&rows, device, &key)),
                            util::row_position(&rows, me.0, &me.1),
                        );
                        if let Some(range) = range {
                            state.toggle_rows_selection(&rows[range], event_target_checked(&ev));
                        }
                    }
                    anchor.set(Some(me));
                }
                on:change=move |ev| {
                    let on = event_target_checked(&ev);
                    state.toggle_row_selection(&row, on);
                    state.actions.last_ticked.set(on.then(|| ticked.clone()));
                }
            />
            <SkipToActions at=skip_at/>
        </td>
    }
}

/// Puts a header checkbox back in step with the selection after its click.
///
/// The browser flips the box before `on:change` runs, and `prop:checked` is
/// rewritten only when the `(all, some)` memo changes value — so a click whose
/// toggle changed nothing (an orphan-only page, a group whose members failed to
/// load) left the box showing a state the selection never reached. Reading the memo
/// untracked here recomputes it against the post-toggle selection; on the async
/// group path it reads unticked until the members land, which the memo's own
/// effect then reflects.
fn sync_header_box(ev: &web_sys::Event, (all, some): (bool, bool)) {
    let el = event_target::<web_sys::HtmlInputElement>(ev);
    el.set_checked(all);
    el.set_indeterminate(some);
}

/// The member rows inside an expanded group. Deliberately a compact table rather
/// than the full detail grid — the group header already carries the shared columns.
#[component]
fn GroupMembers(rows: Arc<Vec<PatchRow>>) -> impl IntoView {
    let state = expect_context::<AppState>();
    // Read once: a regroup drops every member slot (`reset_members`), so this
    // table never outlives the grouping it was built for.
    let by_device = state.query.group_by.get_untracked() == Some(GroupBy::Device);
    view! {
        <div class="table-wrap">
            <table class="group-members">
                <thead>
                    <tr>
                        // Named for a screen reader only: the boxes under it say
                        // what they are to the eye, and the group's own box above
                        // is the one that ticks them all.
                        <th scope="col" class="col-select">
                            <span class="sr-only">"Select"</span>
                        </th>
                        {util::group_member_headers(by_device)
                            .into_iter()
                            .map(|label| view! { <th scope="col">{label}</th> })
                            .collect_view()}
                    </tr>
                </thead>
                <tbody>
                    {rows
                        .iter()
                        .map(|r| {
                            let sev = sev_class(&r.severity);
                            let stat = status_class(&r.status);
                            // The one copy of the row: the checkbox and the cell
                            // closures below all share it.
                            let (first, second) = if by_device {
                                (r.kb.clone().unwrap_or_default().into_any(), r.name.clone())
                            } else {
                                let link = view! {
                                    <DeviceLink device_id=r.device_id name=r.device_name.clone()/>
                                };
                                (link.into_any(), r.organization.clone())
                            };
                            // The member is a patch in a device group and a device in
                            // a patch group; it carries its own half's flags, and the
                            // group header the other's.
                            let device_chip =
                                (!by_device).then(|| reboot_pending_chip(r.needs_reboot));
                            let patch_chips = by_device
                                .then(|| {
                                    view! {
                                        {exploited_chip(r.exploited_cves.clone())}
                                        {reboot_expected_chip(r.reboot_expected)}
                                    }
                                });
                            let r = Arc::new(r.clone());
                            let second_title = second.clone();
                            view! {
                                <tr>
                                    <RowCheckbox row=Arc::clone(&r)/>
                                    // In a device group the members are patches; in a
                                    // patch group they are the devices it's missing on.
                                    <td>{first}{device_chip}</td>
                                    <td class="patch-name">
                                        // The clamp cuts a long name at two lines;
                                        // the tooltip has all of it, as in the flat table.
                                        <span class="clamp-2" title=second_title>{second}</span>
                                        {patch_chips}
                                    </td>
                                    <td><span class=sev>{r.severity.clone()}</span></td>
                                    <td><span class=stat>{r.status.clone()}</span></td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        </div>
    }
}

/// "exploited": the row's KB fixes a vulnerability exploited in the wild
/// ([`util::EXPLOITED_HELP`]); the tooltip names which. A button, so a keyboard and a
/// touch screen can open it too (`help_tip::HelpTip`).
fn exploited_chip(cves: Option<String>) -> impl IntoView {
    cves.map(|c| {
        let help = util::exploited_title(Some(&c));
        view! {
            <button
                type="button"
                class="chip-note chip-exploited"
                title=help.clone()
                aria-description=help.clone()
                data-help=help
            >
                "exploited"
            </button>
        }
    })
}

/// "reboot pending": the device's own flag ([`util::REBOOT_PENDING_HELP`]).
fn reboot_pending_chip(pending: bool) -> impl IntoView {
    pending.then(|| {
        flag_chip(
            util::REBOOT_PENDING,
            util::flag_title(util::REBOOT_PENDING, util::REBOOT_PENDING_HELP),
        )
    })
}

/// What the patch says about a reboot ([`util::REBOOT_EXPECTED_HELP`]): NinjaOne's own
/// answer ("reboot required", "reboot possible", "no reboot") or the backend's estimate
/// ("reboot likely"), and nothing when neither said anything.
pub(super) fn reboot_expected_chip(expected: RebootExpected) -> Option<impl IntoView> {
    util::reboot_expected_flag(expected)
        .map(|flag| flag_chip(flag, util::flag_title(flag, util::REBOOT_EXPECTED_HELP)))
}

/// What the glyphs on this page stand for. Drawn only in the windows where the flat
/// table shows glyphs without their words (`.flag-key` in styles.css), and hidden
/// from the accessibility tree: every chip already carries its words there.
#[component]
fn FlagKey() -> impl IntoView {
    let state = expect_context::<AppState>();
    let key = Memo::new(move |_| {
        state.query.page_rows.with(|rows| {
            state.live_jobs.jobs.with(|jobs| {
                util::flag_key(rows.iter().map(Arc::as_ref), |device_id| {
                    jobs.as_ref()
                        .is_some_and(|j| util::running_jobs_title(&j.jobs, device_id).is_some())
                })
            })
        })
    });
    move || {
        let flags = key.get();
        (!flags.is_empty()).then(|| {
            view! {
                <p class="flag-key" aria-hidden="true">
                    {flags
                        .into_iter()
                        .map(|f| {
                            view! {
                                <span class="flag-key__item">
                                    <span class=format!("chip-note {}", f.class)>{f.glyph}</span>
                                    {f.label}
                                </span>
                            }
                        })
                        .collect_view()}
                </p>
            }
        })
    }
}
