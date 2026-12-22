//! The Failures tab: one row per failing patch, each drilling down to its rows.

use super::*;

#[component]
pub(super) fn FailuresTable() -> impl IntoView {
    let state = expect_context::<AppState>();
    // Backend ships the failure rollup whole (one entry per failing patch) in the
    // summary, already sorted by affected-device count — that order until a
    // header is clicked.
    let sort = RwSignal::new(None::<util::ColumnSort>);
    let failures = move || {
        let mut rows = state
            .query
            .result
            .with(|r| r.as_ref().map(|r| r.failures.clone()).unwrap_or_default());
        util::sort_by_column(&mut rows, sort.get(), util::failure_sort_value);
        rows
    };
    let has_failures = move || {
        state
            .query
            .result
            .with(|r| r.as_ref().is_some_and(|r| !r.failures.is_empty()))
    };

    view! {
        <PatchFilterBar/>
        <Show
            when=has_failures
            fallback=move || {
                if state.query.result.with(Option::is_none) {
                    return view! { <NoResult idle="Run a query to see failed installs."/> }
                        .into_any();
                }
                // A query that never asked for failed installs cannot have found
                // any: say so, and offer the one click that asks.
                let looked = state.query.applied_filters.with(|a| {
                    a.as_ref().is_some_and(|a| a.statuses.iter().any(|s| s == "FAILED"))
                });
                if looked {
                    view! { <p class="empty">"No failed installs in this scope and window."</p> }
                        .into_any()
                } else {
                    view! {
                        <div class="empty">
                            <p>"These results don't include failed installs."</p>
                            <button
                                class="btn btn-primary"
                                on:click=move |_| state.include_status_and_run("FAILED")
                            >
                                "Include failed installs and run"
                            </button>
                        </div>
                    }
                        .into_any()
                }
            }
        >
            <div class="table-wrap table-wrap--fill">
                <table>
                    <thead>
                        // Seven columns spelled as `rows::FailureGroup::COLUMNS`
                        // spells them (`util::FAILURE_HEADERS`). `Patch Type` was
                        // missing here while the workbook and the HTML report both
                        // carried it, so the on-screen table could not tell an OS
                        // failure from a third-party one — and third-party rows show
                        // "(no KB)", which is exactly when the distinction matters.
                        <SortHeaderRow
                            labels=&util::FAILURE_HEADERS
                            sort=sort
                            unsortable=&util::FAILURE_UNSORTABLE
                        />
                    </thead>
                    <tbody>
                        {move || {
                            failures()
                                .into_iter()
                                .map(|f| {
                                    let sev = sev_class(&f.severity);
                                    // Third-party patches carry no `kbNumber`, so fall
                                    // back to the name — `search_allowed` matches the
                                    // needle against KB *and* name, so one control
                                    // covers both.
                                    let needle = f
                                        .kb
                                        .clone()
                                        .filter(|k| !k.is_empty())
                                        .unwrap_or_else(|| f.name.clone());
                                    let title = format!("Show the rows for {needle}");
                                    let kb_label = f.kb.clone().unwrap_or_default();
                                    let devices = util::failure_devices(&f);
                                    let more = util::more_devices_note(&f);
                                    view! {
                                        <tr>
                                            <td>
                                                <span class=sev>{f.severity}</span>
                                            </td>
                                            <td>{f.patch_type}</td>
                                            <td>
                                                <button
                                                    class="drill"
                                                    title=title
                                                    on:click=move |_| {
                                                        state.drill_to_patch(needle.clone())
                                                    }
                                                >
                                                    {if kb_label.is_empty() {
                                                        "(no KB)".to_string()
                                                    } else {
                                                        kb_label.clone()
                                                    }}
                                                </button>
                                            </td>
                                            <td class="patch-name"><span class="clamp-2" title=f.name.clone()>{f.name.clone()}</span></td>
                                            <td>{f.affected_devices}</td>
                                            <td>{f.latest_failure.unwrap_or_default()}</td>
                                            <td class="device-list">
                                                {devices
                                                    .into_iter()
                                                    .enumerate()
                                                    .map(|(i, (id, name))| {
                                                        view! {
                                                            {(i > 0).then_some(", ")}
                                                            <DeviceLink device_id=id name=name/>
                                                        }
                                                    })
                                                    .collect_view()}
                                                {more}
                                            </td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                        }}
                    </tbody>
                </table>
            </div>
        </Show>
    }
}
