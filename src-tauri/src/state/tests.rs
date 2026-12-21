use super::jobs::constant_time_eq;
use super::*;
use crate::actions::{ActionKind, JobState, MAX_JOBS};
use crate::rows::PatchFamilies;
use crate::rows::{QueryResult, page_rows};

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

#[test]
fn constant_time_eq_agrees_with_ordinary_equality() {
    for (a, b, want) in [
        (&b"abc"[..], &b"abc"[..], true),
        (&b"abc"[..], &b"abd"[..], false),
        (&b"abc"[..], &b"Abc"[..], false), // differs in the first byte
        (&b"abc"[..], &b"ab"[..], false),  // length mismatch
        (&b""[..], &b""[..], true),
    ] {
        assert_eq!(constant_time_eq(a, b), want, "{a:?} vs {b:?}");
    }
}

/// A result whose rows differ only in the field the sorts below key on, so the
/// order a test asserts can only have come from the sort.
fn result_with_devices(names: &[&str]) -> QueryResult {
    QueryResult {
        rows: names
            .iter()
            .enumerate()
            .map(|(i, n)| PatchRow {
                device_id: i as i64,
                device_name: (*n).into(),
                organization: "Alpha".into(),
                location: None,
                device_role: None,
                os_name: None,
                node_class: None,
                needs_reboot: false,
                reboot_expected: crate::model::RebootExpected::None,
                offline: false,
                patch_type: "OS",
                kb: None,
                name: format!("patch-{n}").into(),
                severity: "Critical",
                severity_rank: 7,
                status: "PENDING".into(),
                first_seen_ts: None,
                installed_ts: None,
                product_identifier: None,
                cve_count: None,
                exploited_cves: None,
            })
            .collect(),
        ..sample_result()
    }
}

fn device_sort(desc: bool) -> Option<RowSort> {
    Some(RowSort {
        key: crate::rows::RowSortKey::Device,
        desc,
    })
}

/// Paging a sorted view must be consistent across pages *and* must follow the
/// sort it was asked for, not the one it memoized last.
///
/// The memo is the whole point of `with_sorted_result` — before it, every page
/// request re-sorted the full row set — so the failure it could introduce is a
/// stale order surviving a sort change. Paging forward and then flipping the
/// direction is exactly the sequence an operator produces by clicking a column
/// header twice.
#[test]
fn a_memoized_sort_order_pages_consistently_and_is_rebuilt_when_the_sort_changes() {
    let state = AppState::seeded("http://example.test".into());
    state.store_last_result_if_current(
        state.begin_query(),
        result_with_devices(&["delta", "alpha", "charlie", "bravo"]),
    );

    let page = |sort, offset, limit| {
        state
            .with_sorted_result(sort, |rows, order| page_rows(rows, order, offset, limit))
            .expect("cache readable")
            .expect("a result is cached")
            .into_iter()
            .map(|r| r.device_name.to_string())
            .collect::<Vec<_>>()
    };

    // Two successive pages of one sort must partition the sorted set, not
    // re-sort independently.
    assert_eq!(page(device_sort(false), 0, 2), ["alpha", "bravo"]);
    assert_eq!(page(device_sort(false), 2, 2), ["charlie", "delta"]);

    // Flipping direction must not serve the memo built for the other one.
    assert_eq!(page(device_sort(true), 0, 2), ["delta", "charlie"]);

    // No sort reproduces the cache order exactly.
    assert_eq!(
        page(None, 0, 4),
        ["delta", "alpha", "charlie", "bravo"],
        "an unsorted page must be the canonical cache order"
    );
}

/// The memo lives inside the cache slot, so replacing the result must drop it —
/// otherwise a fresh query would be paged through the previous one's order, and
/// the indices would not even refer to the same rows.
#[test]
fn replacing_the_result_drops_the_memoized_sort_order() {
    let state = AppState::seeded("http://example.test".into());
    state.store_last_result_if_current(
        state.begin_query(),
        result_with_devices(&["delta", "alpha"]),
    );
    let sorted = |state: &AppState| {
        state
            .with_sorted_result(device_sort(false), |rows, order| {
                page_rows(rows, order, 0, 10)
            })
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|r| r.device_name.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(sorted(&state), ["alpha", "delta"]);

    state.store_last_result_if_current(
        state.begin_query(),
        result_with_devices(&["zulu", "yankee", "xray"]),
    );
    assert_eq!(
        sorted(&state),
        ["xray", "yankee", "zulu"],
        "the new result must be sorted on its own rows"
    );
}

/// The memo is built with the lock released (on `spawn_blocking` in the paging
/// commands), so a new query can replace the result mid-build. The late memo must
/// then be dropped, not attached to rows it was not built over.
#[test]
fn a_memo_built_over_a_replaced_result_is_not_stored() {
    let state = AppState::seeded("http://example.test".into());
    state.store_last_result_if_current(
        state.begin_query(),
        result_with_devices(&["delta", "alpha"]),
    );
    let sort = device_sort(false).unwrap();
    let Some(crate::state::Memo { result: old, memo }) = state.sort_memo(sort).unwrap() else {
        panic!("a result is cached");
    };
    assert!(memo.is_none(), "nothing built yet");
    let stale = Arc::new(crate::rows::sort_order(&old.rows, sort));

    state.store_last_result_if_current(
        state.begin_query(),
        result_with_devices(&["zulu", "yankee", "xray"]),
    );
    state.store_sort_memo(&old, sort, stale);
    let current = state.sort_memo(sort).unwrap().unwrap();
    assert!(
        current.memo.is_none(),
        "the order built over the previous rows must not be attached to the new ones"
    );

    // Offered against the result that is actually cached, it is kept.
    let fresh = Arc::new(crate::rows::sort_order(&current.result.rows, sort));
    state.store_sort_memo(&current.result, sort, Arc::clone(&fresh));
    let hit = state.sort_memo(sort).unwrap().unwrap();
    assert!(hit.memo.is_some_and(|m| Arc::ptr_eq(&m, &fresh)));

    // The grouping memo follows the same rule.
    let group = state.group_memo(GroupBy::Device).unwrap().unwrap();
    let groups = Arc::new(crate::rows::build_groups(
        &group.result.rows,
        GroupBy::Device,
    ));
    state.clear_last_result();
    state.store_group_memo(&group.result, GroupBy::Device, groups);
    assert!(state.group_memo(GroupBy::Device).unwrap().is_none());
}

/// A mock exposing both current-patch feeds, each counting its own hits.
async fn patch_feed_server() -> wiremock::MockServer {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // Each family answers in its OWN wire shape. Serving an OS-shaped body from the
    // software URL — which this did, `kbNumber` and all — proves only that the slot
    // plumbing works, on a record `/queries/software-patches` cannot emit.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{
                "id": "6f8b1a5e-2c44-4d0e-9a1b-77c2d4f0a913",
                "deviceId": 1,
                "kbNumber": "KB5040434",
                "name": "Cumulative Update",
                "severity": "CRITICAL",
                "status": "MANUAL",
            }],
            "cursor": ""
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [crate::model::software_patch_json(
                1,
                "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d",
                "Google Chrome 141.0.7390.55",
                "RECOMMENDED",
                "APPROVED",
            )],
            "cursor": ""
        })))
        .mount(&server)
        .await;
    server
}

/// How many requests the mock saw for `path`.
async fn hits(server: &wiremock::MockServer, path: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == path)
        .count()
}

#[tokio::test]
async fn an_os_only_query_never_fetches_the_third_party_feed() {
    let server = patch_feed_server().await;
    let state = AppState::seeded(server.uri());

    let current = state
        .fleet_current_patches(false, true, false, None, None, None)
        .await
        .expect("os-only fetch");

    assert_eq!(current.os.len(), 1, "the requested family is fetched");
    assert!(current.sw.is_empty(), "the unrequested family stays empty");
    // The whole point: a whole-fleet third-party feed runs to six figures and is
    // usually the largest fetch in a query, so an OS-only query must not page it
    // just to discard it.
    assert_eq!(
        hits(&server, "/api/v2/queries/software-patches").await,
        0,
        "software-patches must not be requested at all"
    );
}

/// The mirror of the OS-only test. Every `fleet_current_patches` call in this file
/// used to request the OS family, so the third-party slot's own TTL, epoch gate and
/// single-flight gate were never exercised on their own — and it is the third-party
/// slot that carries the six-figure feed.
#[tokio::test]
async fn a_software_only_query_never_fetches_the_os_feed() {
    let server = patch_feed_server().await;
    let state = AppState::seeded(server.uri());

    let current = state
        .fleet_current_patches(false, false, true, None, None, None)
        .await
        .expect("software-only fetch");

    assert_eq!(current.sw.len(), 1, "the requested family is fetched");
    assert!(current.os.is_empty(), "the unrequested family stays empty");
    assert_eq!(
        hits(&server, "/api/v2/queries/os-patches").await,
        0,
        "os-patches must not be requested at all"
    );
    // The software wire shape, through the two aliases that are the only ones that
    // bind: `title` -> name and `impact` -> severity, with no KB anywhere.
    let patch = &current.sw[0];
    assert_eq!(patch.name.as_deref(), Some("Google Chrome 141.0.7390.55"));
    assert_eq!(patch.severity_enum(), crate::model::Severity::Recommended);
    assert!(patch.kb_number.is_none());
}

/// Mounts the four lookup lists, `/locations` answering with `locations`.
async fn mount_lookups(server: &wiremock::MockServer, locations: serde_json::Value) {
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    for (p, body) in [
        (
            "/api/v2/organizations",
            json!([{ "id": 1, "name": "Contoso" }]),
        ),
        ("/api/v2/locations", locations),
        ("/api/v2/roles", json!([])),
        ("/api/v2/groups", json!([])),
    ] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }
}

/// The third-party leg used to wait for a fresh device inventory before it opened
/// its feed, so on a cold start the two longest fetches of a query ran one after
/// the other. Its slice plan now comes from what is in hand — here the location
/// list, which the query's own lookup leg fetches anyway — and the inventory is
/// never asked for. The one sizing request shows a plan was in hand: with none the
/// feed is simply paged. (This feed is one row, far too short to slice, so it is
/// then paged whole.)
#[tokio::test]
async fn the_third_party_feed_never_waits_for_the_inventory() {
    use serde_json::json;

    let server = patch_feed_server().await;
    mount_lookups(
        &server,
        json!([{ "id": 10, "name": "HQ" }, { "id": 20, "name": "Branch" }]),
    )
    .await;
    let state = AppState::seeded(server.uri());

    let current = state
        .fleet_current_patches(false, false, true, None, None, None)
        .await
        .expect("software-only fetch");

    assert_eq!(current.sw.len(), 1);
    assert_eq!(
        hits(&server, "/api/v2/devices-detailed").await,
        0,
        "the feed must not wait on, or start, an inventory fetch"
    );
    let page_sizes: Vec<String> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == "/api/v2/queries/software-patches")
        .filter_map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "pageSize")
                .map(|(_, v)| v.into_owned())
        })
        .collect();
    assert_eq!(
        page_sizes,
        ["1", "5000"],
        "sized once against the location plan, then paged whole"
    );
}

/// The plan is whatever is cached, never a fetch: nothing on a cold start, the
/// location list once the lookups are in, and the inventory — balanced by device
/// count — once that is, however long ago it was fetched. Stale is fine for a
/// proposal the feed's own sizes then accept or refuse.
#[tokio::test]
async fn the_slice_plan_comes_from_whatever_is_cached_however_stale() {
    use crate::api::patches::SlicePlan;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    mount_lookups(
        &server,
        json!([
            { "id": 10, "name": "HQ" },
            { "id": 20, "name": "Branch" },
            { "id": 30, "name": "Lab" },
        ]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 1, "locationId": 10 },
            { "id": 2, "locationId": 10 },
            { "id": 3, "locationId": 20 },
        ])))
        .mount(&server)
        .await;
    let state = AppState::seeded(server.uri());

    assert_eq!(state.slice_plan_in_hand(None), None, "nothing cached yet");
    assert_eq!(hits(&server, "/api/v2/locations").await, 0, "and no fetch");

    state.lookups().await.expect("lookups");
    assert_eq!(
        state.slice_plan_in_hand(None),
        SlicePlan::from_locations([10, 20, 30]),
        "the location list, every location weighted alike"
    );

    let (devices, _) = state
        .fleet_devices_with_time(None)
        .await
        .expect("inventory");
    let by_devices = SlicePlan::from_devices(devices.iter());
    assert!(by_devices.is_some());
    assert_eq!(state.slice_plan_in_hand(None), by_devices);

    state
        .fleet_devices_cache
        .age(DEVICE_TTL + Duration::from_secs(1));
    assert_eq!(
        state.slice_plan_in_hand(None),
        by_devices,
        "an inventory past its TTL still plans the slices"
    );
    assert_eq!(hits(&server, "/api/v2/devices-detailed").await, 1);
}

/// A scoped feed is cut by its own scope's locations. The plan used to be the whole
/// fleet's, so a one-organization feed was cut into slices made mostly of locations
/// it has no rows in, and one device with no location anywhere in the fleet left it
/// uncut. The location list names no roles, so a role scope keeps all of it there.
#[tokio::test]
async fn a_scoped_slice_plan_names_only_the_scopes_locations() {
    use crate::api::patches::SlicePlan;
    use crate::filter::FilterParams;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    mount_lookups(
        &server,
        json!([
            { "id": 10, "name": "HQ", "organizationId": 5 },
            { "id": 20, "name": "Branch", "organizationId": 5 },
            { "id": 30, "name": "Lab", "organizationId": 6 },
            { "id": 40, "name": "Depot", "organizationId": 7 },
            { "id": 50, "name": "Annex", "organizationId": 7 },
        ]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 1, "organizationId": 5, "locationId": 10, "nodeRoleId": 1 },
            { "id": 2, "organizationId": 5, "locationId": 10, "nodeRoleId": 2 },
            { "id": 3, "organizationId": 5, "locationId": 20, "nodeRoleId": 1 },
            { "id": 4, "organizationId": 6, "locationId": 30, "nodeRoleId": 1 },
            { "id": 5, "organizationId": 7, "nodeRoleId": 2 },
        ])))
        .mount(&server)
        .await;
    let state = AppState::seeded(server.uri());
    let (five, six) = (org_scope(5), org_scope(6));
    let role = FilterParams {
        role_ids: vec![1],
        ..Default::default()
    }
    .identity_scope()
    .expect("a role is an identity scope");

    state.lookups().await.expect("lookups");
    let plan = |scope| state.slice_plan_in_hand(scope);
    assert_eq!(plan(Some(&five)), SlicePlan::from_locations([10, 20]));
    assert_eq!(plan(Some(&six)), None, "one location: paged whole");
    let every_location = SlicePlan::from_locations([10, 20, 30, 40, 50]);
    assert_eq!(plan(Some(&role)), every_location);
    assert_eq!(plan(None), every_location, "an unscoped plan is unchanged");

    let (devices, _) = state
        .fleet_devices_with_time(None)
        .await
        .expect("inventory");
    let of = |ids: &[i64]| SlicePlan::from_devices(devices.iter().filter(|d| ids.contains(&d.id)));
    assert!(of(&[1, 2, 3]).is_some());
    assert_eq!(plan(Some(&five)), of(&[1, 2, 3]));
    assert_eq!(plan(Some(&six)), None, "one location: paged whole");
    assert_eq!(plan(Some(&role)), of(&[1, 3, 4]));
    assert_eq!(plan(None), None, "device 5 has no location to name");
}

/// The third-party fetch hands its scope to the plan: the slices it sizes are the
/// scope's own locations. (This feed announces the same count for every request, so
/// the slices never add up and it is then paged whole.)
#[tokio::test]
async fn a_scoped_third_party_fetch_sizes_only_its_scopes_locations() {
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    mount_lookups(
        &server,
        json!([
            { "id": 10, "name": "HQ", "organizationId": 5 },
            { "id": 20, "name": "Branch", "organizationId": 5 },
            { "id": 30, "name": "Lab", "organizationId": 6 },
        ]),
    )
    .await;
    let feed = |page_size: &str, count: usize| {
        Mock::given(method("GET"))
            .and(path("/api/v2/queries/software-patches"))
            .and(query_param("pageSize", page_size))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [], "cursor": { "name": "", "offset": 0, "count": count }
            })))
    };
    feed("1", 20_000).mount(&server).await;
    feed("5000", 0).mount(&server).await;
    let state = AppState::seeded(server.uri());

    state
        .fleet_current_patches(false, false, true, Some(&org_scope(5)), None, None)
        .await
        .expect("scoped fetch");
    let mut sized: Vec<String> = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| {
            r.url
                .query_pairs()
                .any(|(k, v)| k == "pageSize" && v == "1")
        })
        .filter_map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "df")
                .map(|(_, v)| v.into_owned())
        })
        .collect();
    sized.sort();
    assert_eq!(sized, ["org=5", "org=5 AND loc=10", "org=5 AND loc=20"]);
}

/// An OS-patch feed that answers a request under `df` with that scope's one row and
/// an unfiltered one with the whole fleet's two, and the `df` of every request.
async fn scoped_os_feed() -> wiremock::MockServer {
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let row =
        |device: i64, kb: &str| json!({ "deviceId": device, "kbNumber": kb, "status": "MANUAL" });
    let server = MockServer::start().await;
    for (org, device) in [(5, 1), (6, 2)] {
        Mock::given(method("GET"))
            .and(path("/api/v2/queries/os-patches"))
            .and(query_param("df", format!("org={org}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [row(device, "KB1")], "cursor": ""
            })))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .and(query_param_is_missing("df"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [row(1, "KB1"), row(2, "KB1")], "cursor": ""
        })))
        .mount(&server)
        .await;
    server
}

/// The `df` of every OS-patch request `server` has seen, in order.
async fn os_feed_dfs(server: &wiremock::MockServer) -> Vec<Option<String>> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == "/api/v2/queries/os-patches")
        .map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "df")
                .map(|(_, v)| v.into_owned())
        })
        .collect()
}

fn org_scope(org: i64) -> crate::filter::IdentityScope {
    crate::filter::FilterParams {
        organization_ids: vec![org],
        ..Default::default()
    }
    .identity_scope()
    .expect("an organization is an identity scope")
}

/// A query scoped to one organization used to page every organization's patches,
/// on a cold start and on every refresh tick. With no fresh whole-fleet copy it now
/// asks for its scope, keeps that under the scope, and never serves it to another.
/// A fresh whole-fleet copy still answers any scope for nothing.
#[tokio::test]
async fn a_scoped_query_with_no_fresh_fleet_copy_fetches_only_its_scope() {
    let server = scoped_os_feed().await;
    let state = AppState::seeded(server.uri());
    let (five, six) = (org_scope(5), org_scope(6));
    let os = |scope| state.fleet_current_patches(false, true, false, scope, None, None);

    let first = os(Some(&five)).await.expect("scoped fetch");
    assert!(first.os_scoped);
    assert_eq!(first.os.len(), 1, "the scope's rows, not the fleet's");
    let again = os(Some(&five)).await.expect("cached");
    assert!(Arc::ptr_eq(&first.os, &again.os), "the same scope is a hit");
    assert_eq!(os_feed_dfs(&server).await, [Some("org=5".to_string())]);

    // Another scope's copy is not this scope's.
    let other = os(Some(&six)).await.expect("the other scope");
    assert!(other.os_scoped);
    assert_eq!(other.os[0].device_id, Some(2));
    assert_eq!(
        os_feed_dfs(&server).await,
        ["org=5", "org=6"].map(|df| Some(df.to_string()))
    );

    // An unscoped query fetches the fleet, and that copy then answers any scope.
    let whole = os(None).await.expect("whole fleet");
    assert!(!whole.os_scoped);
    assert_eq!(whole.os.len(), 2);
    let from_whole = os(Some(&five)).await.expect("read off the fleet copy");
    assert!(!from_whole.os_scoped);
    assert!(Arc::ptr_eq(&whole.os, &from_whole.os));
    assert_eq!(os_feed_dfs(&server).await.len(), 3, "no fourth request");

    // Once the fleet copy has aged out, the scope is fetched on its own again.
    state
        .fleet_current_os
        .age(CURRENT_PATCHES_TTL + Duration::from_secs(1));
    state
        .scoped_current_os
        .age(CURRENT_PATCHES_TTL + Duration::from_secs(1));
    assert!(os(Some(&five)).await.expect("scoped refetch").os_scoped);
    assert_eq!(
        os_feed_dfs(&server).await.last(),
        Some(&Some("org=5".to_string()))
    );
}

/// The scoped copy describes the same devices a mutating action just changed, so
/// the post-action invalidation takes it with the fleet's; and the Apply-all
/// preview reads it only for targets its scope names — a device it never asked
/// about would otherwise preview as "nothing approved".
#[tokio::test]
async fn the_scoped_copy_is_invalidated_with_the_fleets_and_previews_only_its_scope() {
    use crate::model::PatchType;
    let server = scoped_os_feed().await;
    let state = AppState::seeded(server.uri());
    let five = org_scope(5);

    state
        .fleet_current_patches(false, true, false, Some(&five), None, None)
        .await
        .expect("scoped fetch");
    let (rows, _) = state
        .cached_current_patches(PatchType::Os, |scope| *scope == five)
        .expect("every target is in the scope it was fetched for");
    assert_eq!(rows.len(), 1);
    assert!(
        state
            .cached_current_patches(PatchType::Os, |_| false)
            .is_none(),
        "a target outside the scope must not read as covered"
    );

    state.invalidate_current_patches();
    assert!(
        state
            .cached_current_patches(PatchType::Os, |_| true)
            .is_none()
    );
    state
        .fleet_current_patches(false, true, false, Some(&five), None, None)
        .await
        .expect("refetched after the action");
    assert_eq!(os_feed_dfs(&server).await.len(), 2);
}

#[tokio::test]
async fn widening_to_both_families_reuses_the_already_warm_one() {
    let server = patch_feed_server().await;
    let state = AppState::seeded(server.uri());

    state
        .fleet_current_patches(false, true, false, None, None, None)
        .await
        .expect("os-only fetch");
    let both = state
        .fleet_current_patches(false, true, true, None, None, None)
        .await
        .expect("widened fetch");

    assert_eq!(both.os.len(), 1);
    assert_eq!(both.sw.len(), 1);
    // Splitting the cache per family must not cost a refetch of the family that
    // was already warm.
    assert_eq!(
        hits(&server, "/api/v2/queries/os-patches").await,
        1,
        "the warm OS family must be served from cache"
    );
    assert_eq!(hits(&server, "/api/v2/queries/software-patches").await, 1);
}

#[tokio::test]
async fn a_forced_refetch_inside_the_floor_is_served_from_cache() {
    let server = patch_feed_server().await;
    let state = AppState::seeded(server.uri());

    for _ in 0..3 {
        state
            .fleet_current_patches(true, true, false, None, None, None)
            .await
            .expect("forced fetch");
    }

    // `force` bypasses CURRENT_PATCHES_TTL so a patching operator can pull fresh
    // state — but unbounded it makes the cache decorative on the auto-refresh
    // path, which runs unattended for hours. FORCE_MIN_INTERVAL is the floor.
    assert_eq!(
        hits(&server, "/api/v2/queries/os-patches").await,
        1,
        "forced refetches inside FORCE_MIN_INTERVAL must collapse onto the cache"
    );
}

/// A whole-fleet feed takes long enough that a mutating action routinely lands
/// mid-fetch. `invalidate_current_patches` exists precisely so the next query
/// re-reads post-action state — but the fetch stored unconditionally after its
/// await, so it wrote the pre-action rows straight back and CURRENT_PATCHES_TTL
/// restarted on them. The tenant stamp cannot catch this: it is the same tenant.
#[tokio::test]
async fn an_invalidation_during_a_fetch_is_not_undone_by_that_fetch() {
    use std::time::Duration as StdDuration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({
                    "results": [{ "id": 1, "deviceId": 1, "kbNumber": "KB1" }],
                    "cursor": ""
                }))
                // Long enough for the action below to land while this is in flight.
                .set_delay(StdDuration::from_millis(150)),
        )
        .mount(&server)
        .await;
    let state = Arc::new(AppState::seeded(server.uri()));

    let fetching = {
        let state = state.clone();
        tokio::spawn(async move {
            state
                .fleet_current_patches(false, true, false, None, None, None)
                .await
                .expect("in-flight fetch")
        })
    };
    // Stand in for `run_action` completing an apply while the fetch is paging.
    tokio::time::sleep(StdDuration::from_millis(50)).await;
    state.invalidate_current_patches();
    fetching.await.expect("join");

    // The in-flight fetch may still return its rows to its own caller — it has
    // them — but it must not leave them in the cache for the *next* query.
    state
        .fleet_current_patches(false, true, false, None, None, None)
        .await
        .expect("post-action fetch");
    assert_eq!(
        hits(&server, "/api/v2/queries/os-patches").await,
        2,
        "the query after the action must re-fetch, not be served pre-action rows"
    );
}

/// The lookups slot had an epoch gate but no single-flight gate, so concurrent
/// callers on a cold cache each paged the three reference lists independently.
/// Recorded as a deferred finding ("real but low impact — the three lookup calls
/// are small and the 5-minute TTL means the cold window is rare") and closed for
/// free by `TenantCache`: the gate is part of the protocol, so a slot cannot be
/// declared without it.
#[tokio::test]
async fn concurrent_lookups_on_a_cold_cache_fetch_once() {
    use std::time::Duration as StdDuration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    for p in [
        "/api/v2/organizations",
        "/api/v2/locations",
        "/api/v2/roles",
    ] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([]))
                    // Long enough that all three callers are inside the fetch
                    // window together; without the gate each would issue its own.
                    .set_delay(StdDuration::from_millis(150)),
            )
            .mount(&server)
            .await;
    }
    let state = Arc::new(AppState::seeded(server.uri()));

    let mut tasks = Vec::new();
    for _ in 0..3 {
        let state = state.clone();
        tasks.push(tokio::spawn(async move {
            state.lookups().await.expect("concurrent lookups")
        }));
    }
    let mut sets = Vec::new();
    for t in tasks {
        sets.push(t.await.expect("join"));
    }

    assert_eq!(
        hits(&server, "/api/v2/organizations").await,
        1,
        "three concurrent callers on a cold cache must page the lookups once"
    );
    // Every caller borrows the one cached set rather than receiving its own copy
    // of all three lists.
    assert!(sets.windows(2).all(|w| Arc::ptr_eq(&w[0], &w[1])));
}

/// Same race, on the lookups slot. `clear_lookups_cache` cleared it bare while
/// `lookups()` stored unconditionally after its await, so a fetch already in
/// flight wrote its pre-invalidation rows straight back and restarted LOOKUP_TTL
/// on them. The tenant stamp cannot catch this: the case it happens on — a
/// same-tenant sign-out — carries the same stamp.
#[tokio::test]
async fn a_lookups_invalidation_during_a_fetch_is_not_undone_by_that_fetch() {
    use std::time::Duration as StdDuration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    for p in [
        "/api/v2/organizations",
        "/api/v2/locations",
        "/api/v2/roles",
    ] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!([]))
                    .set_delay(StdDuration::from_millis(150)),
            )
            .mount(&server)
            .await;
    }
    let state = Arc::new(AppState::seeded(server.uri()));

    let fetching = {
        let state = state.clone();
        tokio::spawn(async move { state.lookups().await.expect("in-flight lookups") })
    };
    // Stand in for a sign-out landing while the lookups fetch is in flight.
    tokio::time::sleep(StdDuration::from_millis(50)).await;
    state.clear_lookups_cache();
    fetching.await.expect("join");

    state.lookups().await.expect("post-clear lookups");
    assert_eq!(
        hits(&server, "/api/v2/organizations").await,
        2,
        "the lookups after the clear must re-fetch, not be served the rows the \
         in-flight fetch wrote back"
    );
}

/// Serves `/organizations` and `/roles` empty, `failing` once with a 403 and then
/// `body`, and the remaining optional lookup feed empty. Returns the lookups seen
/// on the first call (degraded), within the cap, and after it.
///
/// A 403 rather than a 5xx: `retry_for` retries a GET's 5xx inside the same call
/// (2 s, 4 s, 8 s), so a one-off 503 never reaches the fallback at all. A 403 is
/// also the realistic case — a token missing the scope.
async fn lookups_across_a_failed_optional_feed(
    failing: &str,
    body: serde_json::Value,
) -> (Arc<LookupSet>, Arc<LookupSet>, Arc<LookupSet>, usize) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    for p in [
        "/api/v2/organizations",
        "/api/v2/roles",
        "/api/v2/locations",
        "/api/v2/groups",
    ] {
        if p == failing {
            continue;
        }
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
    }
    // Mounted first, so it answers the first request. Once it is used up a second
    // request would fall through to the 200 mock, so what proves the call inside
    // the cap made no request is the hit count asserted below, not `expect(1)`.
    Mock::given(method("GET"))
        .and(path(failing))
        .respond_with(ResponseTemplate::new(403))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(failing))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let state = AppState::seeded(server.uri());

    let first = state.lookups().await.expect("a failed optional feed");
    let within = state.lookups().await.expect("within the cap");
    assert_eq!(
        hits(&server, failing).await,
        1,
        "inside the cap the degraded set is served from cache"
    );
    // Past the degraded cap, still well inside LOOKUP_TTL.
    state
        .lookups_cache
        .age(FORCE_MIN_INTERVAL + Duration::from_secs(1));
    let after = state.lookups().await.expect("past the cap");
    let orgs_fetches = hits(&server, "/api/v2/organizations").await;
    (first, within, after, orgs_fetches)
}

/// A `/groups` failure fell back to no groups and that empty list was cached for
/// the full LOOKUP_TTL, so one blip left the Group filter blank for five minutes
/// and a forced refresh did not clear it. Nothing mounted an error for `/groups`
/// at all, so the fallback had never run under test.
#[tokio::test]
async fn a_failed_group_list_is_retried_after_a_minute_not_five() {
    let (first, within, after, orgs_fetches) = lookups_across_a_failed_optional_feed(
        "/api/v2/groups",
        serde_json::json!([{ "id": 7, "name": "Patch ring 1" }]),
    )
    .await;
    assert!(first.device_groups.is_empty(), "the query still succeeds");
    assert!(within.device_groups.is_empty());
    let groups: Vec<i64> = after.device_groups.iter().map(|g| g.id).collect();
    assert_eq!(groups, [7], "the groups appear once the cap has passed");
    assert_eq!(orgs_fetches, 2, "one fetch per expiry, not one per call");
}

/// A list that failed is told apart from one the tenant has none of, except where the
/// token may not list groups: that is a tenant without the picker, and saying so at
/// every sign-in would be noise.
#[tokio::test]
async fn a_failed_optional_list_says_why_unless_groups_are_not_allowed() {
    let (first, _, after, _) =
        lookups_across_a_failed_optional_feed("/api/v2/locations", serde_json::json!([])).await;
    let why = first.locations_error.as_deref().expect("a reason");
    assert!(why.contains("403"), "{why}");
    assert_eq!(first.device_groups_error, None);
    assert_eq!(after.locations_error, None, "an empty tenant is no failure");

    let (first, ..) =
        lookups_across_a_failed_optional_feed("/api/v2/groups", serde_json::json!([])).await;
    assert_eq!(first.device_groups_error, None);
}

/// Retry fetches a failed list again at once, where the degraded set would be served
/// for a minute; a complete set is not thrown away.
#[tokio::test]
async fn a_retry_forgets_failed_lookups_and_keeps_complete_ones() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/locations"))
        .respond_with(ResponseTemplate::new(400))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    for p in [
        "/api/v2/organizations",
        "/api/v2/roles",
        "/api/v2/locations",
        "/api/v2/groups",
    ] {
        Mock::given(method("GET"))
            .and(path(p))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
    }
    let state = AppState::seeded(server.uri());
    assert!(state.lookups().await.unwrap().locations_error.is_some());

    state.forget_failed_lookups();
    assert_eq!(state.lookups().await.unwrap().locations_error, None);
    state.forget_failed_lookups();
    state.lookups().await.unwrap();
    assert_eq!(
        hits(&server, "/api/v2/locations").await,
        2,
        "the failure and one retry; the complete set was kept"
    );
}

/// Same for `/locations`: a blip blanked every location name for five minutes.
#[tokio::test]
async fn a_failed_location_list_is_retried_after_a_minute_not_five() {
    let (first, within, after, _) = lookups_across_a_failed_optional_feed(
        "/api/v2/locations",
        serde_json::json!([{ "id": 3, "name": "HQ", "organizationId": 1 }]),
    )
    .await;
    assert!(first.locations.is_empty());
    assert!(within.locations.is_empty());
    let names: Vec<&str> = after.locations.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["HQ"]);
}

/// On a cold cache two callers (a query and `plan_action`, or a query from a stale
/// frontend that does not queue its runs) used to page the entire inventory
/// independently — the largest fetch in the app, run twice.
#[tokio::test]
async fn concurrent_cold_fetches_collapse_onto_one_request() {
    use std::time::Duration as StdDuration;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([{ "id": 1, "systemName": "web-01" }]))
                .set_delay(StdDuration::from_millis(100)),
        )
        .mount(&server)
        .await;
    let state = Arc::new(AppState::seeded(server.uri()));

    let (a, b) = tokio::join!(
        {
            let state = state.clone();
            async move { state.fleet_devices_with_time(None).await.expect("first").0 }
        },
        {
            let state = state.clone();
            async move { state.fleet_devices_with_time(None).await.expect("second").0 }
        }
    );

    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 1);
    assert_eq!(
        hits(&server, "/api/v2/devices-detailed").await,
        1,
        "the second caller must wait on the first fetch, not start its own"
    );
}

/// The inventory carries NinjaOne's reboot reason from `/queries/device-health`,
/// and a health feed the token cannot read costs the reasons, never the inventory
/// — and only until the degraded cap. The inventory without reasons used to be
/// cached for the full 15-minute DEVICE_TTL.
#[tokio::test]
async fn the_inventory_carries_reboot_reasons_and_survives_a_health_failure() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let inventory = || {
        Mock::given(method("GET"))
            .and(path("/api/v2/devices-detailed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                { "id": 1, "systemName": "web-01", "os": { "needsReboot": true } },
                { "id": 2, "systemName": "web-02" }
            ])))
    };

    let health = || {
        Mock::given(method("GET"))
            .and(path("/api/v2/queries/device-health"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": [
                    { "deviceId": 1, "pendingRebootReason": "Windows Update", "alertCount": 2 },
                    { "deviceId": 2, "activeJobCount": 0 }
                ],
                "cursor": ""
            })))
    };
    let reasons_of = |devices: &[Device]| -> Vec<Option<String>> {
        devices
            .iter()
            .map(|d| d.pending_reboot_reason.clone())
            .collect()
    };

    let server = MockServer::start().await;
    inventory().mount(&server).await;
    health().mount(&server).await;
    let devices = AppState::seeded(server.uri())
        .fleet_devices_with_time(None)
        .await
        .expect("inventory")
        .0;
    assert_eq!(
        reasons_of(&devices),
        [Some("Windows Update".to_string()), None]
    );

    // A 403 (not a 5xx, which `retry_for` retries inside the call) once, then the
    // feed recovers.
    let forbidden = MockServer::start().await;
    inventory().mount(&forbidden).await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/device-health"))
        .respond_with(ResponseTemplate::new(403))
        .up_to_n_times(1)
        .expect(1)
        .mount(&forbidden)
        .await;
    health().mount(&forbidden).await;
    let state = AppState::seeded(forbidden.uri());
    let devices = state
        .fleet_devices_with_time(None)
        .await
        .expect("a health failure must not fail the inventory")
        .0;
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().all(|d| d.pending_reboot_reason.is_none()));

    let (within, _) = state
        .fleet_devices_with_time(None)
        .await
        .expect("within the cap");
    assert!(
        Arc::ptr_eq(&devices, &within),
        "served from cache inside the cap"
    );

    state
        .fleet_devices_cache
        .age(FORCE_MIN_INTERVAL + Duration::from_secs(1));
    let (after, _) = state
        .fleet_devices_with_time(None)
        .await
        .expect("past the cap");
    assert_eq!(
        reasons_of(&after),
        [Some("Windows Update".to_string()), None],
        "the reasons appear once the cap has passed, not after DEVICE_TTL"
    );
    assert_eq!(hits(&forbidden, "/api/v2/devices-detailed").await, 2);
}

/// The health feed is optional, but the inventory used to wait for all of it, so a
/// slow one delayed every query. Once the inventory is in it now gets a bounded
/// grace, then counts as failed; an answer inside the grace is still used, and an
/// inventory that fails does not wait for it at all.
#[tokio::test]
async fn a_slow_health_feed_costs_the_reboot_reasons_not_the_wait() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let fetch = |inventory: ResponseTemplate, health_after: Duration, grace: Duration| async move {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v2/devices-detailed"))
            .respond_with(inventory)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v2/queries/device-health"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({
                        "results": [{ "deviceId": 1, "pendingRebootReason": "Windows Update" }],
                        "cursor": ""
                    }))
                    .set_delay(health_after),
            )
            .mount(&server)
            .await;
        let started = std::time::Instant::now();
        let fetched = AppState::seeded(server.uri())
            .fetch_inventory(None, grace)
            .await;
        (fetched, started.elapsed())
    };
    let one_device = || ResponseTemplate::new(200).set_body_json(serde_json::json!([{ "id": 1 }]));
    let (soon, slow) = (Duration::from_millis(50), Duration::from_secs(5));

    let (fetched, took) = fetch(one_device(), slow, soon).await;
    let fetched = fetched.expect("a slow health feed must not fail the inventory");
    assert!(took < slow, "waited {took:?} for the health feed");
    assert!(fetched.degraded, "capped and retried like a failed read");
    assert_eq!(fetched.value.len(), 1);
    assert_eq!(fetched.value[0].pending_reboot_reason, None);

    let (fetched, _) = fetch(one_device(), soon, slow).await;
    let fetched = fetched.expect("inventory");
    assert!(!fetched.degraded);
    assert_eq!(
        fetched.value[0].pending_reboot_reason.as_deref(),
        Some("Windows Update"),
        "later than the inventory, but inside the grace"
    );

    let (fetched, took) = fetch(ResponseTemplate::new(403), slow, slow).await;
    assert!(fetched.is_err());
    assert!(took < slow, "a failed inventory waited {took:?} for health");
}

#[test]
fn last_result_cache_starts_empty_and_clears() {
    let state = AppState::new().expect("build state");
    // A fresh state has no cached result, so export errors with "Run a query
    // before exporting" rather than writing a stale workbook.
    assert!(state.with_current_result(|_| ()).unwrap().is_none());

    state.store_last_result_if_current(state.begin_query(), sample_result());
    assert!(state.with_current_result(|_| ()).unwrap().is_some());

    // Sign-out / instance change drops the cache so a later export can't leak a
    // previous tenant's rows.
    state.clear_last_result();
    assert!(state.with_current_result(|_| ()).unwrap().is_none());
}

/// A whole-fleet query runs for minutes, so one is routinely still in flight when
/// the operator signs out. Its token's generation and tenant are both still
/// current at that point — nothing else started a query, and a second operator on
/// the same instance is the same tenant — so before the result epoch existed the
/// store simply put the departing operator's rows straight back, and export, the
/// HTML report and all three paging commands then served them.
#[test]
fn a_query_in_flight_at_sign_out_cannot_restore_the_cleared_rows() {
    let state = AppState::new().expect("build state");
    let token = state.begin_query();

    // The operator signs out while that query is still fetching.
    state.clear_last_result();

    assert_eq!(
        state.store_last_result_if_current(token, sample_result()),
        StoreOutcome::SessionCleared,
        "a result fetched before the session was cleared must not be stored after it"
    );
    assert!(
        state.with_current_result(|_| ()).unwrap().is_none(),
        "the cache must still read empty for the next operator"
    );
}

/// The epoch must not make ordinary back-to-back queries fail: only a clear bumps
/// it, so a query that starts after the clear stores normally.
#[test]
fn a_query_started_after_the_clear_stores_normally() {
    let state = AppState::new().expect("build state");
    state.clear_last_result();

    let token = state.begin_query();
    assert_eq!(
        state.store_last_result_if_current(token, sample_result()),
        StoreOutcome::Stored
    );
}

/// Two overlapping queries (an auto-refresh tick during a manual Run, before the
/// frontend queued its runs; now only a stale or hand-built frontend) do not finish
/// in start order. The run that started last owns the cache, because that is the one
/// whose summary the frontend renders — otherwise the visible table and the rows
/// behind paging/export come from different queries.
#[test]
fn a_superseded_query_does_not_clobber_a_newer_one() {
    let state = AppState::new().expect("build state");

    let first = state.begin_query();
    let second = state.begin_query();

    // The newer run finishes first.
    assert_eq!(
        state.store_last_result_if_current(second, sample_result()),
        StoreOutcome::Stored
    );
    // The older run finishes second and must NOT overwrite it.
    assert_eq!(
        state.store_last_result_if_current(first, sample_result()),
        StoreOutcome::Superseded,
        "a query superseded before it finished must drop its cache write"
    );
    assert!(state.with_current_result(|_| ()).unwrap().is_some());
}

/// Starting a run retires the previous generation even if that run never
/// completes, so a late arrival from an abandoned query is dropped rather than
/// resurrecting rows the operator has moved on from.
#[test]
fn a_query_retired_by_a_later_start_is_dropped_even_if_the_later_one_never_finishes() {
    let state = AppState::new().expect("build state");

    let abandoned = state.begin_query();
    let _newer = state.begin_query(); // started, never stored

    assert_eq!(
        state.store_last_result_if_current(abandoned, sample_result()),
        StoreOutcome::Superseded
    );
    assert!(state.with_current_result(|_| ()).unwrap().is_none());
}

/// Cancel reaches every query started so far, however long ago the cancel landed,
/// and none started after it: a Cancel pressed as a query finishes must not take
/// the next one down with it.
#[tokio::test]
async fn a_cancel_covers_the_queries_already_started_and_none_started_after() {
    use std::time::Duration as StdDuration;

    let state = AppState::seeded("https://app.ninjarmm.com".into());
    let first = state.begin_query();
    let second = state.begin_query();
    let (first_cancelled, second_cancelled) = (
        state.query_cancelled(&first),
        state.query_cancelled(&second),
    );
    let pending = |cancelled| tokio::time::timeout(StdDuration::from_millis(20), cancelled);
    assert!(
        pending(state.query_cancelled(&first)).await.is_err(),
        "nothing is cancelled until the operator says so"
    );

    state.cancel_queries();
    first_cancelled.await;
    second_cancelled.await;
    // A query that starts watching only now still sees the cancel that covered it.
    state.query_cancelled(&second).await;

    let third = state.begin_query();
    assert!(
        pending(state.query_cancelled(&third)).await.is_err(),
        "a query started after the cancel is not cancelled by it"
    );
}

#[test]
fn a_lone_query_stores_normally() {
    let state = AppState::new().expect("build state");
    let only = state.begin_query();
    assert_eq!(
        state.store_last_result_if_current(only, sample_result()),
        StoreOutcome::Stored
    );
    assert!(state.with_current_result(|_| ()).unwrap().is_some());
}

/// A whole-fleet fetch runs for minutes. If the operator switches instance while
/// one is in flight, the result belongs to the tenant it was *fetched* under —
/// stamping it with whatever tenant is current at write time would file another
/// tenant's rows under the new one, which is the one way the tenant check can be
/// wrong rather than merely miss.
#[test]
fn a_query_that_spans_a_tenant_switch_is_dropped_not_restamped() {
    let state = AppState::new().expect("build state");
    let token = state.begin_query();

    // The operator switches instance while the query is still running.
    state.settings.lock().unwrap().instance_base_url = "https://other.example.com".into();

    assert_eq!(
        state.store_last_result_if_current(token, sample_result()),
        StoreOutcome::TenantChanged,
        "a result fetched under the previous tenant must not be stored, and the              caller must be able to tell that apart from supersession"
    );
    assert!(
        state.with_current_result(|_| ()).unwrap().is_none(),
        "and it must not be readable under the new tenant either"
    );
}

#[test]
fn last_result_invisible_after_instance_switch() {
    let state = AppState::new().expect("build state");
    state.store_last_result_if_current(state.begin_query(), sample_result());
    assert!(state.with_current_result(|_| ()).unwrap().is_some());

    // Switch the instance WITHOUT calling clear_* — the read must still miss, so a
    // forgotten invalidation can't serve the previous tenant's rows.
    state.settings.lock().unwrap().instance_base_url = "https://other.example.com".into();
    assert!(
        state.with_current_result(|_| ()).unwrap().is_none(),
        "a tenant switch must invalidate the cached result at read time"
    );
}

#[test]
fn last_result_invisible_after_client_id_switch() {
    // Pre-refactor, only an instance-URL change invalidated the result, so
    // switching to a different client id (app registration) left the prior rows
    // exportable. Tenant-keyed reads close that gap.
    let state = AppState::new().expect("build state");
    state.store_last_result_if_current(state.begin_query(), sample_result());
    assert!(state.with_current_result(|_| ()).unwrap().is_some());

    state.settings.lock().unwrap().client_id = Some("different-client".into());
    assert!(state.with_current_result(|_| ()).unwrap().is_none());
}

fn sample_job(id: u64, state: JobState) -> JobReport {
    JobReport {
        id,
        batch_id: 1,
        device_id: 7,
        device_name: "srv-1".into(),
        organization: "Contoso".into(),
        kind: ActionKind::OsPatchApply,
        detail: "Apply OS patches".into(),
        dry_run: false,
        state,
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

#[test]
fn jobs_are_invisible_after_an_instance_switch() {
    let state = AppState::new().expect("build state");
    assert!(state.append_jobs(&state.job_session(), vec![sample_job(1, JobState::Running)]));
    assert_eq!(state.jobs_snapshot().len(), 1);

    // Same guarantee as `last_result`: switching tenant WITHOUT calling clear_*
    // must read as a miss, so a forgotten invalidation can't surface another
    // tenant's dispatch history.
    state.settings.lock().unwrap().instance_base_url = "https://other.example.com".into();
    assert!(state.jobs_snapshot().is_empty());
    assert!(state.pending_jobs().1.is_empty());
}

/// A poll tick applies its updates under the session `pending_jobs` read them in,
/// and reports nothing applied once that session has ended — the poller emits and
/// invalidates only for what this returns. Re-reading the tenant at apply time
/// could not tell a same-instance sign-in from no change at all. (Job ids never
/// repeat in practice; the shared id here makes the refusal observable.)
#[test]
fn a_poll_tick_from_the_previous_session_applies_nothing() {
    let state = AppState::new().expect("build state");
    assert!(state.append_jobs(&state.job_session(), vec![sample_job(1, JobState::Running)]));
    let (session, pending) = state.pending_jobs();
    assert_eq!(pending.len(), 1);

    // Sign-out and sign-in mid-tick; the next session dispatches a job with an id
    // the old tick also holds.
    let _closings = state.clear_jobs();
    assert!(state.append_jobs(&state.job_session(), vec![sample_job(1, JobState::Running)]));

    let applied = state.apply_job_updates(&session, &[sample_job(1, JobState::Completed)]);
    assert!(applied.is_empty());
    assert_eq!(state.jobs_snapshot()[0].state, JobState::Running);
}

/// `run_action` awaits the whole dispatch before it records the batch. A sign-out
/// and sign-in in that time used to land the departed operator's jobs in the new
/// session: shown in its Jobs tab, polled against its API, and invalidating its
/// caches when they settled.
#[test]
fn a_batch_dispatching_at_sign_out_is_not_recorded_in_the_next_session() {
    let state = AppState::new().expect("build state");
    let session = state.job_session();

    // The operator signs out while the batch is still dispatching.
    let _closings = state.clear_jobs();

    assert!(
        !state.append_jobs(&session, vec![sample_job(1, JobState::Running)]),
        "the dispatch must learn its session ended"
    );
    assert!(state.jobs_snapshot().is_empty());
    assert!(!state.job_session_is_current(&session));
    // A batch begun in the new session records normally.
    assert!(state.append_jobs(&state.job_session(), vec![sample_job(2, JobState::Running)]));
    assert_eq!(state.jobs_snapshot().len(), 1);
}

/// The Jobs tab's Clear used to empty the store, and the poller reads its work
/// from there, so an in-flight job was never polled or audited again. It now drops
/// only settled rows and leaves the session (and its in-flight jobs) alone.
#[test]
fn clearing_the_job_list_keeps_the_jobs_still_in_flight() {
    let state = AppState::new().expect("build state");
    let session = state.job_session();
    assert!(state.append_jobs(
        &session,
        vec![
            sample_job(1, JobState::Running),
            sample_job(2, JobState::Completed),
            sample_job(3, JobState::Unknown("timed out".into())),
        ]
    ));

    state.clear_job_history();

    let ids: Vec<u64> = state.jobs_snapshot().iter().map(|j| j.id).collect();
    assert_eq!(ids, vec![1, 3]);
    assert_eq!(
        state.pending_jobs().1.len(),
        2,
        "the poller still sees them"
    );
    assert!(state.job_session_is_current(&session));
}

/// Ending the session drops jobs no poller will now settle, so their "dispatching"
/// audit records need a close. `clear_jobs` hands back one "unresolved" record per
/// unsettled job, labelled with the tenant the jobs were stored under; a job that
/// already settled was closed when it did.
#[test]
fn ending_the_session_closes_the_audit_record_of_every_unsettled_job() {
    let state = AppState::new().expect("build state");
    let instance = state.settings_snapshot().instance_base_url;
    assert!(state.append_jobs(
        &state.job_session(),
        vec![
            sample_job(1, JobState::Running),
            sample_job(2, JobState::Completed),
        ]
    ));

    let closings = state.clear_jobs();

    assert_eq!(closings.len(), 1);
    assert_eq!(closings[0].job_id, 1);
    assert_eq!(
        closings[0].outcome,
        crate::actions::audit::UNRESOLVED_SESSION_ENDED
    );
    assert_eq!(closings[0].instance, instance);
    assert!(state.clear_jobs().is_empty(), "nothing left to close");
}

/// A batch refused at `append_jobs` is never polled either, so `run_action` closes
/// its unsettled rows from the session it dispatched in. Rows already terminal (a
/// rejection, a device not sent) were closed at dispatch.
#[test]
fn a_refused_batch_closes_only_its_unsettled_jobs() {
    let state = AppState::new().expect("build state");
    let session = state.job_session();
    let closings = session.unresolved_closings(&[
        sample_job(1, JobState::Running),
        sample_job(2, JobState::Unknown("timed out".into())),
        sample_job(3, JobState::Skipped("not sent".into())),
    ]);
    let ids: Vec<u64> = closings.iter().map(|c| c.job_id).collect();
    assert_eq!(ids, vec![1, 2]);
    assert_eq!(closings[0].instance, session.instance());
}

fn dispatching_job(id: u64, state: JobState) -> JobReport {
    JobReport {
        device_id: id as i64,
        ..sample_job(id, state)
    }
}

/// A batch of `count` devices listed as dispatching, ids and device ids from 1.
fn dispatching(state: &AppState, count: u64) -> (DispatchTracker, RegisteredBatch) {
    let tracker = state.dispatch_tracker(1);
    let batch = tracker.register(
        "https://a.example".into(),
        Some("client-a".into()),
        (1..=count)
            .map(|id| dispatching_job(id, JobState::Queued))
            .collect(),
    );
    (tracker, batch)
}

/// A quit mid-batch left every device at "dispatching", because the batch's jobs
/// reach the store only when all of it has returned. The exit now closes each record
/// still open, once, saying what is known: not sent, in flight, or sent and awaiting
/// its result. A device its own task closed gets nothing more.
#[test]
fn an_exit_mid_batch_closes_each_open_record_once() {
    use crate::actions::audit::{UNRESOLVED_APP_CLOSED, UNRESOLVED_SESSION_ENDED};

    let state = AppState::new().expect("build state");
    // An earlier batch, stored and still polled.
    assert!(state.append_jobs(
        &state.job_session(),
        vec![sample_job(90, JobState::Running)]
    ));
    let session = state.job_session();
    let (tracker, batch) = dispatching(&state, 6);
    for id in 2..=6 {
        assert!(tracker.begin_send(id));
    }
    for (id, outcome) in [
        (3, JobState::Running),
        (4, JobState::Unknown("timed out".into())),
        (5, JobState::Failed("403".into())),
        (6, JobState::Skipped("not sent: window closed".into())),
    ] {
        assert!(tracker.report(&dispatching_job(id, outcome)));
    }

    let closings = state.close_for_exit();

    let mut outcomes: Vec<(u64, &str)> = closings
        .iter()
        .map(|c| (c.job_id, c.outcome.as_str()))
        .collect();
    outcomes.sort_unstable();
    let not_sent = format!("Skipped: {NOT_SENT_APP_CLOSED}");
    assert_eq!(
        outcomes,
        vec![
            (1, not_sent.as_str()),
            (2, UNRESOLVED_APP_CLOSED),
            (3, UNRESOLVED_SESSION_ENDED),
            (4, UNRESOLVED_SESSION_ENDED),
            (90, UNRESOLVED_SESSION_ENDED),
        ]
    );
    let first = closings.iter().find(|c| c.job_id == 1).expect("closed");
    assert_eq!(first.instance, "https://a.example");
    assert_eq!(first.client_id.as_deref(), Some("client-a"));

    // What is still running as the process ends: no send, and no second close.
    assert!(!tracker.begin_send(1));
    assert!(!tracker.report(&dispatching_job(1, JobState::Skipped("not sent".into()))));
    assert!(!tracker.report(&dispatching_job(2, JobState::Failed("reset".into()))));
    assert_eq!(
        state.take_over_batch(batch, &session, vec![dispatching_job(3, JobState::Running)]),
        BatchTakeover::AppClosed
    );
    assert!(state.close_for_exit().is_empty(), "nothing left to close");
}

/// Once `run_action` has taken the batch over, only the job store speaks for it.
#[test]
fn an_exit_after_the_batch_returned_closes_its_jobs_from_the_store_alone() {
    let state = AppState::new().expect("build state");
    let (tracker, batch) = dispatching(&state, 2);
    let jobs = vec![
        dispatching_job(1, JobState::Running),
        dispatching_job(2, JobState::Failed("403".into())),
    ];
    for job in &jobs {
        assert!(tracker.begin_send(job.device_id));
        assert!(tracker.report(job));
    }
    assert_eq!(
        state.take_over_batch(batch, &state.job_session(), jobs),
        BatchTakeover::Stored
    );
    // The poller settles the one that was running.
    let applied = state.apply_job_updates(
        &state.job_session(),
        &[dispatching_job(1, JobState::Completed)],
    );
    assert_eq!(applied.len(), 1);

    assert!(state.close_for_exit().is_empty());
}

/// A sign-out mid-batch is `run_action`'s to close, as before: `clear_jobs` must not
/// close the same devices, and a batch that never came back (a panic, a dropped call)
/// must not be closed at some later exit.
#[test]
fn a_sign_out_mid_batch_leaves_the_closing_to_the_dispatch() {
    let state = AppState::new().expect("build state");
    let session = state.job_session();
    let (tracker, batch) = dispatching(&state, 1);
    assert!(tracker.begin_send(1));

    assert!(state.clear_jobs().is_empty());
    let sent = dispatching_job(1, JobState::Running);
    assert!(tracker.report(&sent), "its close is still the dispatch's");
    assert_eq!(
        state.take_over_batch(batch, &session, vec![sent]),
        BatchTakeover::SessionEnded
    );

    drop(dispatching(&state, 1));
    assert!(state.close_for_exit().is_empty());
}

#[test]
fn job_updates_key_on_job_id_not_device_id() {
    let state = AppState::new().expect("build state");
    // Two rows for the SAME device, as happens when batches overlap.
    assert!(state.append_jobs(
        &state.job_session(),
        vec![
            sample_job(1, JobState::Running),
            sample_job(2, JobState::Running),
        ]
    ));

    let applied =
        state.apply_job_updates(&state.job_session(), &[sample_job(2, JobState::Completed)]);
    assert!(applied.contains(&2));
    let jobs = state.jobs_snapshot();
    assert_eq!(jobs[0].state, JobState::Running, "row 1 must be untouched");
    assert_eq!(jobs[1].state, JobState::Completed);
    assert_eq!(state.pending_jobs().1.len(), 1);
}

#[test]
fn job_history_evicts_terminal_rows_before_in_flight_ones() {
    let state = AppState::new().expect("build state");
    // One in-flight row, then enough terminal rows to overflow the cap.
    assert!(state.append_jobs(&state.job_session(), vec![sample_job(0, JobState::Running)]));
    let filler: Vec<JobReport> = (1..=MAX_JOBS as u64)
        .map(|i| sample_job(i, JobState::Completed))
        .collect();
    assert!(state.append_jobs(&state.job_session(), filler));

    let jobs = state.jobs_snapshot();
    assert_eq!(jobs.len(), MAX_JOBS);
    assert!(
        jobs.iter().any(|j| j.id == 0),
        "an in-flight job must never be evicted out from under the poller"
    );
}

#[test]
fn confirm_token_is_single_use_and_bound_to_the_request() {
    let state = AppState::new().expect("build state");
    assert!(state.store_pending_confirm(&state.job_session(), "tok".into(), "hash-a".into()));

    // A token that doesn't match the request it was issued for is refused.
    assert!(!state.consume_confirm_token("tok", "hash-b"));
    // ...and that attempt already consumed the slot, so the correct pair now
    // fails too. Failing closed is the right direction for a dispatch gate.
    assert!(!state.consume_confirm_token("tok", "hash-a"));

    assert!(state.store_pending_confirm(&state.job_session(), "tok2".into(), "hash-a".into()));
    assert!(state.consume_confirm_token("tok2", "hash-a"));
    // Single use: a double-click can't dispatch twice.
    assert!(!state.consume_confirm_token("tok2", "hash-a"));
}

/// The five minutes ran on an `Instant`, which stops while the computer sleeps, so
/// an approval given before the lid closed still dispatched hours later. A clock set
/// back must not refuse a fresh approval, nor keep an old one good.
#[test]
fn an_approval_expires_across_a_sleep_and_ignores_a_clock_set_back() {
    let state = AppState::new().expect("build state");
    let hour = jiff::SignedDuration::from_hours(1);
    let past_ttl = Duration::from_secs(301);
    // Stores an approval, moves its stamp, and reports whether it is still good.
    let approves = |wall: jiff::SignedDuration, monotonic: Duration| {
        assert!(state.store_pending_confirm(&state.job_session(), "tok".into(), "hash-a".into()));
        {
            let mut slot = state.pending_confirm.lock().expect("slot");
            let issued = &mut slot.as_mut().expect("pending").issued_at;
            issued.wall += wall;
            issued.at = issued.at.checked_sub(monotonic).expect("instant underflow");
        }
        state.consume_confirm_token("tok", "hash-a")
    };

    assert!(!approves(-hour, Duration::ZERO), "slept for an hour");
    assert!(approves(hour, Duration::ZERO), "clock set back, just given");
    assert!(
        !approves(hour, past_ttl),
        "clock set back, given too long ago"
    );
}

/// An approval is for one instance. `request_hash` destructures `ActionRequest`
/// exhaustively, but `ActionRequest` has no instance field to hash — and
/// `run_action` re-reads `instance_base_url` from settings *after* consuming the
/// token. So a plan approved against instance A could dispatch against instance B
/// inside the 5-minute window, on devices the operator never saw. Every other
/// cache here is tenant-stamped; the slot that authorizes writes to real devices
/// has to be too.
#[test]
fn a_confirm_token_does_not_survive_an_instance_switch() {
    let state = AppState::new().expect("build state");
    assert!(state.store_pending_confirm(&state.job_session(), "tok".into(), "hash-a".into()));

    // The operator changes instance while the confirmation dialog is open.
    if let Ok(mut settings) = state.settings.lock() {
        settings.instance_base_url = "https://other.ninjarmm.com".into();
    }

    assert!(
        !state.consume_confirm_token("tok", "hash-a"),
        "an approval granted against one instance must not dispatch against another"
    );
}

/// `plan_action` awaits the device inventory and org names before it stores its
/// token. A sign-out and sign-in in that gap — a different operator on the same
/// instance, so the same tenant — used to leave a token stamped for the *new*
/// session, and `run_action`'s re-plan under that session would match its hash.
#[test]
fn a_plan_in_flight_at_sign_out_cannot_store_a_confirm_token() {
    let state = AppState::new().expect("build state");
    let session = state.job_session();

    // The operator signs out (and the next one signs in) while the plan is fetching.
    let _closings = state.clear_jobs();

    assert!(
        !state.store_pending_confirm(&session, "tok".into(), "hash-a".into()),
        "a plan built in the departed session must not be approvable in the next one"
    );
    assert!(!state.consume_confirm_token("tok", "hash-a"));
}

/// The tenant-switch path of the same race: Save replaces the settings, then clears.
/// A plan that started before the switch must not store, even though the stamp it
/// would have read at store time is the new tenant.
#[test]
fn a_plan_in_flight_across_an_instance_switch_cannot_store_a_confirm_token() {
    let state = AppState::new().expect("build state");
    let session = state.job_session();

    state.settings.lock().unwrap().instance_base_url = "https://other.ninjarmm.com".into();
    let _closings = state.clear_jobs();

    assert!(!state.store_pending_confirm(&session, "tok".into(), "hash-a".into()));
    assert!(!state.consume_confirm_token("tok", "hash-a"));
}

/// The epoch only refuses what started before the clear: a plan begun afterwards
/// stores and confirms normally, and the Jobs tab's Clear does not end the session.
#[test]
fn a_plan_started_after_the_clear_is_approvable() {
    let state = AppState::new().expect("build state");
    let _closings = state.clear_jobs();
    let session = state.job_session();
    state.clear_job_history();

    assert!(state.store_pending_confirm(&session, "tok".into(), "hash-a".into()));
    assert!(state.consume_confirm_token("tok", "hash-a"));
}

#[test]
fn the_job_poller_slot_admits_only_one_claimant() {
    let state = AppState::new().expect("build state");
    let claim = state.try_claim_job_poller().expect("first claim");
    assert!(
        state.try_claim_job_poller().is_none(),
        "a second batch must join the running poller, not spawn another"
    );
    // Idle (no jobs recorded), so the claim is released and re-claimable.
    assert!(state.release_job_poller_if_idle(claim).is_none());
    assert!(state.try_claim_job_poller().is_some());
}

/// Dropping the claim on *any* path releases the slot. The flag used to be
/// cleared only inside `release_job_poller_if_idle`, so a panic or a cancelled
/// task leaked it permanently and every later poller returned immediately —
/// silently ending all job polling for the life of the process.
#[test]
fn dropping_the_claim_releases_the_slot() {
    let state = AppState::new().expect("build state");
    {
        let _claim = state.try_claim_job_poller().expect("first claim");
        assert!(state.try_claim_job_poller().is_none(), "held while alive");
    }
    assert!(
        state.try_claim_job_poller().is_some(),
        "an unwound poller must not strand the slot"
    );
}

/// The claim outlives a panic, which is the case a plain `store(false)` at one
/// call site cannot cover.
#[test]
fn a_panicking_poller_still_releases_the_slot() {
    let state = AppState::new().expect("build state");
    let claim = state.try_claim_job_poller().expect("first claim");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _held = claim;
        panic!("advance_job blew up");
    }));
    assert!(result.is_err(), "the panic must actually have happened");
    assert!(
        state.try_claim_job_poller().is_some(),
        "unwinding drops the claim, so the next dispatch can poll"
    );
}

/// The lost-wakeup race: the poller finds its pending set empty and moves to
/// release, but a batch is dispatched in that gap. Its `try_claim` fails because
/// the flag is still set, so if the poller released unconditionally those jobs
/// would never be polled by anyone.
#[test]
fn the_poller_keeps_its_claim_when_work_arrives_during_release() {
    let state = AppState::new().expect("build state");
    let claim = state.try_claim_job_poller().expect("first claim");

    // A batch lands: its jobs are recorded before it tries to claim.
    assert!(state.append_jobs(&state.job_session(), vec![sample_job(1, JobState::Running)]));
    assert!(
        state.try_claim_job_poller().is_none(),
        "the running poller still holds the claim"
    );

    let claim = state
        .release_job_poller_if_idle(claim)
        .expect("an unresolved job must keep the poller alive rather than orphan it");
    assert!(
        state.try_claim_job_poller().is_none(),
        "and the claim must still be held"
    );

    // Once the job settles, the poller may retire.
    let applied =
        state.apply_job_updates(&state.job_session(), &[sample_job(1, JobState::Completed)]);
    assert!(applied.contains(&1));
    assert!(state.release_job_poller_if_idle(claim).is_none());
    assert!(state.try_claim_job_poller().is_some());
}
/// The export and the HTML report hold the whole result for the length of a
/// `spawn_blocking` write. Taking a handle rather than a deep copy is what keeps
/// the result mutex — the same one all three paging commands take — held for a
/// refcount bump instead of an O(rows) copy of a six-figure fleet.
#[test]
fn the_result_handle_shares_rather_than_copies() {
    let state = AppState::new().expect("build state");
    state.store_last_result_if_current(state.begin_query(), sample_result());

    let a = state
        .current_result_handle()
        .expect("not poisoned")
        .expect("cached for this tenant");
    let b = state
        .current_result_handle()
        .expect("not poisoned")
        .expect("cached for this tenant");

    assert!(
        Arc::ptr_eq(&a, &b),
        "two handles must point at the same allocation, not two copies"
    );
}

/// Same tenant check as every other read path: a miss must read as `None`, never
/// as another tenant's rows.
#[test]
fn the_result_handle_is_empty_with_nothing_cached() {
    let state = AppState::new().expect("build state");
    assert!(
        state
            .current_result_handle()
            .expect("not poisoned")
            .is_none()
    );
}

/// The Apply-all preview reads the current-patch cache without ever filling it:
/// a cold family is `None` (the dialog says "unknown"), a warm one is served
/// without a request, and a post-action invalidation takes it away again so the
/// preview never counts patches the last apply may have installed.
#[tokio::test]
async fn the_apply_preview_peek_never_fetches() {
    use crate::model::PatchType;
    let server = patch_feed_server().await;
    let state = AppState::seeded(server.uri());

    assert!(
        state
            .cached_current_patches(PatchType::Os, |_| true)
            .is_none()
    );
    assert_eq!(hits(&server, "/api/v2/queries/os-patches").await, 0);

    state
        .fleet_current_patches(false, true, false, None, None, None)
        .await
        .expect("os fetch");
    let (os, _) = state
        .cached_current_patches(PatchType::Os, |_| true)
        .expect("warm after a query");
    assert_eq!(os.len(), 1);
    assert!(
        state
            .cached_current_patches(PatchType::Software, |_| true)
            .is_none(),
        "the family that was not queried stays cold"
    );
    assert!(
        state
            .cached_current_patches(PatchType::All, |_| true)
            .is_none()
    );
    assert_eq!(hits(&server, "/api/v2/queries/os-patches").await, 1);

    state.invalidate_current_patches();
    assert!(
        state
            .cached_current_patches(PatchType::Os, |_| true)
            .is_none()
    );
}

/// The poller's claimed set: every bound activity id in the store, settled jobs
/// included (they still own their activity).
#[test]
fn claimed_activity_ids_cover_the_whole_store() {
    let state = AppState::new().expect("build state");
    let mut settled = sample_job(1, JobState::Completed);
    settled.activity_id = Some(11);
    let mut running = sample_job(2, JobState::Running);
    running.activity_id = Some(22);
    let unbound = sample_job(3, JobState::Running);
    assert!(state.append_jobs(&state.job_session(), vec![settled, running, unbound]));

    assert_eq!(
        state.claimed_activity_ids(),
        std::collections::HashSet::from([11, 22])
    );
}
