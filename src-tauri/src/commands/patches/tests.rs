use super::*;
use crate::auth::AuthState;
use crate::model::Organization;
use serde_json::json;
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn empty_summary() -> QuerySummary {
    QuerySummary::from_result(
        &QueryResult {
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
        },
        FIRST_PAGE_ROWS,
    )
}

/// The frontend discards a superseded response itself (it applies only its own
/// newest `query_seq`), so this must not become an error the operator never
/// caused — a manual Run overtaken by an auto-refresh tick is routine.
#[test]
fn a_superseded_query_still_returns_its_summary() {
    assert!(summary_for(StoreOutcome::Superseded, empty_summary(), 7).is_ok());
    assert!(summary_for(StoreOutcome::Stored, empty_summary(), 7).is_ok());
}

/// A query no longer waits for its baseline to reach disk — but the next one still
/// reads it only once it has. The save used to be awaited before the rows were
/// handed back; before that it was detached outright, so the next query (an
/// auto-refresh tick, a quick re-run) could load the baseline before the save
/// landed and report changes against the run before this one. The gate keeps the
/// ordering and moves the wait to the reader.
#[tokio::test]
async fn a_stored_run_returns_before_its_baseline_is_saved_and_the_next_read_waits() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration as StdDuration;

    let gate = PersistGate::default();
    let saved = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&saved);
    let (release, held) = std::sync::mpsc::channel::<()>();
    persist_if_stored(
        &gate,
        &StoreOutcome::Stored,
        vec![Box::new(move || {
            held.recv().ok();
            flag.store(true, Ordering::SeqCst);
        })],
    )
    .await;
    assert!(
        !saved.load(Ordering::SeqCst),
        "the query came back while its save was still running"
    );
    assert!(
        tokio::time::timeout(StdDuration::from_millis(50), gate.settled())
            .await
            .is_err(),
        "a reader must wait for the save in flight"
    );

    release.send(()).expect("release the save");
    gate.settled().await;
    assert!(
        saved.load(Ordering::SeqCst),
        "the reader was let through before the save landed"
    );

    // A run that did not win the cache never becomes the baseline.
    for outcome in [
        StoreOutcome::Superseded,
        StoreOutcome::TenantChanged,
        StoreOutcome::SessionCleared,
        StoreOutcome::Poisoned,
    ] {
        let wrote = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&wrote);
        persist_if_stored(
            &gate,
            &outcome,
            vec![Box::new(move || flag.store(true, Ordering::SeqCst))],
        )
        .await;
        gate.settled().await;
        assert!(!wrote.load(Ordering::SeqCst));
    }
}

/// Two stored runs save in the order they finished, each batch whole before the
/// next starts, and a save that panics neither wedges the gate nor skips its
/// sibling: an older snapshot must never land over a newer one.
#[tokio::test]
async fn queued_saves_land_in_order_and_a_panic_does_not_wedge_the_gate() {
    use std::sync::{Arc, Mutex};

    let gate = PersistGate::default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let note = |entry: &'static str| {
        let log = Arc::clone(&log);
        Box::new(move || log.lock().expect("log").push(entry)) as Box<dyn FnOnce() + Send>
    };
    gate.queue(vec![
        Box::new(|| {
            std::thread::sleep(std::time::Duration::from_millis(80));
            panic!("a save that fails outright");
        }),
        note("first run's ledger"),
    ])
    .await;
    gate.queue(vec![note("second run's snapshot")]).await;
    gate.settled().await;
    assert_eq!(
        *log.lock().expect("log"),
        ["first run's ledger", "second run's snapshot"]
    );
}

/// The console link is the configured instance plus a device id and nothing else;
/// the orphan row's id 0 and an instance that is not an origin open nothing.
#[test]
fn the_console_link_is_the_instance_origin_and_a_device_id() {
    assert_eq!(
        device_console_url("https://eu.ninjarmm.com", 4217).as_deref(),
        Ok("https://eu.ninjarmm.com/#/deviceDashboard/4217/overview")
    );
    assert_eq!(
        device_console_url("https://app.ninjarmm.com/", 1).as_deref(),
        Ok("https://app.ninjarmm.com/#/deviceDashboard/1/overview")
    );
    assert!(device_console_url("https://app.ninjarmm.com", 0).is_err());
    assert!(device_console_url("https://app.ninjarmm.com", -5).is_err());
    assert!(device_console_url("https://evil.example/x?y", 1).is_err());
    assert!(device_console_url("not a url", 1).is_err());
}

/// The link's anchor is the README heading, which a rename would leave pointing at
/// the top of the page.
#[test]
fn the_setup_guide_link_names_a_heading_the_readme_has() {
    let readme = include_str!("../../../../README.md");
    assert!(SETUP_GUIDE_URL.ends_with("#ninjaone-setup"));
    assert!(readme.lines().any(|l| l == "## NinjaOne setup"));
}

/// Cancelling a query drops its work where it stands — which is what aborts the
/// requests a fetch holds — and ends it with the code the frontend reads as "not a
/// failure". Work that finishes first is simply returned.
#[tokio::test]
async fn a_cancelled_query_drops_its_work_and_says_so_by_code() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let held = DropFlag(Arc::clone(&dropped));
    let fetch = async move {
        let _held = held;
        std::future::pending::<()>().await;
    };
    let mut cancelled = std::pin::pin!(std::future::ready(()));
    let err = unless_cancelled(&mut cancelled, 7, fetch)
        .await
        .expect_err("the cancel wins over a fetch that never finishes");
    assert_eq!(err.code, Some(ERR_CANCELLED));
    assert!(dropped.load(Ordering::SeqCst), "the fetch was not dropped");

    let mut never = std::pin::pin!(std::future::pending::<()>());
    assert_eq!(
        unless_cancelled(&mut never, 7, async { 42 })
            .await
            .expect("not cancelled"),
        42
    );
}

/// The frontend has no guard for this: `query_seq` counts runs it *starts*, and
/// switching instance never bumps it, so a returned summary was rendered — the
/// previous tenant's rows and rollups over the new tenant's empty cache, while
/// paging and export read the miss. Returning the summary here is the bug.
#[test]
fn a_tenant_switch_mid_query_refuses_to_hand_back_a_renderable_summary() {
    let err = summary_for(StoreOutcome::TenantChanged, empty_summary(), 7)
        .expect_err("a result the cache refused must not be rendered");
    assert!(
        err.message.contains("instance changed"),
        "the operator just switched instance; say so instead of a generic failure: {}",
        err.message
    );
}

/// Same shape: the rows would be on screen while every path that re-reads them
/// (paging, export, the HTML report) fails.
#[test]
fn a_poisoned_cache_refuses_to_hand_back_a_renderable_summary() {
    assert!(summary_for(StoreOutcome::Poisoned, empty_summary(), 7).is_err());
    // Same rule, sharper case: the operator signed out (or re-authorized as
    // someone else) mid-query, so these rows belong to the session that just
    // ended and the cache deliberately refused them. Returning the summary would
    // paint them over a cache that cannot serve a single page of them.
    let err = summary_for(StoreOutcome::SessionCleared, empty_summary(), 7)
        .expect_err("a cleared session must not yield a renderable summary");
    assert!(
        err.message.contains("session ended"),
        "the message must name the cause: {}",
        err.message
    );
}

/// `FIRST_PAGE_ROWS` and the frontend's `PATCHES_PAGE_SIZE` must agree: the
/// summary seeds page 0 inline, and the frontend renders that seed directly
/// rather than fetching it. If the backend sends more rows than a page holds,
/// the surplus is invisible until the operator pages away and back; if it sends
/// fewer, page 0 is short while `rows_total` promises more.
///
/// The two crates share no code (native vs wasm32 targets), so the only thing
/// linking them was a doc comment saying "must match". This reads the frontend's
/// declaration and fails on drift.
#[test]
fn the_seeded_first_page_matches_the_frontend_page_size() {
    const FRONTEND_APP_RS: &str = include_str!("../../../../web-rs/src/app.rs");

    let declared = FRONTEND_APP_RS
        .lines()
        .find_map(|l| l.trim().strip_prefix("const PATCHES_PAGE_SIZE: usize = "))
        .and_then(|v| v.trim_end_matches(';').parse::<usize>().ok())
        .expect("web-rs/src/app.rs must declare `const PATCHES_PAGE_SIZE: usize = N;`");

    assert_eq!(
        FIRST_PAGE_ROWS, declared,
        "FIRST_PAGE_ROWS ({FIRST_PAGE_ROWS}) and the frontend's PATCHES_PAGE_SIZE \
         ({declared}) must be the same number"
    );
}

fn args_with(statuses: Vec<PatchStatus>, patch_type: PatchType) -> PatchQueryArgs {
    PatchQueryArgs {
        filter: FilterParams::default(),
        patch_type,
        statuses,
        install_after_days: None,
    }
}

/// Both `Installed` *and* `Failed` are install results and must route to the
/// history endpoints. Routing `Failed` to the current feed was a real bug — it
/// never appears there ("patches for which there were no installation
/// attempts"), so a FAILED query returned nothing at all.
#[test]
fn install_results_route_to_history_and_the_rest_narrow_the_current_feed() {
    let history = QueryPlan::build(
        args_with(vec![PatchStatus::Failed], PatchType::All),
        30,
        fixed_now(),
    )
    .expect("a valid plan");
    assert!(history.want_installs);
    // The set carries FAILED too: it narrows only the *rows* built from the
    // current feed (the rollups take the unnarrowed feed), and a FAILED record
    // that does arrive there has to be visible under the Failed selection.
    assert_eq!(
        history.current_status_set,
        HashSet::from(["FAILED"]),
        "the current-feed row filter carries every selected status"
    );

    let pending = QueryPlan::build(
        args_with(vec![PatchStatus::Pending], PatchType::All),
        30,
        fixed_now(),
    )
    .expect("a valid plan");
    assert!(
        !pending.want_installs,
        "no history fetch for a pending query"
    );
    assert!(!pending.current_status_set.is_empty());
}

/// The pushdown is what keeps the failure dashboard from downloading the
/// window's successful installs just to drop them — but with both statuses
/// requested it must be absent, or the other kind of record never arrives.
#[test]
fn a_single_install_status_is_pushed_down_and_two_are_not() {
    let one = QueryPlan::build(
        args_with(vec![PatchStatus::Failed], PatchType::All),
        30,
        fixed_now(),
    )
    .expect("a valid plan");
    assert_eq!(one.install_status, Some("FAILED"));

    let both = QueryPlan::build(
        args_with(
            vec![PatchStatus::Failed, PatchStatus::Installed],
            PatchType::All,
        ),
        30,
        fixed_now(),
    )
    .expect("a valid plan");
    assert_eq!(both.install_status, None);
    assert_eq!(both.install_status_set.len(), 2);
}

/// `Duration::days` panics on an out-of-range count, and a settings.json
/// predating the range validation (or edited by hand) can still carry one. A
/// zero or negative lookback is worse than useless: it inverts into a *future*
/// lower bound that matches no install history at all.
#[test]
fn the_install_window_is_clamped_against_hand_edited_settings() {
    let now = fixed_now();
    for (requested, expect_days) in [(Some(0), 1), (Some(-5), 1), (Some(7), 7)] {
        let plan = QueryPlan::build(
            PatchQueryArgs {
                install_after_days: requested,
                ..args_with(vec![PatchStatus::Installed], PatchType::All)
            },
            30,
            now,
        )
        .expect("a valid plan");
        assert_eq!(
            plan.install_window.after,
            (now - crate::model::days(expect_days)).as_second(),
            "requested {requested:?} should clamp to {expect_days} day(s)"
        );
    }
    // An absurd stored window must not reach `Duration::days` unclamped.
    let huge = QueryPlan::build(
        PatchQueryArgs {
            install_after_days: Some(i64::MAX),
            ..args_with(vec![PatchStatus::Installed], PatchType::All)
        },
        30,
        now,
    )
    .expect("a valid plan");
    assert_eq!(
        huge.install_window.after,
        (now - crate::model::days(MAX_WINDOW_DAYS)).as_second()
    );
}

/// A custom install range replaces the relative lookback outright — the per-query
/// override and the configured default both — and a malformed one fails the plan
/// instead of running under a window the export would misstate.
#[test]
fn an_absolute_install_range_replaces_the_relative_lookback() {
    let now = fixed_now();
    let after = (now - crate::model::days(60)).as_second();
    let before = (now - crate::model::days(31)).as_second();
    let plan = QueryPlan::build(
        PatchQueryArgs {
            filter: FilterParams {
                installed_after: Some(after),
                installed_before: Some(before),
                ..FilterParams::default()
            },
            install_after_days: Some(7),
            ..args_with(vec![PatchStatus::Installed], PatchType::All)
        },
        30,
        now,
    )
    .expect("a valid range");
    assert_eq!(
        plan.install_window,
        InstallWindow {
            after,
            before: Some(before),
            relative_days: None,
        }
    );

    let relative = QueryPlan::build(
        args_with(vec![PatchStatus::Installed], PatchType::All),
        30,
        now,
    )
    .expect("a valid plan");
    assert_eq!(relative.install_window.before, None);
    assert_eq!(relative.install_window.relative_days, Some(30));

    let inverted = QueryPlan::build(
        PatchQueryArgs {
            filter: FilterParams {
                installed_after: Some(before),
                installed_before: Some(after),
                ..FilterParams::default()
            },
            ..args_with(vec![PatchStatus::Installed], PatchType::All)
        },
        30,
        now,
    );
    assert!(
        inverted.is_err(),
        "an inverted range is refused, not swapped"
    );

    // The same stale range on a Pending-only query is never used (and its control
    // is hidden), so it must not fail the query.
    let pending = QueryPlan::build(
        PatchQueryArgs {
            filter: FilterParams {
                installed_after: Some(before),
                installed_before: Some(after),
                ..FilterParams::default()
            },
            ..args_with(vec![PatchStatus::Pending], PatchType::All)
        },
        30,
        now,
    );
    assert!(pending.is_ok(), "an unused range is not validated");
}

/// The relative first-seen window is resolved to an absolute bound here because
/// `build_rows`, which applies it, has no clock.
#[test]
fn a_relative_detection_window_becomes_an_absolute_lower_bound() {
    let now = fixed_now();
    let plan = QueryPlan::build(
        PatchQueryArgs {
            filter: FilterParams {
                detected_within_days: Some(7),
                ..FilterParams::default()
            },
            ..args_with(vec![PatchStatus::Pending], PatchType::All)
        },
        30,
        now,
    )
    .expect("a valid plan");
    assert_eq!(
        plan.filter.detected_after,
        Some((now - crate::model::days(7)).as_second())
    );
}

/// A family the query cannot display is never worth a whole-fleet page-through.
#[test]
fn the_requested_patch_type_decides_which_families_are_fetched() {
    let os = QueryPlan::build(
        args_with(vec![PatchStatus::Pending], PatchType::Os),
        30,
        fixed_now(),
    )
    .expect("a valid plan");
    assert!(os.include_os && !os.include_sw);

    let all = QueryPlan::build(
        args_with(vec![PatchStatus::Pending], PatchType::All),
        30,
        fixed_now(),
    )
    .expect("a valid plan");
    assert!(all.include_os && all.include_sw);
}

/// A fixed clock so the first-seen/install windows, SLA aging, and `generated_at`
/// are deterministic regardless of when the test runs.
fn fixed_now() -> Timestamp {
    Timestamp::from_second(1_700_000_000).unwrap() // 2023-11-14T22:13:20Z
}

/// Lookups resolved up front — the org/location/role *fetch* is covered by the
/// `api::mod` tests; here they only need to label rows so the join is assertable.
fn lookups() -> Lookups {
    Arc::new(LookupSet {
        orgs: vec![Organization {
            id: 1,
            name: "Alpha".into(),
        }],
        locations: vec![],
        roles: vec![],
        device_groups: vec![],
        locations_error: None,
        device_groups_error: None,
    })
}

fn client(server: &MockServer) -> NinjaApiClient {
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    NinjaApiClient::new(http, auth)
}

/// The whole-fleet device future `run_query` now expects, backed by the test's
/// `/devices-detailed` mock (the caching itself lives in `AppState` and is
/// exercised separately). Keeps the existing per-test device mocks in play.
async fn fleet_devices_via(c: &NinjaApiClient) -> anyhow::Result<(Arc<Vec<Device>>, Timestamp)> {
    Ok((Arc::new(c.devices(None, None).await?), fixed_now()))
}

/// The whole-fleet current-patches future, backed by the test's
/// `/queries/os-patches` mock. The software half is empty here because these tests
/// mount no software mock; the family that carries the six-figure feed is covered
/// by [`fleet_current_both_via`] instead — for a long time it was covered by
/// nothing at all. `fetched_at` is fixed for determinism.
async fn fleet_current_via(c: &NinjaApiClient) -> anyhow::Result<CurrentPatches> {
    Ok(CurrentPatches {
        os: Arc::new(c.fleet_os_patches(None, None, None).await?),
        sw: Arc::new(Vec::new()),
        fetched_at: fixed_now(),
        os_fetched_at: Some(fixed_now()),
        sw_fetched_at: Some(fixed_now()),
        os_scoped: false,
        sw_scoped: false,
    })
}

/// [`fleet_current_via`] with both families actually fetched, as production does.
async fn fleet_current_both_via(c: &NinjaApiClient) -> anyhow::Result<CurrentPatches> {
    Ok(CurrentPatches {
        os: Arc::new(c.fleet_os_patches(None, None, None).await?),
        sw: Arc::new(c.fleet_software_patches_sliced(None, None, None).await?),
        fetched_at: fixed_now(),
        os_fetched_at: Some(fixed_now()),
        sw_fetched_at: Some(fixed_now()),
        os_scoped: false,
        sw_scoped: false,
    })
}

/// An empty first-seen ledger: every record is dated by NinjaOne's time alone.
async fn no_ledger() -> anyhow::Result<Arc<TenantLedger>> {
    Ok(Arc::new(TenantLedger::empty("https://app.ninjarmm.com\n")))
}

fn args(patch_type: PatchType, statuses: Vec<PatchStatus>) -> PatchQueryArgs {
    PatchQueryArgs {
        filter: FilterParams::default(),
        patch_type,
        statuses,
        install_after_days: None,
    }
}

fn dev(id: i64, org: i64) -> Device {
    Device {
        id,
        system_name: Some(format!("srv{id}")),
        display_name: None,
        organization_id: Some(org),
        location_id: None,
        node_role_id: None,
        node_class: Some("WINDOWS_SERVER".into()),
        offline: Some(false),
        os: None,
        last_contact: None,
        pending_reboot_reason: None,
        vulnerabilities: None,
    }
}

fn cur(device_id: i64, kb: &str, status: &str, severity: &str) -> Patch {
    Patch {
        device_id: Some(device_id),
        kb_number: Some(kb.into()),
        name: None,
        severity: Some(severity.into()),
        status: Some(status.into()),
        collected_timestamp: Some(fixed_now().as_second() as f64),
        release_timestamp: None,
        reboot_required: None,
        installed_timestamp: None,
        product_identifier: None,
    }
}

#[tokio::test]
async fn pending_query_joins_current_feed_and_maps_manual_to_pending() {
    let server = MockServer::start().await;

    // Two online devices in org Alpha; device 10 needs a reboot.
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {
                "id": 10, "systemName": "web-01", "organizationId": 1,
                "offline": false, "os": { "name": "Windows Server 2022", "needsReboot": true }
            },
            {
                "id": 20, "systemName": "web-02", "organizationId": 1,
                "offline": false, "os": { "name": "Windows Server 2019", "needsReboot": false }
            }
        ])))
        .mount(&server)
        .await;

    // Current OS-patch feed: one MANUAL (pending) Critical aged past SLA, one
    // APPROVED Low. With statuses=[Pending] only the MANUAL one becomes a row.
    let aged = fixed_now().as_second() - 60 * 86_400; // 60 days old
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KB1", "status": "MANUAL",
                  "severity": "CRITICAL", "timestamp": aged },
                { "deviceId": 20, "kbNumber": "KB2", "status": "APPROVED",
                  "severity": "LOW", "timestamp": aged }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Pending]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    // Only the MANUAL patch survives the Pending filter, displayed as PENDING.
    assert_eq!(result.rows.len(), 1);
    let row = &result.rows[0];
    assert_eq!(row.kb.as_deref(), Some("KB1"));
    assert_eq!(&*row.status, "PENDING");
    assert_eq!(&*row.organization, "Alpha");
    assert_eq!(row.severity, "Critical");
    assert!(row.needs_reboot);

    // Both devices counted; only device 10 lands in the reboot subset.
    assert_eq!(result.devices_total, 2);
    let summary = QuerySummary::from_result(&result, FIRST_PAGE_ROWS);
    assert_eq!(summary.reboot_devices.len(), 1);
    assert_eq!(summary.reboot_devices[0].device_id, 10);

    // Compliance: both online, both carry a pending/approved patch → 0% compliant.
    // The MANUAL Critical (aged) lands in urgent_pending AND urgent_past_sla; the
    // APPROVED Low is below the Important rank so neither counts it.
    assert_eq!(result.compliance.len(), 1);
    let alpha = &result.compliance[0];
    assert_eq!(&*alpha.organization, "Alpha");
    assert_eq!(alpha.devices_total, 2);
    assert_eq!(alpha.devices_fully_patched, 0);
    assert_eq!(alpha.fully_patched_pct, 0.0);
    assert_eq!(alpha.urgent_pending, 1);
    assert_eq!(alpha.urgent_past_sla, 1);
}

/// The snapshot a query is handed stamps its OS rows before any rollup reads them,
/// and its status rides on the result, so the marks and the sentence about them
/// come from one copy of the data.
#[tokio::test]
async fn a_query_stamps_its_rows_from_the_exploit_snapshot_it_was_given() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false,
              "os": { "name": "Windows Server 2022" } }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KB5040434", "status": "MANUAL",
                  "severity": "CRITICAL", "timestamp": fixed_now().as_second() },
                { "deviceId": 10, "kbNumber": "KB1", "status": "MANUAL",
                  "severity": "CRITICAL", "timestamp": fixed_now().as_second() }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot {
            index: Some(Arc::new(crate::exploits::sample_index())),
            status: crate::exploits::sample_status(),
        },
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Pending]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    let by_kb = |kb: &str| {
        result
            .rows
            .iter()
            .find(|r| r.kb.as_deref() == Some(kb))
            .expect(kb)
    };
    assert_eq!(by_kb("KB5040434").cve_count, Some(2));
    assert_eq!(
        by_kb("KB5040434").exploited_cves.as_deref(),
        Some("CVE-2026-21002")
    );
    assert_eq!(by_kb("KB1").cve_count, None, "not in the data");
    assert_eq!(result.exploit_data.state, "ready");
    assert_eq!(
        QuerySummary::from_result(&result, FIRST_PAGE_ROWS)
            .exploit_data
            .sentence,
        result.exploit_data.sentence
    );

    // "Known exploited only" keeps the stamped exploited row and nothing else.
    let mut exploited_only = args(PatchType::Os, vec![PatchStatus::Pending]);
    exploited_only.filter.exploited_only = true;
    let narrowed = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot {
            index: Some(Arc::new(crate::exploits::sample_index())),
            status: crate::exploits::sample_status(),
        },
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        exploited_only,
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;
    let kbs: Vec<_> = narrowed.rows.iter().map(|r| r.kb.as_deref()).collect();
    assert_eq!(kbs, [Some("KB5040434")]);
}

#[tokio::test]
async fn installed_query_routes_to_history_endpoint_not_current_feed() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;

    // The current feed is still fetched (include_os) but must contribute no rows
    // for an install-only status — this MANUAL record has to be ignored.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBCURRENT", "status": "MANUAL",
                  "severity": "CRITICAL" }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    // The install-history endpoint returns one INSTALLED and one FAILED record;
    // statuses=[Installed] keeps only the INSTALLED one.
    let installed = fixed_now().as_second() - 5 * 86_400;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBOK", "status": "INSTALLED",
                  "installedAt": installed, "timestamp": installed - 3 * 86_400 },
                { "deviceId": 10, "kbNumber": "KBBAD", "status": "FAILED" }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Installed]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    // Exactly the install-history INSTALLED record — the current MANUAL row and
    // the FAILED install are both excluded.
    assert_eq!(result.rows.len(), 1);
    let row = &result.rows[0];
    assert_eq!(row.kb.as_deref(), Some("KBOK"));
    assert_eq!(&*row.status, "INSTALLED");
    assert!(row.installed_ts.is_some());

    // No FAILED status was requested, so the failure rollup is empty.
    assert!(result.failures.is_empty());

    // The installed record carries both times, three days apart.
    let tti = &result.time_to_install;
    assert!(tti.installs_queried);
    assert_eq!(
        tti.overall.as_ref().map(|o| (o.samples, o.median_days)),
        Some((1, 3.0))
    );
    // The current feed still drives the device lists: the undated MANUAL record
    // can't be proven inside its SLA.
    assert_eq!(result.worst_devices.devices.len(), 1);
    assert_eq!(result.worst_devices.devices[0].past_sla, 1);
    // Stamped with what the numbers were computed under.
    assert_eq!(result.instance, "https://app.ninjarmm.com");
    assert_eq!(result.sla_policy, SlaPolicy::default());
}

/// The current feed's own endpoint titles promise "Pending, Failed and Rejected"
/// records and `status` has no enum, so a FAILED or untyped record can arrive
/// there. Both must count against compliance **and** be visible as rows — the
/// old allow list scored the device compliant and showed nothing.
#[tokio::test]
async fn failed_and_untyped_current_records_count_as_pending_and_show_as_rows() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBFAILED", "status": "FAILED",
                  "severity": "CRITICAL" },
                { "deviceId": 10, "kbNumber": "KBUNTYPED", "severity": "CRITICAL" },
                { "deviceId": 10, "kbNumber": "KBREJECTED", "status": "REJECTED",
                  "severity": "CRITICAL" }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(
            PatchType::Os,
            vec![PatchStatus::Pending, PatchStatus::Failed],
        ),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    let mut statuses: Vec<(Option<&str>, &str)> = result
        .rows
        .iter()
        .map(|r| (r.kb.as_deref(), &*r.status))
        .collect();
    statuses.sort();
    assert_eq!(
        statuses,
        vec![(Some("KBFAILED"), "FAILED"), (Some("KBUNTYPED"), "PENDING")],
        "the FAILED record shows under Failed, the untyped one under Pending, \
         and the REJECTED one under neither"
    );

    let org = &result.compliance[0];
    assert_eq!(org.devices_total, 1);
    assert_eq!(
        org.devices_fully_patched, 0,
        "two pending CRITICAL patches make the device non-compliant"
    );
    assert_eq!(
        org.urgent_pending, 2,
        "REJECTED is the only status excluded"
    );
    assert_eq!(result.devices[0].pending_count, 2);
}

/// The exports print "Install history since <date>" on the strength of the
/// `installedAfter` parameter, whose format the spec never states. The window is
/// therefore re-applied client-side: a record the server returns from outside it
/// is dropped, and an undated one is kept because the window cannot prove it out.
#[tokio::test]
async fn install_records_outside_the_lookback_window_are_dropped_client_side() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let now = fixed_now().as_second();
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBRECENT", "status": "FAILED",
                  "installedAt": now - 5 * 86_400 },
                { "deviceId": 10, "kbNumber": "KBSTALE", "status": "FAILED",
                  "installedAt": now - 45 * 86_400 },
                { "deviceId": 10, "kbNumber": "KBUNDATED", "status": "FAILED" }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Failed]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    let mut kbs: Vec<&str> = result.rows.iter().filter_map(|r| r.kb.as_deref()).collect();
    kbs.sort();
    assert_eq!(
        kbs,
        vec!["KBRECENT", "KBUNDATED"],
        "a 45-day-old record is outside the 30-day window whatever the server sent"
    );
}

/// Reviewing one patch window: both bounds reach the history endpoint as
/// `installedAfter`/`installedBefore`, and both are re-applied client-side, since
/// the spec types them only as `string` and the response cannot show they were
/// honored. The mock deliberately ignores the bounds and returns records on
/// either side of the range.
#[tokio::test]
async fn a_custom_install_range_is_pushed_down_and_reapplied_client_side() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [], "cursor": ""
        })))
        .mount(&server)
        .await;

    let now = fixed_now().as_second();
    let after = now - 60 * 86_400;
    let before = now - 30 * 86_400;
    // Mounted with both query params required, so a request that dropped either
    // bound finds no mock and the query fails.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .and(query_param("installedAfter", after.to_string()))
        .and(query_param("installedBefore", before.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBTOOOLD", "status": "INSTALLED",
                  "installedAt": after - 86_400 },
                { "deviceId": 10, "kbNumber": "KBFIRSTDAY", "status": "INSTALLED",
                  "installedAt": after },
                { "deviceId": 10, "kbNumber": "KBINSIDE", "status": "INSTALLED",
                  "installedAt": after + 10 * 86_400 },
                { "deviceId": 10, "kbNumber": "KBLASTSECOND", "status": "INSTALLED",
                  "installedAt": before },
                { "deviceId": 10, "kbNumber": "KBTOONEW", "status": "INSTALLED",
                  "installedAt": now - 86_400 },
                { "deviceId": 10, "kbNumber": "KBUNDATED", "status": "INSTALLED" }
            ],
            "cursor": ""
        })))
        .expect(1)
        .mount(&server)
        .await;

    let mut ranged = args(PatchType::Os, vec![PatchStatus::Installed]);
    ranged.filter.installed_after = Some(after);
    ranged.filter.installed_before = Some(before);
    // Ignored: the absolute range replaces the relative lookback.
    ranged.install_after_days = Some(7);

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        ranged,
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    let mut kbs: Vec<&str> = result.rows.iter().filter_map(|r| r.kb.as_deref()).collect();
    kbs.sort();
    assert_eq!(
        kbs,
        vec!["KBFIRSTDAY", "KBINSIDE", "KBLASTSECOND", "KBUNDATED"],
        "both bounds are inclusive; records outside them are dropped whatever the \
         server sent, and an undated one is kept as with the relative window"
    );

    let facets: Vec<(&str, &str)> = result
        .scope
        .patch_facets
        .iter()
        .map(|(l, v)| (*l, v.as_str()))
        .collect();
    assert!(
        facets.contains(&("Install history since", "2023-09-15 22:13 UTC")),
        "{facets:?}"
    );
    assert!(
        facets.contains(&("Install history until", "2023-10-15 22:13 UTC")),
        "{facets:?}"
    );
}

#[tokio::test]
async fn failed_query_populates_the_failure_rollup_grouped_by_patch() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false },
            { "id": 20, "systemName": "web-02", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;

    // Current feed contributes nothing for a FAILED-only query.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [], "cursor": ""
        })))
        .mount(&server)
        .await;

    // The same KB fails on two devices; a different KB fails on one.
    let failed_at = fixed_now().as_second() - 2 * 86_400;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBFAIL", "status": "FAILED",
                  "severity": "CRITICAL", "installedAt": failed_at },
                { "deviceId": 20, "kbNumber": "KBFAIL", "status": "FAILED",
                  "severity": "CRITICAL", "installedAt": failed_at },
                { "deviceId": 10, "kbNumber": "KBOTHER", "status": "FAILED",
                  "severity": "IMPORTANT", "installedAt": failed_at }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Failed]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    assert_eq!(result.failures.len(), 2, "one group per failing patch");
    let top = &result.failures[0];
    assert_eq!(top.kb.as_deref(), Some("KBFAIL"));
    assert_eq!(top.affected_devices, 2, "KBFAIL failed on two devices");
}

/// The per-device rollup behind the workbook's Devices sheet and the drill-down,
/// end to end: bands and SLA aging from the unnarrowed current feed, failed
/// installs only when Failed was queried (unknown otherwise, not zero), the
/// vendor's `lastContact`, the rollup verdict for an offline device, and the
/// (organization, name, id) order.
#[tokio::test]
async fn devices_carry_their_own_health_in_a_stable_order() {
    let server = MockServer::start().await;
    let old = fixed_now().as_second() - 90 * 86_400;
    let contact = fixed_now().as_second() - 3_600;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 30, "systemName": "zeta", "organizationId": 1, "offline": false,
              "nodeClass": "WINDOWS_SERVER", "lastContact": contact as f64 + 0.25 },
            { "id": 10, "systemName": "Alpha", "organizationId": 1, "offline": true,
              "nodeClass": "WINDOWS_SERVER" },
            { "id": 20, "systemName": "beta", "organizationId": 1, "offline": false,
              "nodeClass": "WINDOWS_SERVER" }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 30, "kbNumber": "KB1", "status": "MANUAL",
                  "severity": "CRITICAL", "timestamp": old },
                { "deviceId": 30, "kbNumber": "KB2", "status": "APPROVED",
                  "severity": "LOW", "timestamp": old },
                { "deviceId": 30, "kbNumber": "KB3", "status": "REJECTED",
                  "severity": "CRITICAL", "timestamp": old },
                { "deviceId": 20, "kbNumber": "KB1", "status": "MANUAL",
                  "severity": "IMPORTANT", "timestamp": fixed_now().as_second() }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 30, "kbNumber": "KB9", "status": "FAILED",
                  "severity": "CRITICAL", "installedAt": fixed_now().as_second() - 86_400 },
                { "deviceId": 30, "kbNumber": "KB8", "status": "INSTALLED",
                  "severity": "CRITICAL", "installedAt": fixed_now().as_second() - 86_400 }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let run = |statuses: Vec<PatchStatus>| {
        let server = &server;
        async move {
            run_query(
                &client(server),
                async { Ok::<_, anyhow::Error>(lookups()) },
                fleet_devices_via(&client(server)),
                fleet_current_via(&client(server)),
                no_ledger(),
                ExploitSnapshot::default(),
                30,
                SlaPolicy::default(),
                "https://app.ninjarmm.com".into(),
                args(PatchType::Os, statuses),
                fixed_now(),
                None,
                &progress,
            )
            .await
            .expect("query")
            .result
        }
    };

    let result = run(vec![PatchStatus::Pending, PatchStatus::Failed]).await;
    let names: Vec<&str> = result
        .devices
        .iter()
        .map(|d| d.device_name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Alpha", "beta", "zeta"],
        "case-insensitive name order"
    );

    let zeta = &result.devices[2];
    assert_eq!(zeta.pending_by_severity.critical, 1);
    assert_eq!(zeta.pending_by_severity.low, 1);
    assert_eq!(
        zeta.pending_by_severity.total(),
        zeta.pending_count,
        "the bands sum to the pending count (REJECTED is in neither)"
    );
    assert_eq!(
        zeta.urgent_past_sla, 1,
        "the 90-day-old CRITICAL, not the LOW"
    );
    assert_eq!(zeta.failed_installs, Some(1), "FAILED only, not INSTALLED");
    assert_eq!(zeta.last_contact_ts, Some(contact));
    assert_eq!(zeta.rollup_scope, crate::rows::RollupScope::Included);

    let beta = &result.devices[1];
    assert_eq!(beta.pending_by_severity.important, 1);
    assert_eq!(beta.urgent_past_sla, 0, "first seen today is within SLA");
    assert_eq!(beta.failed_installs, Some(0), "queried, and none failed");

    let alpha = &result.devices[0];
    assert_eq!(alpha.rollup_scope, crate::rows::RollupScope::Offline);
    assert_eq!(alpha.last_contact, None, "absent on the record, blank here");

    // Without the Failed status the history was never asked about failures.
    let pending_only = run(vec![PatchStatus::Pending]).await;
    assert!(
        pending_only
            .devices
            .iter()
            .all(|d| d.failed_installs.is_none()),
        "unknown, not zero"
    );

    // The drill-down reads the same summary and the device's own rows.
    let detail = crate::rows::device_detail(&result, 30, 1).expect("in scope");
    assert_eq!(detail.device.as_ref().map(|d| d.device_id), Some(30));
    assert_eq!(
        detail.rows_total, 2,
        "the Patches rows: KB1 pending and KB9 failed (APPROVED was not selected)"
    );
    assert_eq!(
        detail.rows.len(),
        1,
        "capped at the limit, total still stated"
    );
    assert!(crate::rows::device_detail(&result, 999, 10).is_none());
}

/// The provenance block must describe what the query *did*, so it is built from
/// the `QueryPlan` the fetch ran under rather than echoed from the request. This
/// runs the whole path to prove the wiring, not just `build_query_scope`: the
/// install lookback in particular is a plan-derived value the request never
/// carries, and it must appear only when the status selection actually reached
/// the history endpoints.
#[tokio::test]
async fn a_query_records_the_facets_it_ran_under() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [], "cursor": ""
        })))
        .mount(&server)
        .await;

    let mut scoped = args(PatchType::Os, vec![PatchStatus::Pending]);
    scoped.filter.organization_ids = vec![1];
    scoped.filter.severities = vec!["CRITICAL".into()];

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        scoped,
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    // Both tiers, flattened: the tiering itself is pinned in `rows.rs`.
    let facets: Vec<(&str, &str)> = result
        .scope
        .facets
        .iter()
        .chain(&result.scope.patch_facets)
        .map(|(l, v)| (*l, v.as_str()))
        .collect();
    // Resolved through the same lookups the rows are labelled with, so the block
    // and the table name the organization identically.
    assert!(facets.contains(&("Organizations", "Alpha")), "{facets:?}");
    assert!(
        facets.contains(&("Patch type", "OS patches only")),
        "{facets:?}"
    );
    assert!(facets.contains(&("Status", "Pending")), "{facets:?}");
    assert!(facets.contains(&("Severity", "CRITICAL")), "{facets:?}");
    assert!(
        !facets.iter().any(|(l, _)| *l == "Install history since"),
        "a Pending-only query never fetched install history: {facets:?}"
    );
    assert!(
        !facets.iter().any(|(l, _)| *l == "Scope"),
        "the whole-fleet sentence must not appear on a narrowed query: {facets:?}"
    );
}

#[tokio::test]
async fn failed_only_query_pushes_status_filter_to_the_install_endpoint() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;

    // The current feed is still fetched (it drives compliance) but contributes
    // no rows for a FAILED-only query.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [], "cursor": ""
        })))
        .mount(&server)
        .await;

    // This install mock matches ONLY when status=FAILED is present. If the
    // server-side pushdown regressed (no status param sent), nothing would match
    // the install request and run_query would error on the 404 instead of
    // returning the FAILED row — so the assertion below is the pushdown proof.
    let failed_at = fixed_now().as_second() - 2 * 86_400;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .and(query_param("status", "FAILED"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBFAIL", "status": "FAILED",
                  "severity": "CRITICAL", "installedAt": failed_at }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Failed]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("a FAILED-only query must send status=FAILED to the install endpoint")
    .result;

    assert_eq!(result.rows.len(), 1);
    assert_eq!(&*result.rows[0].status, "FAILED");
    assert_eq!(result.failures.len(), 1);
}

/// The install-history pulls are cut by the same location plan as the third-party
/// feed. A plan in hand costs one sizing request, which carries the pull's own
/// status and window (so it sizes what will be paged); this one-record history is
/// far too short to slice and is then paged whole.
#[tokio::test]
async fn an_install_history_pull_is_sized_against_the_slice_plan() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [], "cursor": ""
        })))
        .mount(&server)
        .await;
    let failed_at = fixed_now().as_second() - 2 * 86_400;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .and(query_param("status", "FAILED"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBFAIL", "status": "FAILED",
                  "severity": "CRITICAL", "installedAt": failed_at }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Failed]),
        fixed_now(),
        SlicePlan::from_locations([1, 2]),
        &progress,
    )
    .await
    .expect("the query completes")
    .result;
    assert_eq!(result.rows.len(), 1);

    let installs: Vec<(String, bool)> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == "/api/v2/queries/os-patch-installs")
        .map(|r| {
            let param = |key: &str| {
                r.url
                    .query_pairs()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.into_owned())
            };
            (
                param("pageSize").unwrap_or_default(),
                param("installedAfter").is_some(),
            )
        })
        .collect();
    assert_eq!(
        installs,
        [("1".to_string(), true), ("5000".to_string(), true)],
        "sized once under the pull's own window, then paged whole"
    );
}

#[tokio::test]
async fn installed_and_failed_query_omits_the_server_side_status_filter() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "web-01", "organizationId": 1, "offline": false }
        ])))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [], "cursor": ""
        })))
        .mount(&server)
        .await;

    // Both INSTALLED and FAILED are requested, so neither can be dropped
    // server-side — the call must omit `status`, and this mock matches only then.
    let ts = fixed_now().as_second() - 86_400;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .and(query_param_is_missing("status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KBOK", "status": "INSTALLED", "installedAt": ts },
                { "deviceId": 10, "kbNumber": "KBBAD", "status": "FAILED", "installedAt": ts }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(
            PatchType::Os,
            vec![PatchStatus::Installed, PatchStatus::Failed],
        ),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("an INSTALLED+FAILED query must omit the server-side status filter")
    .result;

    // Both records survive: one INSTALLED, one FAILED.
    assert_eq!(result.rows.len(), 2);
    assert!(result.rows.iter().any(|r| &*r.status == "INSTALLED"));
    assert!(result.rows.iter().any(|r| &*r.status == "FAILED"));
}

#[tokio::test]
async fn org_scope_filters_cached_fleet_client_side_without_a_df() {
    // The whole-fleet devices + current patches are supplied directly (as the
    // caches would hand them over), spanning two orgs. An org=1 scope must narrow
    // them client-side — no `df`, no API call (no install status is requested, so
    // the api client is never touched) — leaving only Alpha's device and patch in
    // the rows AND the compliance rollup.
    let devices = Arc::new(vec![dev(10, 1), dev(20, 2)]);
    let os_current = Arc::new(vec![
        cur(10, "KB1", "MANUAL", "CRITICAL"), // org 1 (Alpha) — in scope
        cur(20, "KB2", "MANUAL", "CRITICAL"), // org 2 (Beta) — out of scope
    ]);
    let lookups = Arc::new(LookupSet {
        orgs: vec![
            Organization {
                id: 1,
                name: "Alpha".into(),
            },
            Organization {
                id: 2,
                name: "Beta".into(),
            },
        ],
        locations: vec![],
        roles: vec![],
        device_groups: vec![],
        locations_error: None,
        device_groups_error: None,
    });

    let mut a = args(PatchType::Os, vec![PatchStatus::Pending]);
    a.filter.organization_ids = vec![1];

    let http = reqwest::Client::new();
    let api = NinjaApiClient::new(
        http.clone(),
        AuthState::seeded(http, "http://127.0.0.1:0".into(), "t"),
    );
    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &api,
        async { Ok::<_, anyhow::Error>(lookups) },
        async { Ok::<_, anyhow::Error>((devices, fixed_now())) },
        async {
            Ok::<_, anyhow::Error>(CurrentPatches {
                os: os_current,
                sw: Arc::new(Vec::new()),
                fetched_at: fixed_now(),
                os_fetched_at: Some(fixed_now()),
                sw_fetched_at: Some(fixed_now()),
                os_scoped: false,
                sw_scoped: false,
            })
        },
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        a,
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    assert_eq!(
        result.devices_total, 1,
        "only the in-scope org's device counts"
    );
    assert_eq!(result.rows.len(), 1, "only Alpha's patch becomes a row");
    assert_eq!(result.rows[0].kb.as_deref(), Some("KB1"));
    assert_eq!(&*result.rows[0].organization, "Alpha");
    assert_eq!(
        result.compliance.len(),
        1,
        "only Alpha in the compliance roll"
    );
    assert_eq!(&*result.compliance[0].organization, "Alpha");
    assert_eq!(result.compliance[0].urgent_pending, 1);
}
/// A device-group scope reads each selected group's members at query time and
/// narrows the cached fleet to them; a group whose members cannot be read fails
/// the query, named, rather than widening it to every device.
#[tokio::test]
async fn a_device_group_scope_narrows_to_its_members_and_fails_closed() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/group/7/device-ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([10, 99])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/group/9/device-ids"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let api = client(&server);
    let lookups = || {
        Arc::new(LookupSet {
            orgs: vec![Organization {
                id: 1,
                name: "Alpha".into(),
            }],
            locations: vec![],
            roles: vec![],
            device_groups: vec![
                crate::model::DeviceGroup {
                    id: 7,
                    name: "Ring 1".into(),
                },
                crate::model::DeviceGroup {
                    id: 9,
                    name: "Ring 2".into(),
                },
            ],
            locations_error: None,
            device_groups_error: None,
        })
    };
    let run = |groups: Vec<i64>| {
        let mut a = args(PatchType::Os, vec![PatchStatus::Pending]);
        a.filter.device_group_ids = groups;
        let (api, lookups) = (&api, lookups());
        async move {
            run_query(
                api,
                async { Ok::<_, anyhow::Error>(lookups) },
                async {
                    Ok::<_, anyhow::Error>((Arc::new(vec![dev(10, 1), dev(20, 1)]), fixed_now()))
                },
                async {
                    Ok::<_, anyhow::Error>(CurrentPatches {
                        os: Arc::new(vec![
                            cur(10, "KB1", "MANUAL", "CRITICAL"),
                            cur(20, "KB2", "MANUAL", "CRITICAL"),
                        ]),
                        sw: Arc::new(Vec::new()),
                        fetched_at: fixed_now(),
                        os_fetched_at: Some(fixed_now()),
                        sw_fetched_at: Some(fixed_now()),
                        os_scoped: false,
                        sw_scoped: false,
                    })
                },
                no_ledger(),
                ExploitSnapshot::default(),
                30,
                SlaPolicy::default(),
                "https://app.ninjarmm.com".into(),
                a,
                fixed_now(),
                None,
                &|_: &'static str, _: usize, _: Option<usize>| {},
            )
            .await
        }
    };

    let result = run(vec![7]).await.expect("query").result;
    assert_eq!(
        result.devices_total, 1,
        "only the group's member is in scope"
    );
    let kbs: Vec<_> = result.rows.iter().map(|r| r.kb.as_deref()).collect();
    assert_eq!(kbs, [Some("KB1")]);

    let err = match run(vec![7, 9]).await {
        Ok(_) => panic!("an unreadable group must fail the query"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        err.contains("couldn't read the members of device group \"Ring 2\""),
        "{err}"
    );
}

/// A pending OS query over devices 10, 20 and 30 (org 1, one critical patch each),
/// scoped to `groups`, with `known` as the cached `/groups` listing.
async fn group_scoped_query(
    api: &NinjaApiClient,
    groups: Vec<i64>,
    known: Vec<crate::model::DeviceGroup>,
) -> anyhow::Result<QueryRun> {
    let mut a = args(PatchType::Os, vec![PatchStatus::Pending]);
    a.filter.device_group_ids = groups;
    let lookups = Arc::new(LookupSet {
        orgs: vec![Organization {
            id: 1,
            name: "Alpha".into(),
        }],
        locations: vec![],
        roles: vec![],
        device_groups: known,
        locations_error: None,
        device_groups_error: None,
    });
    run_query(
        api,
        async { Ok::<_, anyhow::Error>(lookups) },
        async {
            Ok::<_, anyhow::Error>((
                Arc::new(vec![dev(10, 1), dev(20, 1), dev(30, 1)]),
                fixed_now(),
            ))
        },
        async {
            Ok::<_, anyhow::Error>(CurrentPatches {
                os: Arc::new(vec![
                    cur(10, "KB1", "MANUAL", "CRITICAL"),
                    cur(20, "KB2", "MANUAL", "CRITICAL"),
                    cur(30, "KB3", "MANUAL", "CRITICAL"),
                ]),
                sw: Arc::new(Vec::new()),
                fetched_at: fixed_now(),
                os_fetched_at: Some(fixed_now()),
                sw_fetched_at: Some(fixed_now()),
                os_scoped: false,
                sw_scoped: false,
            })
        },
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        a,
        fixed_now(),
        None,
        &|_: &'static str, _: usize, _: Option<usize>| {},
    )
    .await
}

/// "Patch data as of" took only the patch families' time, while Needs Reboot and the
/// offline exclusion come from an inventory cached for up to fifteen minutes that a
/// forced refresh does not touch. The label is now the oldest input's time.
#[tokio::test]
async fn data_fetched_at_is_no_newer_than_the_device_inventory() {
    let server = MockServer::start().await;
    let api = client(&server);
    let inventory_at = fixed_now() - jiff::SignedDuration::from_mins(14);
    let lookups = Arc::new(LookupSet {
        orgs: vec![Organization {
            id: 1,
            name: "Alpha".into(),
        }],
        locations: vec![],
        roles: vec![],
        device_groups: vec![],
        locations_error: None,
        device_groups_error: None,
    });
    let result = run_query(
        &api,
        async { Ok::<_, anyhow::Error>(lookups) },
        async { Ok::<_, anyhow::Error>((Arc::new(vec![dev(10, 1)]), inventory_at)) },
        async {
            Ok::<_, anyhow::Error>(CurrentPatches {
                os: Arc::new(vec![cur(10, "KB1", "MANUAL", "CRITICAL")]),
                sw: Arc::new(Vec::new()),
                fetched_at: fixed_now(),
                os_fetched_at: Some(fixed_now()),
                sw_fetched_at: None,
                os_scoped: false,
                sw_scoped: false,
            })
        },
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Pending]),
        fixed_now(),
        None,
        &|_: &'static str, _: usize, _: Option<usize>| {},
    )
    .await
    .expect("query")
    .result;
    assert_eq!(
        result.data_fetched_at,
        inventory_at.strftime("%Y-%m-%d %H:%M:%S UTC").to_string()
    );
}

fn group(id: i64, name: &str) -> crate::model::DeviceGroup {
    crate::model::DeviceGroup {
        id,
        name: name.into(),
    }
}

/// A preset or view link can carry a group deleted since it was saved. Checked
/// against the `/groups` listing, it fails the query naming the id, without a
/// request that could only 404. An empty listing (the lookup failed and fell back)
/// checks nothing: the read goes out and decides.
#[tokio::test]
async fn a_group_missing_from_the_listing_fails_before_any_read() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/group/42/device-ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([10])))
        .expect(0)
        .named("the unknown group's members")
        .mount(&server)
        .await;
    let api = client(&server);
    let err = match group_scoped_query(&api, vec![42], vec![group(7, "Ring 1")]).await {
        Ok(_) => panic!("a deleted group must fail the query"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("device group #42 no longer exists"), "{err}");
    server.verify().await;

    let unlisted = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/group/42/device-ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([10])))
        .expect(1)
        .mount(&unlisted)
        .await;
    let result = group_scoped_query(&client(&unlisted), vec![42], vec![])
        .await
        .expect("an unlisted id is read when the listing is empty")
        .result;
    assert_eq!(result.devices_total, 1);
}

/// A selection past the cap is refused before any request, never truncated —
/// dropping groups would quietly narrow the scope.
#[tokio::test]
async fn an_over_cap_group_selection_is_refused_before_any_read() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            r"^/api/v2/group/\d+/device-ids$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([10])))
        .expect(0)
        .named("any group's members")
        .mount(&server)
        .await;
    let ids: Vec<i64> = (1..=MAX_GROUPS_PER_QUERY as i64 + 1).collect();
    let known = ids.iter().map(|&id| group(id, "g")).collect();
    let err = match group_scoped_query(&client(&server), ids, known).await {
        Ok(_) => panic!("an over-cap selection must be refused"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        err.contains(&format!("at most {MAX_GROUPS_PER_QUERY} device groups")),
        "{err}"
    );
    server.verify().await;

    // At the cap is still a query.
    let ok = MockServer::start().await;
    Mock::given(method("GET"))
        .and(wiremock::matchers::path_regex(
            r"^/api/v2/group/\d+/device-ids$",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([10])))
        .expect(MAX_GROUPS_PER_QUERY as u64)
        .mount(&ok)
        .await;
    let ids: Vec<i64> = (1..=MAX_GROUPS_PER_QUERY as i64).collect();
    let known = ids.iter().map(|&id| group(id, "g")).collect();
    group_scoped_query(&client(&ok), ids, known)
        .await
        .expect("a selection at the cap runs");
}

/// Several groups are each read once, in whatever order the reads land, and a
/// device in any of them is in scope.
#[tokio::test]
async fn several_groups_are_each_read_and_their_members_unioned() {
    let server = MockServer::start().await;
    for (id, members) in [(7, json!([10])), (8, json!([20, 10]))] {
        Mock::given(method("GET"))
            .and(path(format!("/api/v2/group/{id}/device-ids")))
            .respond_with(ResponseTemplate::new(200).set_body_json(members))
            .expect(1)
            .mount(&server)
            .await;
    }
    let result = group_scoped_query(
        &client(&server),
        vec![7, 8],
        vec![group(7, "Ring 1"), group(8, "Ring 2")],
    )
    .await
    .expect("query")
    .result;
    assert_eq!(result.devices_total, 2, "devices 10 and 20, not 30");
    let mut kbs: Vec<_> = result.rows.iter().map(|r| r.kb.as_deref()).collect();
    kbs.sort();
    assert_eq!(kbs, [Some("KB1"), Some("KB2")]);
}

/// Once the device inventory has failed the query is lost, so the per-query legs —
/// the install-history pull and the group reads, which fill no cache — stop rather
/// than run on and hold the error back. The error is still the inventory's.
#[tokio::test]
async fn a_failed_fleet_leg_abandons_the_install_history_pull() {
    let server = MockServer::start().await;
    let slow = std::time::Duration::from_secs(5);
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "results": [], "cursor": "" }))
                .set_delay(slow),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/group/7/device-ids"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([10]))
                .set_delay(slow),
        )
        .mount(&server)
        .await;
    let api = client(&server);
    let mut a = args(PatchType::Os, vec![PatchStatus::Installed]);
    a.filter.device_group_ids = vec![7];
    let lookups = Arc::new(LookupSet {
        orgs: vec![],
        locations: vec![],
        roles: vec![],
        device_groups: vec![group(7, "Ring 1")],
        locations_error: None,
        device_groups_error: None,
    });
    let query = run_query(
        &api,
        async { Ok::<_, anyhow::Error>(lookups) },
        async {
            Err::<(Arc<Vec<Device>>, Timestamp), _>(anyhow::anyhow!("device inventory unavailable"))
        },
        async {
            Ok::<_, anyhow::Error>(CurrentPatches {
                os: Arc::new(Vec::new()),
                sw: Arc::new(Vec::new()),
                fetched_at: fixed_now(),
                os_fetched_at: Some(fixed_now()),
                sw_fetched_at: Some(fixed_now()),
                os_scoped: false,
                sw_scoped: false,
            })
        },
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        a,
        fixed_now(),
        None,
        &|_: &'static str, _: usize, _: Option<usize>| {},
    );
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), query)
        .await
        .expect("the query must not wait out the install-history pull");
    let err = match outcome {
        Ok(_) => panic!("a failed inventory must fail the query"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("device inventory unavailable"), "{err}");
}

/// The lookups are a cache leg too: once they fail, the install-history pull stops
/// rather than hold the lookups' error back. Their failure also means the group
/// reads, which wait on them, never start.
#[tokio::test]
async fn a_failed_lookups_leg_abandons_the_install_history_pull() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patch-installs"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "results": [], "cursor": "" }))
                .set_delay(std::time::Duration::from_secs(5)),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/group/7/device-ids"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([10])))
        .expect(0)
        .named("the group read behind the failed lookups")
        .mount(&server)
        .await;
    let api = client(&server);
    let mut a = args(PatchType::Os, vec![PatchStatus::Installed]);
    a.filter.device_group_ids = vec![7];
    let query = run_query(
        &api,
        async { Err::<Lookups, _>(anyhow::anyhow!("lookups unavailable")) },
        async { Ok::<_, anyhow::Error>((Arc::new(vec![dev(10, 1)]), fixed_now())) },
        async {
            Ok::<_, anyhow::Error>(CurrentPatches {
                os: Arc::new(Vec::new()),
                sw: Arc::new(Vec::new()),
                fetched_at: fixed_now(),
                os_fetched_at: Some(fixed_now()),
                sw_fetched_at: Some(fixed_now()),
                os_scoped: false,
                sw_scoped: false,
            })
        },
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        a,
        fixed_now(),
        None,
        &|_: &'static str, _: usize, _: Option<usize>| {},
    );
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(1), query)
        .await
        .expect("the query must not wait out the install-history pull");
    let err = match outcome {
        Ok(_) => panic!("failed lookups must fail the query"),
        Err(e) => format!("{e:#}"),
    };
    assert!(err.contains("lookups unavailable"), "{err}");
    server.verify().await;
}

/// The member reads overlap: two groups that each answer in 300 ms take about
/// 300 ms together, where reading them in turn takes at least 600.
#[tokio::test]
async fn group_member_reads_overlap() {
    let server = MockServer::start().await;
    for (id, members) in [(7, json!([10])), (8, json!([20]))] {
        Mock::given(method("GET"))
            .and(path(format!("/api/v2/group/{id}/device-ids")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(members)
                    .set_delay(std::time::Duration::from_millis(400)),
            )
            .expect(1)
            .mount(&server)
            .await;
    }
    let started = std::time::Instant::now();
    let result = group_scoped_query(
        &client(&server),
        vec![7, 8],
        vec![group(7, "Ring 1"), group(8, "Ring 2")],
    )
    .await
    .expect("query")
    .result;
    let elapsed = started.elapsed();
    assert_eq!(result.devices_total, 2);
    // Two 400 ms reads in turn take at least 800 ms; overlapped they take about
    // 400 ms. The 700 ms line leaves a loaded CI runner 300 ms of slack.
    assert!(
        elapsed < std::time::Duration::from_millis(700),
        "the reads ran in turn: {elapsed:?}"
    );
}

/// NinjaOne stamps every record "now" — the case the ledger exists for. A record
/// this app first saw 60 days ago is aged from then: past its 30-day SLA, in the
/// 31–60 day bucket, its row's First Seen 60 days back, and counted as dated by the
/// app's record. A record the app has never seen keeps NinjaOne's time.
#[tokio::test]
async fn a_record_the_app_saw_first_is_aged_from_the_apps_record() {
    let devices = Arc::new(vec![dev(10, 1)]);
    let seen_before = cur(10, "KB1", "MANUAL", "CRITICAL");
    let os_current = Arc::new(vec![
        seen_before.clone(),
        cur(10, "KB2", "MANUAL", "CRITICAL"),
    ]);
    let lookups = Arc::new(LookupSet {
        orgs: vec![Organization {
            id: 1,
            name: "Alpha".into(),
        }],
        locations: vec![],
        roles: vec![],
        device_groups: vec![],
        locations_error: None,
        device_groups_error: None,
    });
    let sixty_days_ago = fixed_now() - crate::model::days(60);
    let ledger = TenantLedger::recorded("t", &[seen_before], sixty_days_ago);

    let http = reqwest::Client::new();
    let api = NinjaApiClient::new(
        http.clone(),
        AuthState::seeded(http, "http://127.0.0.1:0".into(), "t"),
    );
    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let run = run_query(
        &api,
        async { Ok::<_, anyhow::Error>(lookups) },
        async { Ok::<_, anyhow::Error>((devices, fixed_now())) },
        async {
            Ok::<_, anyhow::Error>(CurrentPatches {
                os: os_current,
                sw: Arc::new(Vec::new()),
                fetched_at: fixed_now(),
                os_fetched_at: Some(fixed_now()),
                sw_fetched_at: None,
                os_scoped: false,
                sw_scoped: false,
            })
        },
        async { Ok(Arc::new(ledger)) },
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::Os, vec![PatchStatus::Pending]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query");
    let result = run.result;

    let org = &result.compliance[0];
    assert_eq!(org.urgent_pending, 2);
    assert_eq!(
        org.urgent_past_sla, 1,
        "KB1, by the app's 60-day-old record"
    );
    assert_eq!(org.devices_within_sla, 0);
    assert_eq!(result.age_buckets[1].label, "31-60 days");
    assert_eq!(result.age_buckets[1].count, 1);
    assert_eq!(result.age_buckets[0].count, 1, "KB2 keeps NinjaOne's time");
    let kb1 = result
        .rows
        .iter()
        .find(|r| r.kb.as_deref() == Some("KB1"))
        .unwrap();
    assert_eq!(kb1.first_seen_ts, Some(sixty_days_ago.as_second()));
    assert_eq!(result.first_seen.pending_records, 2);
    assert_eq!(result.first_seen.from_app_record, 1);
    assert_eq!(result.first_seen.since_ts, Some(sixty_days_ago.as_second()));

    // The observation is the whole fetched family at its own fetch time, for the
    // ledger to merge once the result is stored; the unfetched family is absent.
    let FeedObservation {
        patches: feed, at, ..
    } = run.observation.os.expect("OS was fetched");
    assert_eq!(feed.len(), 2);
    assert_eq!(at, fixed_now());
    assert!(run.observation.sw.is_none());
}

/// An org-scoped query that read a whole-fleet copy hands the ledger that whole
/// feed, not its slice, and one that fetched only its scope says so — either way
/// the ledger can never prune another organization's records for being out of view.
#[tokio::test]
async fn a_scoped_query_observes_the_feed_it_read_and_says_which_it_was() {
    let devices = Arc::new(vec![dev(10, 1), dev(20, 2)]);
    let os_current = Arc::new(vec![
        cur(10, "KB1", "MANUAL", "CRITICAL"),
        cur(20, "KB2", "MANUAL", "CRITICAL"),
    ]);
    let lookups = Arc::new(LookupSet {
        orgs: vec![],
        locations: vec![],
        roles: vec![],
        device_groups: vec![],
        locations_error: None,
        device_groups_error: None,
    });
    let mut a = args(PatchType::Os, vec![PatchStatus::Pending]);
    a.filter.organization_ids = vec![1];
    let http = reqwest::Client::new();
    let api = NinjaApiClient::new(
        http.clone(),
        AuthState::seeded(http, "http://127.0.0.1:0".into(), "t"),
    );
    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    for os_scoped in [false, true] {
        let (lookups, devices, os_current) = (
            Arc::clone(&lookups),
            Arc::clone(&devices),
            Arc::clone(&os_current),
        );
        let run = run_query(
            &api,
            async { Ok::<_, anyhow::Error>(lookups) },
            async { Ok::<_, anyhow::Error>((devices, fixed_now())) },
            async {
                Ok::<_, anyhow::Error>(CurrentPatches {
                    os: os_current,
                    sw: Arc::new(Vec::new()),
                    fetched_at: fixed_now(),
                    os_fetched_at: Some(fixed_now()),
                    sw_fetched_at: None,
                    os_scoped,
                    sw_scoped: false,
                })
            },
            no_ledger(),
            ExploitSnapshot::default(),
            30,
            SlaPolicy::default(),
            "https://app.ninjarmm.com".into(),
            PatchQueryArgs {
                filter: a.filter.clone(),
                patch_type: a.patch_type,
                statuses: a.statuses.clone(),
                install_after_days: a.install_after_days,
            },
            fixed_now(),
            None,
            &progress,
        )
        .await
        .expect("query");
        assert_eq!(run.result.rows.len(), 1, "the result is scoped");
        let observed = run.observation.os.expect("fetched");
        assert_eq!(
            observed.patches.len(),
            2,
            "the observation is what was read"
        );
        assert_eq!(
            observed.scoped, os_scoped,
            "and the ledger is told whether that was the whole fleet"
        );
        assert_eq!(run.observation.devices.len(), 2);
    }
}

/// `status` is not required on an install record. Under the single-status
/// pushdown the server has already filtered, so labelling an untyped record
/// INSTALLED on a FAILED-only query meant the client-side FAILED backstop then
/// dropped it — the failure dashboard silently lost rows, and the wiremock
/// fixtures always set an explicit status so nothing caught it.
#[test]
fn an_untyped_install_record_takes_the_pushed_down_status() {
    let failed_only = QueryPlan::build(
        args(PatchType::All, vec![PatchStatus::Failed]),
        30,
        Timestamp::now(),
    )
    .expect("a valid plan");
    assert_eq!(
        failed_only.install_status,
        Some("FAILED"),
        "a single install status is pushed to the server"
    );

    let installed_only = QueryPlan::build(
        args(PatchType::All, vec![PatchStatus::Installed]),
        30,
        Timestamp::now(),
    )
    .expect("a valid plan");
    assert_eq!(installed_only.install_status, Some("INSTALLED"));

    // With both requested nothing is narrowed, so the label falls back and the
    // client-side set does the filtering.
    let both = QueryPlan::build(
        args(
            PatchType::All,
            vec![PatchStatus::Installed, PatchStatus::Failed],
        ),
        30,
        Timestamp::now(),
    )
    .expect("a valid plan");
    assert_eq!(both.install_status, None);
    assert_eq!(
        both.install_status.unwrap_or("INSTALLED"),
        "INSTALLED",
        "the fallback is what assemble_result applies"
    );
}

/// The paging surface had no test at all despite 700+ test lines in this file,
/// and `MAX_PAGE_LIMIT` is the only thing standing between a hand-built IPC
/// payload and a request for the whole fleet in one page.
#[test]
fn the_page_limit_is_capped() {
    // 0 is passed through, not rebased: an empty window returns no rows, which is
    // harmless and is exactly what the caller asked for. The cap is the point.
    assert_eq!(clamp_page(0), 0);
    assert_eq!(clamp_page(50), 50);
    assert_eq!(clamp_page(FIRST_PAGE_ROWS), FIRST_PAGE_ROWS);
    assert_eq!(clamp_page(MAX_PAGE_LIMIT), MAX_PAGE_LIMIT);
    assert_eq!(
        clamp_page(MAX_PAGE_LIMIT + 1),
        MAX_PAGE_LIMIT,
        "a caller cannot ask for more than the cap"
    );
    assert_eq!(clamp_page(usize::MAX), MAX_PAGE_LIMIT);
}

/// The software family, end to end: wire shape -> join -> rows -> rollups.
///
/// No test in this file had ever put a third-party record through `run_query` —
/// `fleet_current_via` hardcoded an empty software vector and every case asked for
/// `PatchType::Os` — so the `"SOFTWARE"` `PatchSource`, the `chain(&scoped_sw_current)`
/// that feeds compliance/severity/age, and every software-only binding were dead
/// code under test while the feed itself carried most of the fleet's patches.
#[tokio::test]
async fn a_software_record_becomes_a_row_and_reaches_the_fleet_rollups() {
    let server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {
                "id": 10, "systemName": "web-01", "organizationId": 1,
                "offline": false, "os": { "name": "Windows Server 2022", "needsReboot": false }
            },
            {
                "id": 20, "systemName": "web-02", "organizationId": 1,
                "offline": false, "os": { "name": "Windows Server 2019", "needsReboot": false }
            }
        ])))
        .mount(&server)
        .await;

    // One pending OS patch, on device 10 only.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                { "deviceId": 10, "kbNumber": "KB1", "status": "MANUAL",
                  "severity": "CRITICAL", "timestamp": fixed_now().as_second() }
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    // Two third-party records in the vendor's own shape, on device 20: one pending,
    // one approved. Only the pending one may become a row under statuses=[Pending].
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                crate::model::software_patch_json(
                    20,
                    "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d",
                    "Google Chrome 141.0.7390.55",
                    "CRITICAL",
                    "MANUAL",
                ),
                crate::model::software_patch_json(
                    20,
                    "1c9d6b2a-8e31-4f77-b0a5-6d3c9e1f4a08",
                    "7-Zip 24.09",
                    "RECOMMENDED",
                    "APPROVED",
                ),
            ],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let progress = |_: &'static str, _: usize, _: Option<usize>| {};
    let result = run_query(
        &client(&server),
        async { Ok::<_, anyhow::Error>(lookups()) },
        fleet_devices_via(&client(&server)),
        fleet_current_both_via(&client(&server)),
        no_ledger(),
        ExploitSnapshot::default(),
        30,
        SlaPolicy::default(),
        "https://app.ninjarmm.com".into(),
        args(PatchType::All, vec![PatchStatus::Pending]),
        fixed_now(),
        None,
        &progress,
    )
    .await
    .expect("query")
    .result;

    // One row per family; the APPROVED third-party record is filtered out.
    assert_eq!(result.rows.len(), 2, "both families must reach build_rows");
    let sw = result
        .rows
        .iter()
        .find(|r| r.patch_type == "SOFTWARE")
        .expect("a third-party row");
    // `title` -> name and `impact` -> severity are the only two aliases the software
    // schema needs, and no fixture exercised either of them before.
    assert_eq!(&*sw.name, "Google Chrome 141.0.7390.55");
    assert_eq!(sw.severity, "Critical");
    assert_eq!(&*sw.status, "PENDING");
    assert_eq!(sw.device_id, 20);
    // No KB, and no version or vendor field exists on the schema to fold into the
    // display name — the title stands alone.
    assert!(sw.kb.is_none());

    // Both families were asked for, so every surface says so rather than quietly
    // describing an OS-only fleet.
    assert!(result.patch_families.os && result.patch_families.software);

    // The rollups see the third-party record too: device 20's only pending patch is
    // the software one, so it must not be scored compliant.
    let alpha = &result.compliance[0];
    assert_eq!(alpha.devices_total, 2);
    assert_eq!(
        alpha.devices_fully_patched, 0,
        "a device whose only pending patch is third-party is not compliant"
    );
    assert_eq!(
        alpha.urgent_pending, 2,
        "the CRITICAL third-party patch counts toward the backlog beside the OS one"
    );

    // And the compact aggregates that ride on the summary.
    let summary = QuerySummary::from_result(&result, FIRST_PAGE_ROWS);
    assert_eq!(
        summary.severity_by_org[0].counts.critical, 2,
        "severity-by-org covers both families"
    );
    // Three, not two: the Status facet narrows only the detail rows, while the
    // rollups take the unnarrowed feed and `is_pending` is an exclude list, so the
    // APPROVED third-party record is counted here and shown as no row. That tiering
    // is deliberate — pinned here so a software fixture can never make it look like
    // a leak.
    assert_eq!(
        summary.age_buckets.iter().map(|b| b.count).sum::<usize>(),
        3,
        "the age histogram covers both families, over the unnarrowed feed"
    );
}
