use super::paging::*;
use super::patches::{SlicePlan, SlicePolicy};
use super::*;
use serde_json::json;

use crate::model::{Organization, Patch};

/// The 5xx arm is decided by the replay policy. A read is retried; an acting POST
/// never is, or it could be replayed into a second reboot or script run (the
/// gateway may have failed *after* the job reached the device queue); a cursor page
/// never is either (`a_cursor_page_is_not_retried_on_a_5xx_but_is_on_a_rejection`).
/// 429 and 401 are safe for all three — the request was rejected before it could
/// reach a device or move a cursor.
#[test]
fn a_5xx_is_retried_for_reads_but_never_for_writes() {
    for status in [
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::BAD_GATEWAY,
        StatusCode::SERVICE_UNAVAILABLE,
    ] {
        assert!(
            matches!(
                retry_for(status, ReplaySafety::Idempotent, 0, None),
                Retry::Wait(_)
            ),
            "{status} should be retried for a read"
        );
        assert_eq!(
            retry_for(status, ReplaySafety::ActOnce, 0, None),
            Retry::No,
            "{status} must not replay an action that may already be queued"
        );
    }
}

/// A cursor page is a read, but it moves a server-side position keyed by the
/// cursor's stable name: a 5xx that landed after the backend advanced would answer
/// the replay with the next page. Rejections never reached the handler, so they
/// stay retried in place.
#[test]
fn a_cursor_page_is_not_retried_on_a_5xx_but_is_on_a_rejection() {
    for status in [
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::BAD_GATEWAY,
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::GATEWAY_TIMEOUT,
    ] {
        assert_eq!(
            retry_for(status, ReplaySafety::CursorPage, 0, None),
            Retry::No,
            "{status} must not re-send a cursor the server may have advanced"
        );
    }
    assert_eq!(
        retry_for(
            StatusCode::TOO_MANY_REQUESTS,
            ReplaySafety::CursorPage,
            0,
            Some(7)
        ),
        Retry::Wait(Duration::from_secs(7))
    );
    assert_eq!(
        retry_for(StatusCode::UNAUTHORIZED, ReplaySafety::CursorPage, 0, None),
        Retry::Reauth
    );
}

/// The pagination loop re-reads or restarts a scan on the typed marker, so it has
/// to survive the context `request_page` and its callers layer on top — and so does
/// whether the page was served, which decides between the two.
#[test]
fn the_cursor_replay_marker_survives_added_context() {
    let lost = |served| {
        anyhow::Error::new(std::io::Error::other("timed out"))
            .context(CursorReplayUnsafe {
                why: "the cursor page timed out".into(),
                served,
            })
            .context("software patches")
    };
    let unserved = lost(false);
    assert!(is_cursor_replay_unsafe(&unserved), "{unserved:#}");
    assert!(cursor_page_may_be_unserved(&unserved), "{unserved:#}");
    let served = lost(true);
    assert!(is_cursor_replay_unsafe(&served), "{served:#}");
    assert!(
        !cursor_page_may_be_unserved(&served),
        "a served page is never re-read"
    );
    let refused = anyhow::anyhow!("400 Invalid cursor.");
    assert!(!is_cursor_replay_unsafe(&refused));
    assert!(!cursor_page_may_be_unserved(&refused));
}

#[test]
fn rate_limiting_honors_retry_after_and_applies_to_writes_too() {
    assert_eq!(
        retry_for(
            StatusCode::TOO_MANY_REQUESTS,
            ReplaySafety::ActOnce,
            0,
            Some(30)
        ),
        Retry::Wait(Duration::from_secs(30)),
        "the server's own backoff is honored verbatim — second-guessing it turns \
         a soft rate limit into a hard one"
    );
    // No usable header: fall back rather than hammering.
    assert_eq!(
        retry_for(
            StatusCode::TOO_MANY_REQUESTS,
            ReplaySafety::Idempotent,
            0,
            None
        ),
        Retry::Wait(Duration::from_secs(5))
    );
}

#[test]
fn a_401_forces_a_token_refresh_rather_than_a_plain_retry() {
    assert_eq!(
        retry_for(StatusCode::UNAUTHORIZED, ReplaySafety::ActOnce, 0, None),
        Retry::Reauth
    );
}

/// A client error that is not 401/429 is the server rejecting *what we asked
/// for*; retrying it just repeats the same rejection.
#[test]
fn ordinary_client_errors_and_successes_are_not_retried() {
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::OK,
        StatusCode::NO_CONTENT,
    ] {
        assert_eq!(
            retry_for(status, ReplaySafety::Idempotent, 0, None),
            Retry::No,
            "{status}"
        );
    }
}

#[test]
fn the_retry_budget_is_finite() {
    assert_eq!(
        retry_for(
            StatusCode::TOO_MANY_REQUESTS,
            ReplaySafety::Idempotent,
            MAX_RETRIES,
            Some(1)
        ),
        Retry::No,
        "a server that always 429s must not loop forever"
    );
    assert_eq!(
        retry_for(
            StatusCode::UNAUTHORIZED,
            ReplaySafety::Idempotent,
            MAX_RETRIES,
            None
        ),
        Retry::No
    );
}

/// The body-shape dispatch is a pure function now that the rows deserialize
/// straight into `T`, so the branches that used to be reachable only through a
/// wiremock round trip are asserted directly.
#[test]
fn parse_page_reads_both_pagination_shapes_and_every_empty_form() {
    let array: PageBody<Organization> = parse_page(br#"[{"id":1,"name":"Alpha"}]"#).unwrap();
    let PageBody::Array(rows) = array else {
        panic!("a bare array must decode as the after-paginated shape");
    };
    assert_eq!(rows[0].name, "Alpha");

    let env: PageBody<Organization> =
        parse_page(br#"{"results":[{"id":2,"name":"Beta"}],"cursor":"tok"}"#).unwrap();
    let PageBody::Envelope { results, cursor } = env else {
        panic!("a results/cursor object must decode as the enveloped shape");
    };
    assert_eq!(results[0].name, "Beta");
    assert_eq!(
        next_cursor(cursor.as_ref()).unwrap().map(|c| c.name),
        Some("tok".to_string())
    );

    // 204 is handled before the body is read; these are the on-the-wire forms.
    for empty in [b"".as_slice(), b"   ".as_slice(), b"null".as_slice()] {
        assert!(
            matches!(parse_page::<Organization>(empty).unwrap(), PageBody::Empty),
            "{:?} must read as an empty page",
            String::from_utf8_lossy(empty)
        );
    }

    // Leading whitespace must not change which branch is taken.
    assert!(matches!(
        parse_page::<Organization>(b"\n  [] ").unwrap(),
        PageBody::Array(_)
    ));
}

/// A malformed envelope must fail loudly rather than read as zero rows: the
/// caller cannot tell a truncated fleet from a complete one, and every
/// compliance number derived from it would be silently wrong. The message names
/// the shape that arrived, which is why the check is on the raw slice rather
/// than left to serde's type error.
#[test]
fn parse_page_rejects_a_malformed_envelope_and_a_non_json_body() {
    let err = parse_page::<Organization>(br#"{"results":"not-an-array","cursor":""}"#)
        .expect_err("a non-array `results` must error");
    assert!(err.to_string().contains("was not an array"), "{err}");

    let missing = parse_page::<Organization>(br#"{"cursor":"tok"}"#)
        .expect_err("an envelope with no `results` must error");
    assert!(
        missing.to_string().contains("missing `results`"),
        "{missing}"
    );

    // A proxy's HTML error page reached this path before as a `Value::String`.
    let html = parse_page::<Organization>(b"<html>gateway error</html>")
        .expect_err("a non-JSON body must error");
    assert!(
        html.to_string().contains("unexpected paginated body"),
        "{html}"
    );
}

/// The cursor advance and boundary de-dup read the id off the row itself now.
/// `Patch` genuinely has none — the feeds that carry it are cursor-enveloped —
/// and saying so is what keeps it out of the `after` branch.
#[test]
fn paged_rows_report_the_id_the_after_cursor_advances_by() {
    assert_eq!(
        Organization {
            id: 9,
            name: "Alpha".into()
        }
        .row_id(),
        Some(9)
    );
    // Every `Patch` field is optional, so an empty object is a valid one.
    let patch: Patch = serde_json::from_str("{}").unwrap();
    assert_eq!(patch.row_id(), None);
}

#[test]
fn next_cursor_reads_string() {
    assert_eq!(
        next_cursor(Some(&json!("abc"))).unwrap(),
        Some(PageCursor {
            name: "abc".to_string(),
            offset: None
        })
    );
    assert_eq!(next_cursor(Some(&json!(""))).unwrap(), None);
}

#[test]
fn next_cursor_reads_object_name() {
    let v = json!({ "name": "tok-42", "offset": 500, "count": 500 });
    assert_eq!(
        next_cursor(Some(&v)).unwrap(),
        Some(PageCursor {
            name: "tok-42".to_string(),
            offset: Some(500)
        })
    );
    // An explicitly empty name is a real end-of-pages signal.
    let done = json!({ "name": "", "offset": 1000 });
    assert_eq!(next_cursor(Some(&done)).unwrap(), None);
}

/// The position is what separates an advancing scan from a stalled one, so it
/// has to survive into the value the loop compares. NinjaOne keys the scan
/// server-side by `name` and moves `offset`, so a cursor read as its name alone
/// compares equal on page 2 and stops the fetch there.
#[test]
fn an_object_cursor_carries_its_offset_into_the_progress_check() {
    let page1 = next_cursor(Some(&json!({ "name": "scan-7", "offset": 5000 })))
        .unwrap()
        .expect("a live cursor");
    let page2 = next_cursor(Some(&json!({ "name": "scan-7", "offset": 10000 })))
        .unwrap()
        .expect("a live cursor");
    assert_eq!(page1.name, page2.name, "the handle is stable by design");
    assert_ne!(page1, page2, "an advancing offset must read as progress");

    // A genuinely stalled scan — same handle, same position — must still compare
    // equal, so the loop-prevention guard keeps working.
    let stalled = next_cursor(Some(&json!({ "name": "scan-7", "offset": 5000 })))
        .unwrap()
        .expect("a live cursor");
    assert_eq!(page1, stalled);

    // A bare string has no position to advance, so the name carries it alone.
    let bare = next_cursor(Some(&json!("tok"))).unwrap();
    assert_eq!(bare, next_cursor(Some(&json!("tok"))).unwrap());
    assert_ne!(bare, next_cursor(Some(&json!("tok-2"))).unwrap());
}

#[test]
fn next_cursor_none_when_absent() {
    assert_eq!(next_cursor(None).unwrap(), None);
    assert_eq!(next_cursor(Some(&json!(null))).unwrap(), None);
}

/// A cursor shape this client cannot read is not "finished".
///
/// `next_cursor` is only consulted after a page that returned rows (the
/// caller stops on an empty page first), so treating an unreadable cursor as
/// end-of-pages ended the fetch mid-fleet and handed back a partial result
/// that looked complete — every compliance percentage computed from it would
/// be wrong, with nothing to indicate why. The sibling `results` handling has
/// always bailed loudly on a malformed envelope; this now matches it.
#[test]
fn an_unreadable_cursor_is_an_error_not_a_silent_end_of_pages() {
    for shape in [
        json!({ "offset": 0 }),
        json!({ "name": 42 }),
        json!(7),
        json!([]),
        json!(true),
    ] {
        assert!(
            next_cursor(Some(&shape)).is_err(),
            "cursor {shape} should be reported, not read as end-of-pages"
        );
    }
}

#[tokio::test]
async fn organizations_paginate_across_cursor_envelope() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    // Page 1 (no cursor yet) returns a nested cursor object.
    Mock::given(method("GET"))
        .and(path("/api/v2/organizations"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 1, "name": "Alpha" }],
            "cursor": { "name": "tok-2", "offset": 1, "count": 1 }
        })))
        .mount(&server)
        .await;

    // Page 2 (cursor=tok-2) returns an empty cursor name → stop.
    Mock::given(method("GET"))
        .and(path("/api/v2/organizations"))
        .and(query_param("cursor", "tok-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 2, "name": "Beta" }],
            "cursor": { "name": "" }
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let orgs = client.organizations().await.expect("organizations call");
    let names: Vec<_> = orgs.into_iter().map(|o| o.name).collect();
    assert_eq!(names, vec!["Alpha", "Beta"]);
}

#[tokio::test]
async fn non_array_results_envelope_is_an_error_not_a_truncated_fleet() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // A `results` that isn't an array must fail, not be read as an empty page.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": "not-an-array",
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let err = client
        .fleet_os_patches(None, None, None)
        .await
        .expect_err("a non-array results envelope must error");
    assert!(
        err.to_string().contains("was not an array"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn patch_queries_request_the_reporting_page_size_and_follow_the_cursor() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    // The /queries/* fetchers must request the larger reporting page size.
    // Page 1 (no cursor) returns fewer rows than the requested page size but a
    // live cursor — proving the cursor (not the page length) drives paging, so
    // an API that caps the page below REPORTING_PAGE_SIZE still returns every
    // row instead of stopping after the first short page.
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .and(query_param("pageSize", REPORTING_PAGE_SIZE.to_string()))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 1, "name": "KB1" }],
            "cursor": "tok-2"
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .and(query_param("pageSize", REPORTING_PAGE_SIZE.to_string()))
        .and(query_param("cursor", "tok-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 2, "name": "KB2" }],
            "cursor": ""
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let patches = client
        .fleet_os_patches(None, None, None)
        .await
        .expect("os patches call");
    assert_eq!(
        patches.len(),
        2,
        "must follow the cursor past the first page"
    );
}

/// The whole third-party undercount, in one fixture.
///
/// NinjaOne keys a `/queries/*` scan server-side by a **stable** cursor `name`
/// and advances the `offset` beside it — `cursor` is the only paging parameter
/// the endpoint accepts, so the position cannot travel any other way. Reading
/// that cursor as its name alone made page 2 compare equal to page 1, which
/// tripped the forward-progress guard and returned two pages as if they were the
/// whole feed. Every other cursor fixture in this file changes the name per page,
/// which is exactly why nothing caught it: on a short OS feed the guard is never
/// reached, while a six-figure third-party feed was cut to 2 x `pageSize`.
///
/// The rows are real `DeviceSoftwarePatch` bodies, so this also pins the wire
/// shape: `title` -> `name`, `impact` -> `severity`, and no `kbNumber` anywhere.
#[tokio::test]
async fn a_stable_cursor_name_with_an_advancing_offset_is_progress_not_a_stall() {
    use crate::auth::AuthState;
    use crate::model::software_patch_json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    /// A server whose cursor name never changes, because the scan it names is
    /// server-side state rather than a per-page token.
    struct StableNameCursor {
        served: AtomicUsize,
    }

    impl Respond for StableNameCursor {
        fn respond(&self, _: &Request) -> ResponseTemplate {
            let n = self.served.fetch_add(1, Ordering::SeqCst);
            let cursor = match n {
                // Two live pages, then a terminal empty name.
                0 | 1 => json!({
                    "name": "scan-7",
                    "offset": (n + 1) * 5000,
                    "count": 5000,
                }),
                _ => json!({ "name": "", "offset": 15000 }),
            };
            ResponseTemplate::new(200).set_body_json(json!({
                "results": [software_patch_json(
                    (n + 1) as i64,
                    "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d",
                    "Google Chrome 141.0.7390.55",
                    "RECOMMENDED",
                    "APPROVED",
                )],
                "cursor": cursor,
            }))
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(StableNameCursor {
            served: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let patches = client
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect("software patches call");

    assert_eq!(
        patches.len(),
        3,
        "a stable cursor name whose offset advances must keep paging; \
         stopping at 2 pages is the third-party undercount"
    );
    // The vendor's software keys, through the aliases that are the only ones
    // that bind: `title` and `impact`. No fixture exercised these before.
    assert_eq!(
        patches[0].name.as_deref(),
        Some("Google Chrome 141.0.7390.55")
    );
    assert_eq!(
        patches[0].severity_enum(),
        crate::model::Severity::Recommended
    );
    assert_eq!(patches[0].status.as_deref(), Some("APPROVED"));
    assert_eq!(patches[0].device_id, Some(1));
    // Third-party records carry no KB — the display name is the title alone.
    assert!(patches[0].kb_number.is_none());
}

/// The guard still has to stop a genuinely stalled scan, or an endpoint that
/// echoes its cursor back unchanged loops forever, re-fetching the same rows.
/// It reports rather than returning, because the rows in hand are a partial
/// fleet and every count derived from them would be understated silently.
#[tokio::test]
async fn a_cursor_that_never_advances_is_an_error_not_a_short_read() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "deviceId": 1, "title": "7-Zip 24.09" }],
            "cursor": { "name": "scan-7", "offset": 5000 },
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let err = client
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect_err("a stalled cursor must be reported, not returned as a short read");
    assert!(
        err.to_string().contains("cursor it was handed"),
        "unexpected error: {err}"
    );
}

/// The echo check compared only with the previous cursor, so one that oscillates
/// A -> B -> A never matched it and the scan re-fetched the same two pages forever,
/// growing the row vector without bound. A revisited cursor is the same stall.
#[tokio::test]
async fn a_cursor_that_oscillates_is_an_error_not_an_endless_scan() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // Each page answers once, so a loop that re-requests `scan-a` hits a 404 and
    // fails this test instead of hanging it.
    let page = |next: &str| {
        ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "deviceId": 1, "title": "7-Zip 24.09" }],
            "cursor": next,
        }))
    };
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .and(query_param_is_missing("cursor"))
        .respond_with(page("scan-a"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .and(query_param("cursor", "scan-a"))
        .respond_with(page("scan-b"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .and(query_param("cursor", "scan-b"))
        .respond_with(page("scan-a"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let err = client
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect_err("a revisited cursor must be reported, not paged forever");
    assert!(
        err.to_string().contains("already handed out"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn retries_with_refreshed_token_after_401() {
    use crate::auth::AuthState;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    // The cached (but server-invalidated) token is rejected.
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(header("authorization", "Bearer stale-token"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    // The 401 must drive a refresh that exchanges the refresh token for a new
    // access token (no refresh_token in the response → no keyring write).
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "fresh-token",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;

    // The retry must use the refreshed token, not the stale one.
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(header("authorization", "Bearer fresh-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{ "id": 7 }])))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded_refreshable(
        http.clone(),
        server.uri(),
        "stale-token",
        "refresh-abc",
        "client-1",
    );
    let client = NinjaApiClient::new(http, auth);

    let devices = client.devices(None, None).await.expect("devices call");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].id, 7, "must retry with the refreshed token");
}

#[tokio::test]
async fn devices_send_df_and_bearer_token() {
    use crate::auth::AuthState;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    // Bare-array response exercises the non-envelope branch of get_paginated.
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(query_param("df", "org = 5"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            { "id": 10, "systemName": "srv10", "nodeClass": "WINDOWS_SERVER" }
        ])))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let devices = client
        .devices(Some("org = 5"), None)
        .await
        .expect("devices call");
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].id, 10);
}

#[tokio::test]
async fn devices_detailed_paginates_via_after_cursor() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    // Page 1: a full page (DEFAULT_PAGE_SIZE devices, ids 1..=500), no `after`.
    let page1: Vec<_> = (1..=DEFAULT_PAGE_SIZE as i64)
        .map(|i| json!({ "id": i }))
        .collect();
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(query_param_is_missing("after"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page1))
        .mount(&server)
        .await;

    // Page 2: after=<last id of page 1> returns a short page → stop.
    let page2: Vec<_> = (501..=503).map(|i| json!({ "id": i })).collect();
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(query_param("after", DEFAULT_PAGE_SIZE.to_string()))
        .respond_with(ResponseTemplate::new(200).set_body_json(page2))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let devices = client.devices(None, None).await.expect("devices call");
    assert_eq!(
        devices.len(),
        DEFAULT_PAGE_SIZE as usize + 3,
        "must page past the first 500 instead of stopping"
    );
    assert_eq!(devices.first().unwrap().id, 1);
    assert_eq!(devices.last().unwrap().id, 503);
}

#[tokio::test]
async fn after_pagination_uses_max_id_and_dedupes_boundary() {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;

    // Page 1: a full page whose ids descend (last id = 1, max id = 500). The
    // cursor must advance by the max (500), not the last (1), or an unsorted
    // endpoint would page from the wrong id and re-fetch / drop rows.
    let page1: Vec<_> = (1..=DEFAULT_PAGE_SIZE as i64)
        .rev()
        .map(|i| json!({ "id": i }))
        .collect();
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(query_param_is_missing("after"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page1))
        .mount(&server)
        .await;

    // Page 2 at after=500 re-includes id 500 (inclusive boundary) plus 501/502;
    // the duplicate must be dropped and the short page ends paging.
    let page2 = json!([{ "id": 500 }, { "id": 501 }, { "id": 502 }]);
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .and(query_param("after", "500"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page2))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let devices = client.devices(None, None).await.expect("devices call");
    assert_eq!(
        devices.len(),
        DEFAULT_PAGE_SIZE as usize + 2,
        "boundary row 500 must be de-duplicated"
    );
    let n500 = devices.iter().filter(|d| d.id == 500).count();
    assert_eq!(n500, 1, "id 500 must appear exactly once");
    assert!(devices.iter().any(|d| d.id == 502));
}

/// A client with a timeout short enough that a delayed mock always trips it —
/// cursor pages included, which otherwise get the longer [`CURSOR_PAGE_TIMEOUT`].
fn timing_out_client(server: &wiremock::MockServer) -> NinjaApiClient {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(150))
        .build()
        .expect("build client");
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    NinjaApiClient::new(http, auth).with_cursor_page_timeout(Duration::from_millis(150))
}

/// A cursor page is given [`CURSOR_PAGE_TIMEOUT`] in place of the client's own:
/// NinjaOne moves the scan when it serves a page, so a slow page the client gave up
/// on was a lost one. Here the client allows 150 ms and the cursor page takes 400;
/// the scan completes on that page with no re-read. Every other request keeps the
/// client's limit (`get_timeout_is_replayed`, `post_timeout_is_not_replayed`). Both
/// limits are scaled down from 45 s and 100 s.
#[tokio::test]
async fn a_cursor_page_outlasts_the_client_timeout() {
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .and(query_param("cursor", "scan-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({
                    "results": rows(1),
                    "cursor": { "name": "", "offset": 3, "count": 3 },
                }))
                .set_delay(Duration::from_millis(400)),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": rows(2),
            "cursor": { "name": "scan-1", "offset": 2, "count": 3 },
        })))
        .expect(1)
        .mount(&server)
        .await;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(150))
        .build()
        .expect("build client");
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth).with_cursor_page_timeout(Duration::from_secs(5));

    let patches = client
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect("the slow cursor page is waited for");
    assert_eq!(patches.len(), 3);
    assert_eq!(
        request_cursors(&server).await,
        [None, Some("scan-1".into())],
        "no re-read and no restart"
    );
    server.verify().await;
}

#[tokio::test]
async fn post_timeout_is_not_replayed() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/1/reboot/NORMAL"))
        .respond_with(ResponseTemplate::new(204).set_delay(Duration::from_secs(30)))
        // The whole point: exactly one attempt reaches the server. A replay
        // could reboot the device twice.
        .expect(1)
        .mount(&server)
        .await;

    let err = timing_out_client(&server)
        .device_reboot(1, crate::model::RebootMode::Normal, "patching")
        .await
        .expect_err("a timed-out reboot must surface as an error");
    assert!(
        err.to_string().contains("may already"),
        "the operator must be told the action may have landed, got: {err}"
    );
    assert!(
        is_outcome_unknown(&err),
        "a timed-out acting POST is an unknown outcome, not a rejection: {err}"
    );
}

/// The typed marker, not the message, is what the dispatch site classifies on —
/// so it has to survive whatever context a caller layers on top, and a message
/// that merely mentions the phrase must not count.
#[test]
fn the_outcome_unknown_marker_survives_added_context() {
    let wrapped = anyhow::Error::new(std::io::Error::other("reset"))
        .context(OutcomeUnknown("the connection failed".into()))
        .context("dispatching reboot to srv-1");
    assert!(is_outcome_unknown(&wrapped), "{wrapped:#}");

    let rejected = anyhow::anyhow!("the action may already be queued (said the 400 body)");
    assert!(!is_outcome_unknown(&rejected));
}

/// The connection is accepted, the request read, and the socket closed with no
/// response: the POST reached the server, so it may have been queued. It used to
/// fall to the generic `http send` arm and be reported as a definite failure.
#[tokio::test]
async fn post_connection_lost_in_flight_is_unknown_and_not_replayed() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt as _;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let accepted = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = accepted.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            drop(sock);
        }
    });

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), format!("http://{addr}"), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .device_reboot(1, crate::model::RebootMode::Normal, "patching")
        .await
        .expect_err("a dropped connection must surface");
    assert!(is_outcome_unknown(&err), "{err:#}");
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "never replayed");
}

/// A connect failure never reached the server, so it is a plain failure.
#[tokio::test]
async fn post_connect_failure_is_not_an_unknown_outcome() {
    // Bind then drop, so the port is (almost certainly) refusing connections.
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("bind");
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), format!("http://{addr}"), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .device_patch_scan(1, crate::model::PatchType::Os)
        .await
        .expect_err("nothing is listening");
    assert!(!is_outcome_unknown(&err), "{err:#}");
}

#[test]
fn retry_after_is_capped() {
    assert_eq!(
        retry_for(
            StatusCode::TOO_MANY_REQUESTS,
            ReplaySafety::Idempotent,
            0,
            Some(MAX_RETRY_AFTER_SECS)
        ),
        Retry::Wait(Duration::from_secs(MAX_RETRY_AFTER_SECS))
    );
    assert_eq!(
        retry_for(
            StatusCode::TOO_MANY_REQUESTS,
            ReplaySafety::ActOnce,
            0,
            Some(86_400)
        ),
        Retry::Wait(Duration::from_secs(MAX_RETRY_AFTER_SECS)),
        "a server-controlled header must not park a dispatch for a day"
    );
}

/// The HTTP-date form of `Retry-After` used to fall back to the 5 s default, so a
/// server asking for 30 s was hit again after 5. Both forms are read now, and the
/// date form is held to the same cap.
#[test]
fn retry_after_reads_the_http_date_form_too() {
    let now = jiff::fmt::rfc2822::parse("Fri, 23 Oct 2026 12:00:00 GMT")
        .expect("fixed now")
        .timestamp();
    assert_eq!(parse_retry_after("30", now), Some(30));
    assert_eq!(parse_retry_after(" 7 ", now), Some(7));
    assert_eq!(
        parse_retry_after("Fri, 23 Oct 2026 12:00:30 GMT", now),
        Some(30)
    );
    assert_eq!(
        parse_retry_after(
            "Fri, 23 Oct 2026 12:00:30 GMT",
            now + jiff::SignedDuration::from_millis(500)
        ),
        Some(30),
        "a part second rounds up, so the retry never lands early"
    );
    assert_eq!(
        parse_retry_after("Fri, 23 Oct 2026 12:00:30 +0000", now),
        Some(30),
        "a numeric zone reads like GMT"
    );
    assert_eq!(
        parse_retry_after("Fri, 23 Oct 2026 11:59:00 GMT", now),
        Some(0),
        "a date already past means now"
    );
    assert_eq!(
        parse_retry_after("Sat, 24 Oct 2026 12:00:00 GMT", now),
        Some(MAX_RETRY_AFTER_SECS),
        "a server-controlled date is capped like the seconds form"
    );
    assert_eq!(parse_retry_after("soon", now), None);
}

#[test]
fn the_shared_pause_counts_down_to_none() {
    let now = Instant::now();
    assert_eq!(pause_remaining(None, now), None);
    assert_eq!(
        pause_remaining(Some(now + Duration::from_secs(2)), now),
        Some(Duration::from_secs(2))
    );
    assert_eq!(pause_remaining(Some(now), now), None);
    assert_eq!(
        pause_remaining(Some(now), now + Duration::from_secs(1)),
        None
    );
}

/// A second 429 with a shorter `Retry-After` must not lift the wait the first one
/// asked for, and the guarded clone a dispatch uses must see the same pause.
#[test]
fn a_later_429_never_shortens_the_pause_and_clones_share_it() {
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), "http://unused.invalid".into(), "t");
    let client = NinjaApiClient::new(http, auth);
    client.pause_until(Instant::now() + Duration::from_secs(60));
    client.pause_until(Instant::now() + Duration::from_secs(1));
    assert!(client.pause_left().expect("paused") > Duration::from_secs(50));

    let guarded = client.with_send_guard(Arc::new(|| Ok(())));
    assert!(
        guarded
            .pause_left()
            .expect("the guarded clone is paused too")
            > Duration::from_secs(50)
    );
}

/// Fixed 2/4/8 s delays put every leg that failed together back on the wire
/// together. The jitter only ever lengthens a delay, by at most a quarter.
#[test]
fn backoff_is_jittered_by_at_most_a_quarter() {
    assert_eq!(jittered_backoff(1, 0.0), Duration::from_secs(2));
    assert_eq!(
        jittered_backoff(3, MAX_BACKOFF_JITTER),
        Duration::from_secs(10)
    );
    for attempt in 1..=MAX_RETRIES {
        let base = Duration::from_secs(2u64.pow(attempt as u32));
        let samples: Vec<Duration> = (0..200).map(|_| backoff(attempt)).collect();
        for d in &samples {
            assert!(
                *d >= base && *d <= base.mul_f64(1.0 + MAX_BACKOFF_JITTER),
                "attempt {attempt}: {d:?}"
            );
        }
        assert!(
            samples.iter().any(|d| *d != samples[0]),
            "attempt {attempt}: 200 identical delays are not jitter"
        );
    }
    for _ in 0..200 {
        assert!(rate_limit_jitter() <= Duration::from_millis(MAX_RATE_LIMIT_JITTER_MS));
    }
}

/// Answers `first` to the first request and `rest` to every later one, noting
/// when each arrived.
struct Arrivals {
    at: Arc<Mutex<Vec<Instant>>>,
    first: wiremock::ResponseTemplate,
    rest: wiremock::ResponseTemplate,
}

impl wiremock::Respond for Arrivals {
    fn respond(&self, _: &wiremock::Request) -> wiremock::ResponseTemplate {
        let mut at = self.at.lock().expect("arrivals");
        at.push(Instant::now());
        if at.len() == 1 {
            self.first.clone()
        } else {
            self.rest.clone()
        }
    }
}

/// Waits until a 429 on `client` (or any clone) has set the shared pause.
async fn until_paused(client: &NinjaApiClient) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while client.pause_left().is_none() {
        assert!(Instant::now() < deadline, "no 429 ever paused the client");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A 429 is the tenant's rate limit, but only the request that drew it used to
/// wait while every other leg kept sending. A request started on a clone during
/// the pause — here the guarded clone a dispatch uses — must not reach the server
/// until the pause is over.
#[tokio::test]
async fn a_429_pauses_every_request_the_client_sends() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let a_hits = Arc::new(Mutex::new(Vec::new()));
    let b_hits = Arc::new(Mutex::new(Vec::new()));
    let ok = ResponseTemplate::new(200).set_body_json(json!({}));
    Mock::given(method("GET"))
        .and(path("/api/v2/a"))
        .respond_with(Arrivals {
            at: Arc::clone(&a_hits),
            first: ResponseTemplate::new(429).insert_header("Retry-After", "1"),
            rest: ok.clone(),
        })
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/b"))
        .respond_with(Arrivals {
            at: Arc::clone(&b_hits),
            first: ok.clone(),
            rest: ok,
        })
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);
    let a = {
        let client = client.clone();
        tokio::spawn(async move { client.get_json::<Value>("/a", &[]).await })
    };
    until_paused(&client).await;
    client
        .with_send_guard(Arc::new(|| Ok(())))
        .get_json::<Value>("/b", &[])
        .await
        .expect("B goes through once the pause is over");
    a.await
        .expect("join")
        .expect("A is retried through to success");

    let a_hits = a_hits.lock().expect("arrivals").clone();
    let b_first = b_hits.lock().expect("arrivals")[0];
    assert_eq!(a_hits.len(), 2, "A: the 429, then the retry");
    assert!(
        b_first.duration_since(a_hits[0]) >= Duration::from_secs(1),
        "B reached the server {:?} after A's 429, inside the 1 s it asked for",
        b_first.duration_since(a_hits[0])
    );
    assert!(a_hits[1].duration_since(a_hits[0]) >= Duration::from_secs(1));
}

/// The 429 that exhausts a request's retries still pauses the client. `retry_for`
/// says `No` on the last attempt, and the pause used to be set only on a retry, so
/// the request gave up and its siblings kept sending into the limit the server had
/// just reported.
#[tokio::test]
async fn the_429_that_ends_a_request_still_pauses_its_siblings() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Every request gets a 429: `Retry-After: 0` until the last attempt, then 1 s.
    struct Exhausting(Arc<Mutex<Vec<Instant>>>);
    impl wiremock::Respond for Exhausting {
        fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
            let mut at = self.0.lock().expect("arrivals");
            at.push(Instant::now());
            let wait = if at.len() > MAX_RETRIES as usize {
                "1"
            } else {
                "0"
            };
            ResponseTemplate::new(429).insert_header("Retry-After", wait)
        }
    }

    let server = MockServer::start().await;
    let a_hits = Arc::new(Mutex::new(Vec::new()));
    let b_hits = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("GET"))
        .and(path("/api/v2/a"))
        .respond_with(Exhausting(Arc::clone(&a_hits)))
        .mount(&server)
        .await;
    let ok = ResponseTemplate::new(200).set_body_json(json!({}));
    Mock::given(method("GET"))
        .and(path("/api/v2/b"))
        .respond_with(Arrivals {
            at: Arc::clone(&b_hits),
            first: ok.clone(),
            rest: ok,
        })
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);
    client
        .get_json::<Value>("/a", &[])
        .await
        .expect_err("A runs out of retries");
    let a_hits = a_hits.lock().expect("arrivals").clone();
    assert_eq!(a_hits.len(), MAX_RETRIES as usize + 1);
    assert!(
        client.pause_left().is_some(),
        "the last 429 left the client paused"
    );

    client
        .get_json::<Value>("/b", &[])
        .await
        .expect("B goes through once the pause is over");
    let last_a = *a_hits.last().expect("A's last attempt");
    let b_first = b_hits.lock().expect("arrivals")[0];
    assert!(
        b_first.duration_since(last_a) >= Duration::from_secs(1),
        "B reached the server {:?} after A's final 429, inside the 1 s it asked for",
        b_first.duration_since(last_a)
    );
}

/// The pause releases every waiter at one deadline, so jitter on the deadline alone
/// moved a burst without spreading it. Each request now adds its own once the pause
/// lets it go: six requests parked on one pause reach the server spread out, and
/// none before the deadline.
#[tokio::test]
async fn requests_the_pause_releases_do_not_all_send_at_once() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let hits = Arc::new(Mutex::new(Vec::new()));
    let ok = ResponseTemplate::new(200).set_body_json(json!({}));
    Mock::given(method("GET"))
        .respond_with(Arrivals {
            at: Arc::clone(&hits),
            first: ok.clone(),
            rest: ok,
        })
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);
    let deadline = Instant::now() + Duration::from_millis(200);
    client.pause_until(deadline);

    let requests: Vec<_> = (0..6)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.get_json::<Value>("/a", &[]).await })
        })
        .collect();
    for request in requests {
        request
            .await
            .expect("join")
            .expect("each request goes through after the pause");
    }

    let hits = hits.lock().expect("arrivals").clone();
    assert_eq!(hits.len(), 6);
    assert!(
        hits.iter().all(|at| *at >= deadline),
        "none before the deadline"
    );
    let first = hits.iter().min().expect("a first arrival");
    let last = hits.iter().max().expect("a last arrival");
    // Six draws of up to a second each all landing within 50 ms of one another is
    // a one-in-500,000 event; without the per-request jitter it is every run.
    assert!(
        last.duration_since(*first) >= Duration::from_millis(50),
        "six re-sends within {:?} of one another are one burst",
        last.duration_since(*first)
    );
}

/// A tenant switch during a 429 wait used to send the retry to the old host with
/// the new tenant's freshly refreshed token, and the old host's 401 then
/// invalidated it. The retry is abandoned instead: the old host sees nothing more,
/// the new one sees no refresh, and an action stopped this way is "not sent".
#[tokio::test]
async fn a_tenant_switch_during_a_429_wait_abandons_the_request() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let host_a = MockServer::start().await;
    let host_b = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/a"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "1"))
        .expect(1)
        .mount(&host_a)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/2/patch/os/scan"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "1"))
        .expect(1)
        .mount(&host_a)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), host_a.uri(), "token-a");
    let client = NinjaApiClient::new(http, auth.clone());
    let read = {
        let client = client.clone();
        tokio::spawn(async move { client.get_json::<Value>("/a", &[]).await })
    };
    let action = {
        let client = client.clone();
        tokio::spawn(async move {
            client
                .device_patch_scan(2, crate::model::PatchType::Os)
                .await
        })
    };
    until_paused(&client).await;
    // Both requests have drawn their 429 once the server has seen two.
    let deadline = Instant::now() + Duration::from_secs(5);
    while host_a.received_requests().await.unwrap_or_default().len() < 2 {
        assert!(Instant::now() < deadline, "both requests reach host A once");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    auth.apply_settings(host_b.uri(), Some("client-b".into()), 0, false);

    let read_err = read
        .await
        .expect("join")
        .expect_err("the read is abandoned");
    assert!(crate::auth::is_tenant_moved(&read_err), "{read_err:#}");
    let action_err = action
        .await
        .expect("join")
        .expect_err("the action is not sent");
    assert!(crate::auth::is_tenant_moved(&action_err), "{action_err:#}");
    assert_eq!(
        send_refusal(&action_err),
        Some(SendRefused(NOT_SENT_SESSION_ENDED)),
        "{action_err:#}"
    );
    assert!(!is_outcome_unknown(&action_err), "{action_err:#}");

    host_a.verify().await;
    assert!(
        host_b
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty(),
        "nothing — not even a token refresh — goes to the tenant switched to"
    );
}

/// A resolver that never answers, so the connect budget runs out without any
/// network: an unroutable address can fail fast with "network unreachable" on a
/// CI runner instead of timing out, which would test nothing.
struct NeverResolves(Arc<std::sync::atomic::AtomicUsize>);

impl reqwest::dns::Resolve for NeverResolves {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

/// A connect timeout means no connection was ever made, so an acting POST that
/// hits one is a plain failure: not replayed, and not an unknown outcome that would
/// send the operator to check a device the request never reached.
#[tokio::test]
async fn a_connect_timeout_on_an_acting_post_is_a_plain_failure_and_not_replayed() {
    let lookups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let http = reqwest::Client::builder()
        .no_proxy()
        .dns_resolver(Arc::new(NeverResolves(Arc::clone(&lookups))))
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_secs(10))
        .build()
        .expect("build client");
    let auth = AuthState::seeded(http.clone(), "http://ninja.invalid".into(), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .device_reboot(1, crate::model::RebootMode::Normal, "patching")
        .await
        .expect_err("nothing ever connects");

    let cause = err
        .chain()
        .find_map(|e| e.downcast_ref::<reqwest::Error>())
        .expect("a reqwest error underneath");
    assert!(cause.is_connect() && cause.is_timeout(), "{cause:?}");
    assert!(!is_outcome_unknown(&err), "{err:#}");
    assert_eq!(
        lookups.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "an action is never re-sent on a connect failure"
    );
}

#[tokio::test]
async fn get_timeout_is_replayed() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(30)))
        .mount(&server)
        .await;

    // Reads stay retried; only the acting POSTs changed. This guards against
    // the idempotency fix accidentally disabling retries everywhere.
    let _ = timing_out_client(&server).devices(None, None).await;
    let attempts = server.received_requests().await.unwrap_or_default().len();
    assert!(
        attempts > 1,
        "an idempotent GET must still retry; saw {attempts} attempt(s)"
    );
}

/// A raw HTTP server that answers its `n`th connection with `responses[n]` (the
/// last one once they run out) and then closes it, so a test can cut a response
/// off anywhere — before the headers, or partway through the body. Returns the
/// base URL and the count of connections accepted.
async fn raw_server(responses: Vec<&'static str>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&accepted);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            let response = responses[n.min(responses.len() - 1)];
            let mut buf = [0u8; 8192];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    (format!("http://{addr}"), accepted)
}

/// Headers that promise more body than the connection then delivers.
const CUT_OFF_MID_BODY: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
     Content-Length: 500\r\nConnection: close\r\n\r\n[{\"id\": 1, \"na";
/// The connection closes as soon as the request is read: no status line at all.
const CUT_OFF_BEFORE_HEADERS: &str = "";
const ORGANIZATIONS: &str = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
     Content-Length: 26\r\nConnection: close\r\n\r\n[{\"id\": 1, \"name\": \"A\"}]  ";

/// An `Idempotent` read is asked for again when its connection drops in flight —
/// before the headers, or partway through the body. The body used to be read
/// outside the retry loop, and only a timeout or a connect failure before the
/// headers was retried, so a reset mid-body failed the opening page of a scan, a
/// `/devices-detailed` page, the lookups and the job poll outright.
#[tokio::test]
async fn an_idempotent_read_cut_off_in_flight_is_retried() {
    use std::sync::atomic::Ordering;

    for cut in [CUT_OFF_MID_BODY, CUT_OFF_BEFORE_HEADERS] {
        let (base, accepted) = raw_server(vec![cut, ORGANIZATIONS]).await;
        let http = reqwest::Client::new();
        let auth = AuthState::seeded(http.clone(), base, "test-token");
        let orgs = NinjaApiClient::new(http, auth)
            .organizations()
            .await
            .expect("the read is retried");
        assert_eq!(orgs.len(), 1);
        assert_eq!(accepted.load(Ordering::SeqCst), 2, "one retry");
    }
}

/// The body retry is `Idempotent`-only: an acting POST whose 2xx body is cut off
/// was accepted, so it is an unknown outcome and is sent exactly once.
#[tokio::test]
async fn an_acting_post_cut_off_mid_body_is_unknown_and_not_replayed() {
    use std::sync::atomic::Ordering;

    let (base, accepted) = raw_server(vec![CUT_OFF_MID_BODY]).await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), base, "test-token");
    let err = NinjaApiClient::new(http, auth)
        .device_patch_scan(1, crate::model::PatchType::Os)
        .await
        .expect_err("the body never arrives whole");
    assert!(is_outcome_unknown(&err), "{err:#}");
    assert_eq!(accepted.load(Ordering::SeqCst), 1, "never replayed");
}

/// A blank success body is `Null` whatever its label. Labelled JSON it used to fail
/// as "EOF while parsing", which on an acting POST read as an unknown outcome for a
/// request NinjaOne had simply accepted.
#[tokio::test]
async fn a_blank_body_labelled_json_is_nothing_not_an_error() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/1/patch/os/scan"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(" \n", "application/json"))
        .expect(1)
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    NinjaApiClient::new(http, auth)
        .device_patch_scan(1, crate::model::PatchType::Os)
        .await
        .expect("a blank 200 is an accepted action");
}

/// The request that opens a scan carries no cursor, so there is no server-side
/// position for a replay to skip past: a 5xx there is retried in place as before.
#[tokio::test]
async fn a_5xx_on_the_opening_page_is_retried_in_place() {
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(502))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 1, "kbNumber": "KB1" }],
            "cursor": { "name": "scan", "offset": 1, "count": 2 }
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/os-patches"))
        .and(query_param("cursor", "scan"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [{ "id": 2, "kbNumber": "KB2" }],
            "cursor": { "name": "", "offset": 2, "count": 2 }
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let patches = NinjaApiClient::new(http, auth)
        .fleet_os_patches(None, None, None)
        .await
        .expect("a transient 502 on the opening page is retried");
    assert_eq!(patches.len(), 2);
    assert_eq!(
        request_cursors(&server).await,
        [None, None, Some("scan".into())]
    );
}

#[tokio::test]
async fn post_5xx_is_not_retried() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // A 5xx on an acting POST is ambiguous — the gateway may have failed after
    // the job reached the device queue — so it must stay `ActOnce`. Exactly one
    // attempt may reach the server.
    Mock::given(method("POST"))
        .and(path("/api/v2/device/3/patch/os/apply"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .device_patch_apply(3, crate::model::PatchType::Os)
        .await
        .expect_err("a 5xx on an acting POST must not be replayed");
    assert!(
        is_outcome_unknown(&err),
        "a 5xx on an acting POST may have queued the job, so it is unknown: {err}"
    );
}

/// A 4xx is NinjaOne refusing the request, so nothing was queued and the job is
/// a definite failure — it must not be dressed up as an unknown outcome.
#[tokio::test]
async fn post_4xx_is_a_rejection_not_an_unknown_outcome() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/3/patch/os/apply"))
        .respond_with(ResponseTemplate::new(400).set_body_string("not applicable"))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .device_patch_apply(3, crate::model::PatchType::Os)
        .await
        .expect_err("a 400 must surface");
    assert!(!is_outcome_unknown(&err), "{err}");
}

/// The server said 2xx — the action was accepted — but the body is not what its
/// content type promised. That is not a rejection either.
#[tokio::test]
async fn an_unreadable_2xx_body_on_an_acting_post_is_an_unknown_outcome() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/3/script/run"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("{not json", "application/json"))
        .expect(1)
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .run_script(
            3,
            &crate::api::actions::ScriptRef::Script { id: 1 },
            "",
            "system",
        )
        .await
        .expect_err("an undecodable body must surface");
    assert!(is_outcome_unknown(&err), "{err:#}");
}

/// A success body without a JSON content type: JSON when it parses, nothing when it
/// is blank, a bare token kept as a string, and anything else an error that quotes
/// at most a capped excerpt — never the whole body as a string.
#[test]
fn a_body_not_labelled_json_is_json_a_token_or_an_error() {
    assert_eq!(parse_text_body("").unwrap(), Value::Null);
    assert_eq!(parse_text_body(" \r\n").unwrap(), Value::Null);
    assert_eq!(parse_text_body(r#"{"id": 5}"#).unwrap(), json!({ "id": 5 }));
    assert_eq!(parse_text_body(r#""quoted""#).unwrap(), json!("quoted"));
    assert_eq!(
        parse_text_body(" 0d1e3c8a-6f0b-4b7e-9c51-2a7b8d9e0f11\n").unwrap(),
        json!("0d1e3c8a-6f0b-4b7e-9c51-2a7b8d9e0f11")
    );
    let page = format!("<html>{}</html>", "sign in to continue ".repeat(5_000));
    let too_long = "a".repeat(MAX_BARE_TOKEN + 1);
    for not_json in [page.as_str(), "two words", "<b>x</b>", too_long.as_str()] {
        let err = format!("{:#}", parse_text_body(not_json).expect_err(not_json));
        assert!(err.starts_with("the response was not JSON"), "{err}");
        assert!(err.chars().count() < 600, "{} chars", err.chars().count());
    }
}

/// A proxy's sign-in page answering 200 used to become a `Value::String` and reach
/// the operator whole through serde's "invalid type: string …"; it is an error of a
/// capped length now. On an acting POST it is an unknown outcome — the request may
/// have been accepted — and never the dispatch's series uid, which a short token
/// still is, because some tenants answer `script/run` with the bare uid as text.
#[tokio::test]
async fn a_2xx_page_that_is_not_json_is_a_capped_error_but_a_bare_uid_is_kept() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let page = "<html>sign in to continue</html>".repeat(3_000);
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/roles"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(page.clone(), "text/html"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/3/script/run"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(page, "text/html"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/4/script/run"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("uid-6f1c", "text/plain"))
        .expect(1)
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);

    let err = client.roles().await.expect_err("a page is not a role list");
    assert!(format!("{err:#}").chars().count() < 700, "{err:#}");

    let script = crate::api::actions::ScriptRef::Script { id: 1 };
    let err = client
        .run_script(3, &script, "", "system")
        .await
        .expect_err("a page is no dispatch record");
    assert!(is_outcome_unknown(&err), "{err:#}");
    assert!(format!("{err:#}").chars().count() < 900, "{err:#}");

    let dispatched = client
        .run_script(4, &script, "", "system")
        .await
        .expect("a bare uid is a dispatch");
    assert_eq!(dispatched.series_uid.as_deref(), Some("uid-6f1c"));
}

#[tokio::test]
async fn post_429_is_still_replayed() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    // A 429 is a gateway rejection — the request never reached the device
    // queue, so replaying it cannot double-execute anything.
    Mock::given(method("POST"))
        .and(path("/api/v2/device/2/patch/os/scan"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v2/device/2/patch/os/scan"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    NinjaApiClient::new(http, auth)
        .device_patch_scan(2, crate::model::PatchType::Os)
        .await
        .expect("a 429 must be retried through to success");
}

/// A redirect is never followed. reqwest's default policy re-sends the body on a
/// 307/308, so an acting POST would reach whatever host `Location` named — a
/// second dispatch the operator never confirmed.
#[tokio::test]
async fn an_acting_post_is_not_replayed_to_a_redirect_target() {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let elsewhere = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&elsewhere)
        .await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(307).insert_header(
            "Location",
            format!("{}/elsewhere?sig=secret", elsewhere.uri()),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let http = crate::state::build_http_client().expect("build client");
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .post_action("/device/1/reboot/NORMAL", None)
        .await
        .expect_err("a redirect is an error, not a success");
    assert_redirect_named(&format!("{err:#}"), &elsewhere.uri());
}

/// The token grant shares the client, so a 307 from `/ws/oauth/token` must not
/// re-POST the refresh token (and, for a Web client, the secret) to `Location`.
#[tokio::test]
async fn a_token_grant_is_not_replayed_to_a_redirect_target() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let elsewhere = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&elsewhere)
        .await;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/devices-detailed"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .respond_with(ResponseTemplate::new(307).insert_header(
            "Location",
            format!("{}/ws/oauth/token?sig=secret", elsewhere.uri()),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let http = crate::state::build_http_client().expect("build client");
    let auth = AuthState::seeded_refreshable(
        http.clone(),
        server.uri(),
        "stale-token",
        "refresh-abc",
        "client-1",
    );
    let err = NinjaApiClient::new(http, auth)
        .devices(None, None)
        .await
        .expect_err("a redirected grant is a failed refresh");
    assert_redirect_named(&format!("{err:#}"), &elsewhere.uri());
}

/// Without redirects followed, an Instance that redirects (an old regional host,
/// `http` -> `https`) would fail as a bare 3xx with an empty body. The error names
/// the target's scheme and host and what to change — and never its path or query.
fn assert_redirect_named(err: &str, origin: &str) {
    assert!(err.contains("307"), "{err}");
    assert!(
        err.contains(&format!(
            "NinjaOne redirected to {origin}; set Instance in Settings to that address"
        )),
        "{err}"
    );
    assert!(
        !err.contains("sig=secret"),
        "the Location query leaked: {err}"
    );
    assert!(
        !err.contains("/elsewhere"),
        "the Location path leaked: {err}"
    );
}

/// A scripted `/queries/*` server: one response per request, in order, so a test
/// can state exactly which pages a scan was handed. The row is a software patch
/// built from the vendor's keys; only its count per page matters here. A bare
/// number in the script is answered as that status with no body (and `Retry-After:
/// 0`, so a scripted 429 costs its jitter alone), and a bare string as a 200 whose
/// body is that text verbatim, labelled JSON.
struct ScriptedPages {
    pages: Vec<serde_json::Value>,
    served: std::sync::atomic::AtomicUsize,
}

impl ScriptedPages {
    fn new(pages: Vec<serde_json::Value>) -> Self {
        Self {
            pages,
            served: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl wiremock::Respond for ScriptedPages {
    fn respond(&self, _: &wiremock::Request) -> wiremock::ResponseTemplate {
        let n = self
            .served
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match self.pages.get(n) {
            Some(serde_json::Value::Number(status)) => {
                wiremock::ResponseTemplate::new(status.as_u64().expect("a status") as u16)
                    .insert_header("Retry-After", "0")
            }
            Some(serde_json::Value::String(raw)) => {
                wiremock::ResponseTemplate::new(200).set_body_raw(raw.clone(), "application/json")
            }
            Some(body) => wiremock::ResponseTemplate::new(200).set_body_json(body),
            // Past the script: a loop that keeps asking fails loudly here rather
            // than hanging the test.
            None => wiremock::ResponseTemplate::new(404),
        }
    }
}

fn rows(n: usize) -> serde_json::Value {
    device_rows(0..n as i64)
}

/// One row on each of `devices`, for a test that checks which rows were kept.
fn device_rows(devices: std::ops::Range<i64>) -> serde_json::Value {
    let rows: Vec<_> = devices
        .map(|device| {
            crate::model::software_patch_json(
                device,
                "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d",
                "7-Zip 24.09",
                "RECOMMENDED",
                "APPROVED",
            )
        })
        .collect();
    serde_json::Value::Array(rows)
}

/// Runs one scan against `pages` and returns its result plus the `cursor` each
/// request carried (`None` for a request that opened a scan).
async fn scan_software(pages: Vec<serde_json::Value>) -> (Result<Vec<Patch>>, Vec<Option<String>>) {
    use crate::auth::AuthState;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ScriptedPages::new(pages))
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);
    let result = client.fleet_software_patches_sliced(None, None, None).await;
    (result, request_cursors(&server).await)
}

/// The field case: the cursor announced 6721 rows, the first page held 5000 and the
/// next request answered with none. Taking that as the end ran every rollup on
/// three quarters of the OS feed, and asking the same cursor again was answered
/// `400 Invalid cursor.` So the scan starts over without a cursor, and only the
/// fresh scan's rows are kept.
#[tokio::test]
async fn an_empty_page_short_of_the_announced_count_restarts_the_scan() {
    let (result, cursors) = scan_software(vec![
        json!({ "results": rows(2), "cursor": { "name": "broken", "offset": 2, "count": 3 } }),
        json!({ "results": [], "cursor": { "name": "broken", "offset": 2, "count": 3 } }),
        json!({ "results": rows(2), "cursor": { "name": "fresh", "offset": 2, "count": 3 } }),
        json!({ "results": rows(1), "cursor": { "name": "", "offset": 3, "count": 3 } }),
    ])
    .await;
    assert_eq!(
        result.expect("the restarted scan completes").len(),
        3,
        "the broken scan's rows are dropped, not added to the fresh one's"
    );
    assert_eq!(
        cursors,
        [None, Some("broken".into()), None, Some("fresh".into())],
        "the restart opens a new scan instead of re-sending the broken cursor"
    );
}

/// A scan whose cursor keeps breaking is a stall, reported like the other stalls:
/// the rows in hand are a partial fleet.
#[tokio::test]
async fn an_empty_page_that_keeps_breaking_the_scan_is_an_error() {
    let first =
        json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 3 } });
    let empty = json!({ "results": [], "cursor": { "name": "scan", "offset": 2, "count": 3 } });
    let pages = (0..=SCAN_RESTARTS)
        .flat_map(|_| [first.clone(), empty.clone()])
        .collect();
    let (result, cursors) = scan_software(pages).await;
    let err = result.expect_err("a persistent short read must be reported");
    assert!(
        err.to_string().contains("2 of the 3 rows"),
        "unexpected error: {err}"
    );
    assert_eq!(cursors.len(), 2 * (1 + SCAN_RESTARTS as usize));
}

/// An empty page once every announced row has arrived is the end it always was —
/// no restart, no error — as is one from an endpoint that announces no count.
#[tokio::test]
async fn an_empty_page_at_or_without_an_announced_count_ends_the_scan() {
    let (at_count, requests) = scan_software(vec![
        json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 2 } }),
        json!({ "results": [], "cursor": { "name": "scan", "offset": 2, "count": 2 } }),
    ])
    .await;
    assert_eq!(at_count.expect("ends").len(), 2);
    assert_eq!(requests.len(), 2, "no restart when the count is met");

    let (no_count, requests) = scan_software(vec![
        json!({ "results": rows(2), "cursor": "scan" }),
        json!({ "results": [], "cursor": "scan" }),
    ])
    .await;
    assert_eq!(no_count.expect("ends").len(), 2);
    assert_eq!(requests.len(), 2, "no restart when nothing was announced");
}

/// A terminal cursor under fewer rows than announced is the server ending the scan,
/// which a patch installed mid-scan legitimately produces; it is logged, not failed.
#[tokio::test]
async fn an_exhausted_cursor_short_of_the_count_is_a_warning_not_an_error() {
    let (result, _) = scan_software(vec![json!({
        "results": rows(2),
        "cursor": { "name": "", "offset": 2, "count": 5 },
    })])
    .await;
    assert_eq!(result.expect("the server ended the scan").len(), 2);
}

/// A gateway 502 partway through a long reporting pull must not fail the whole
/// fetch, nor throw away the pages already in hand: the backend may never have
/// served the page, so it is asked for again. The scan ending at exactly its
/// announced count is what proves the re-read returned the lost page rather than
/// the one after it.
#[tokio::test]
async fn a_lost_cursor_page_is_re_read_and_kept_when_the_scan_ends_at_its_count() {
    let (result, cursors) = scan_software(vec![
        json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 3 } }),
        json!(502),
        json!({ "results": rows(1), "cursor": { "name": "", "offset": 3, "count": 3 } }),
    ])
    .await;
    assert_eq!(result.expect("the re-read completes the scan").len(), 3);
    assert_eq!(
        cursors,
        [None, Some("scan".into()), Some("scan".into())],
        "the lost page is asked for again under the same cursor, not by a fresh scan"
    );
}

/// With no announced count nothing could show a skipped page, so a lost page
/// starts the scan over as it always did.
#[tokio::test]
async fn a_lost_cursor_page_without_an_announced_count_restarts_the_scan() {
    let (result, cursors) = scan_software(vec![
        json!({ "results": rows(2), "cursor": "scan" }),
        json!(502),
        json!({ "results": rows(3), "cursor": null }),
    ])
    .await;
    assert_eq!(result.expect("the restarted scan completes").len(), 3);
    assert_eq!(cursors, [None, Some("scan".into()), None]);
}

/// A re-read is tried once. The field has refused a re-sent cursor with
/// `400 Invalid cursor.`, which would otherwise fail the query; it starts the scan
/// over instead, as does losing the re-read itself.
#[tokio::test]
async fn a_re_read_that_fails_restarts_the_scan() {
    for refusal in [400, 502] {
        let (result, cursors) = scan_software(vec![
            json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 3 } }),
            json!(502),
            json!(refusal),
            json!({ "results": rows(3), "cursor": { "name": "", "offset": 3, "count": 3 } }),
        ])
        .await;
        assert_eq!(
            result.expect("the restarted scan completes").len(),
            3,
            "re-read answered {refusal}"
        );
        assert_eq!(
            cursors,
            [None, Some("scan".into()), Some("scan".into()), None],
            "re-read answered {refusal}"
        );
    }
}

/// Re-reads are counted across the whole fetch: past [`PAGE_REREADS`] a lost page
/// starts the scan over, so a server that loses page after page still ends.
#[tokio::test]
async fn re_reads_are_capped_per_fetch() {
    let rereads = usize::from(PAGE_REREADS);
    let count = rereads + 2;
    let cursor = |offset: usize| json!({ "name": "scan", "offset": offset, "count": count });
    let mut pages = vec![json!({ "results": rows(1), "cursor": cursor(1) })];
    for n in 0..rereads {
        pages.push(json!(502));
        pages.push(json!({ "results": rows(1), "cursor": cursor(n + 2) }));
    }
    pages.push(json!(502));
    pages.push(json!({
        "results": rows(count),
        "cursor": { "name": "", "offset": count, "count": count },
    }));
    let (result, cursors) = scan_software(pages).await;
    assert_eq!(result.expect("the restarted scan completes").len(), count);
    let mut expected = vec![None];
    expected.extend(std::iter::repeat_n(
        Some("scan".to_string()),
        2 * rereads + 1,
    ));
    expected.push(None);
    assert_eq!(cursors, expected);
}

/// The device id of every row a scan kept, in order.
fn kept(result: Result<Vec<Patch>>) -> Vec<i64> {
    result
        .expect("the scan completes")
        .iter()
        .filter_map(|p| p.device_id)
        .collect()
}

/// A 429 is refused at the gateway and never moves the cursor, but a run of them
/// longer than one request's retries used to fail the fetch and throw away every
/// page it held. The same page is asked for again instead, and it is not a re-read:
/// a scan the server ends short of its count still stands, as it does without a 429.
#[tokio::test]
async fn a_run_of_429s_keeps_the_pages_already_paged() {
    let scan = |count: usize| async move {
        let mut pages = vec![json!({
            "results": device_rows(0..2),
            "cursor": { "name": "scan", "offset": 2, "count": count },
        })];
        pages.extend(vec![json!(429); usize::from(MAX_RETRIES) + 1]);
        pages.push(json!({
            "results": device_rows(2..4),
            "cursor": { "name": "", "offset": 4, "count": count },
        }));
        scan_software(pages).await
    };
    let (at_count, short) = tokio::join!(scan(4), scan(5));
    for (result, cursors) in [at_count, short] {
        assert_eq!(kept(result), [0, 1, 2, 3], "every row once");
        let mut expected = vec![None];
        expected.extend(vec![Some("scan".to_string()); usize::from(MAX_RETRIES) + 2]);
        assert_eq!(cursors, expected, "the same page, and no fresh scan");
    }
}

/// A tenant that never lifts its limit still ends the fetch, typed as the 429 it is.
/// A 401 spends an attempt without a wait, so each request here is three of those
/// and the 429 that ends it.
#[tokio::test]
async fn a_rate_limit_that_never_lifts_ends_the_fetch() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let requests = usize::from(RATE_LIMIT_RETRIES) + 1;
    let mut pages =
        vec![json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 3 } })];
    for _ in 0..requests {
        pages.extend(vec![json!(401); usize::from(MAX_RETRIES)]);
        pages.push(json!(429));
    }
    pages.push(json!({ "results": rows(1), "cursor": null }));

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "fresh-token",
            "expires_in": 3600
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ScriptedPages::new(pages))
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded_refreshable(
        http.clone(),
        server.uri(),
        "stale-token",
        "refresh-abc",
        "client-1",
    );
    let err = NinjaApiClient::new(http, auth)
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect_err("the budget is spent");
    assert_eq!(status_of(&err), Some(StatusCode::TOO_MANY_REQUESTS));
    let sent = request_cursors(&server)
        .await
        .into_iter()
        .filter(|cursor| cursor.as_deref() == Some("scan"))
        .count();
    assert_eq!(sent, requests * (usize::from(MAX_RETRIES) + 1));
}

/// A 429 on a re-read leaves it a re-read. The answer it finally gets is held to the
/// count (here the server had moved on, so the page it skipped shows), and losing it
/// starts the scan over rather than re-reading the page a second time.
#[tokio::test]
async fn a_429_on_a_re_read_keeps_it_a_re_read() {
    let scan = |answer: Value| async move {
        let mut pages = vec![
            json!({
                "results": device_rows(0..2),
                "cursor": { "name": "scan", "offset": 2, "count": 5 },
            }),
            json!(502),
        ];
        pages.extend(vec![json!(429); usize::from(MAX_RETRIES) + 1]);
        pages.push(answer);
        pages.push(json!({
            "results": device_rows(0..5),
            "cursor": { "name": "", "offset": 5, "count": 5 },
        }));
        scan_software(pages).await
    };
    let next_page = json!({
        "results": device_rows(4..5),
        "cursor": { "name": "", "offset": 5, "count": 5 },
    });
    let (skipped, lost) = tokio::join!(scan(next_page), scan(json!(502)));
    for (result, cursors) in [skipped, lost] {
        assert_eq!(kept(result), [0, 1, 2, 3, 4], "every row once");
        let mut expected = vec![None];
        expected.extend(vec![Some("scan".to_string()); usize::from(MAX_RETRIES) + 3]);
        expected.push(None);
        assert_eq!(cursors, expected);
    }
}

#[test]
fn cursor_count_reads_only_a_non_negative_integer() {
    assert_eq!(cursor_count(Some(&json!({ "count": 6721 }))), Some(6721));
    assert_eq!(cursor_count(Some(&json!({ "count": -1 }))), None);
    assert_eq!(cursor_count(Some(&json!({ "count": "6721" }))), None);
    assert_eq!(cursor_count(Some(&json!({ "name": "scan" }))), None);
    assert_eq!(cursor_count(Some(&json!("scan"))), None);
    assert_eq!(cursor_count(None), None);
}

/// How [`LiveScan`] loses the response to a scan's first cursor page.
#[derive(Clone, Copy)]
enum LostPage {
    /// Answered only after the client has given up.
    TimedOut,
    /// Answered with this gateway error.
    Status(u16),
}

/// The rows every [`LiveScan`] announces in its cursor's `count`.
const LIVE_COUNT: i64 = 6;

/// A `/queries/*` server that keeps each scan's position server-side, keyed by a
/// stable cursor name, the way NinjaOne does. A request with no `cursor` opens scan
/// N (`scan-N`, `count` 6) and serves its first two rows; every cursor request
/// serves the next two and advances the offset *before* answering. The first cursor
/// request of a scan has its response lost — on the first scan only, or on every
/// scan. When `lost_page_served`, that request advanced the scan like any other, so
/// re-sending its cursor is answered with the page after the lost one; otherwise
/// it never reached the backend, and a re-send gets the lost page.
///
/// [`ScriptedPages`] cannot show the bug: it answers by request count, not by
/// where the scan stands, so a replay there gets the very page that was lost.
struct LiveScan {
    lost: LostPage,
    every_scan: bool,
    lost_page_served: bool,
    state: std::sync::Mutex<LiveScanState>,
}

#[derive(Default)]
struct LiveScanState {
    scans: u32,
    offset: i64,
    cursor_pages: u32,
}

impl wiremock::Respond for LiveScan {
    fn respond(&self, req: &wiremock::Request) -> wiremock::ResponseTemplate {
        let mut s = self.state.lock().expect("scan state");
        if req.url.query_pairs().any(|(k, _)| k == "cursor") {
            s.cursor_pages += 1;
        } else {
            s.scans += 1;
            s.offset = 0;
            s.cursor_pages = 0;
        }
        let start = s.offset;
        let end = (start + 2).min(LIVE_COUNT);
        s.offset = end;
        let name = if end < LIVE_COUNT {
            format!("scan-{}", s.scans)
        } else {
            String::new()
        };
        let rows: Vec<_> = (start..end)
            .map(|id| {
                crate::model::software_patch_json(
                    id,
                    "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d",
                    "7-Zip 24.09",
                    "RECOMMENDED",
                    "APPROVED",
                )
            })
            .collect();
        let page = wiremock::ResponseTemplate::new(200).set_body_json(json!({
            "results": rows,
            "cursor": { "name": name, "offset": end, "count": LIVE_COUNT },
        }));
        if s.cursor_pages != 1 || !(self.every_scan || s.scans == 1) {
            return page;
        }
        if !self.lost_page_served {
            s.offset = start;
        }
        match self.lost {
            LostPage::TimedOut => page.set_delay(Duration::from_secs(5)),
            LostPage::Status(code) => wiremock::ResponseTemplate::new(code),
        }
    }
}

/// The `cursor` each request `server` received carried, in order (`None` for a
/// request that opened a scan).
async fn request_cursors(server: &wiremock::MockServer) -> Vec<Option<String>> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "cursor")
                .map(|(_, v)| v.into_owned())
        })
        .collect()
}

/// Runs one software scan against a [`LiveScan`] and returns the device id of
/// every row it kept plus the `cursor` each request carried.
async fn scan_live(
    lost: LostPage,
    every_scan: bool,
    lost_page_served: bool,
) -> (Result<Vec<Option<i64>>>, Vec<Option<String>>) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(LiveScan {
            lost,
            every_scan,
            lost_page_served,
            state: Default::default(),
        })
        .mount(&server)
        .await;
    let result = timing_out_client(&server)
        .fleet_software_patches_sliced(None, None, None)
        .await
        .map(|patches| patches.iter().map(|p| p.device_id).collect());
    (result, request_cursors(&server).await)
}

/// The field case: a cursor page timed out before NinjaOne served it. Re-sending
/// the cursor is answered with the lost page, and the scan keeps every page it had.
#[tokio::test]
async fn a_timed_out_cursor_page_the_server_never_served_is_re_read_in_place() {
    let (result, cursors) = scan_live(LostPage::TimedOut, false, false).await;
    assert_eq!(
        result.expect("the re-read completes the scan"),
        (0..LIVE_COUNT).map(Some).collect::<Vec<_>>()
    );
    assert_eq!(
        cursors,
        [
            None,
            Some("scan-1".into()),
            Some("scan-1".into()),
            Some("scan-1".into())
        ],
        "no fresh scan: the re-read returned the lost page"
    );
}

/// The cursor page's request reached NinjaOne, which advanced the scan, and then
/// the response was lost to the client's timeout. Re-sending the stable cursor name
/// is answered with the *next* page, which the forward-progress guards cannot see;
/// the scan ending short of its announced count does, and it starts over.
#[tokio::test]
async fn a_re_read_that_skipped_the_lost_page_restarts_the_scan() {
    for lost in [LostPage::TimedOut, LostPage::Status(502)] {
        let (result, cursors) = scan_live(lost, false, true).await;
        assert_eq!(
            result.expect("the restarted scan completes"),
            (0..LIVE_COUNT).map(Some).collect::<Vec<_>>(),
            "every row exactly once; the skipped page's scan is dropped"
        );
        assert_eq!(
            cursors,
            [
                None,
                Some("scan-1".into()),
                Some("scan-1".into()),
                None,
                Some("scan-2".into()),
                Some("scan-2".into())
            ],
            "the re-read scan ends short of its count, so a fresh scan replaces it"
        );
    }
}

/// A 2xx whose body cannot be read has still moved the scan on server-side, so it
/// is as lost as a timeout and restarts the scan rather than failing the query.
/// Here the body is cut off partway — not complete JSON — and so is one that is
/// not JSON at all.
#[tokio::test]
async fn an_unreadable_cursor_page_restarts_the_scan() {
    for unreadable in [r#"{"results": [{"deviceId": 1"#, "<html>bad gateway</html>"] {
        let (result, cursors) = scan_software(vec![
            json!({ "results": rows(2), "cursor": { "name": "broken", "offset": 2, "count": 3 } }),
            json!(unreadable),
            json!({ "results": rows(2), "cursor": { "name": "fresh", "offset": 2, "count": 3 } }),
            json!({ "results": rows(1), "cursor": { "name": "", "offset": 3, "count": 3 } }),
        ])
        .await;
        assert_eq!(
            result.expect("the restarted scan completes").len(),
            3,
            "{unreadable}"
        );
        assert_eq!(
            cursors,
            [None, Some("broken".into()), None, Some("fresh".into())],
            "{unreadable}"
        );
    }
}

/// A body that arrived as complete JSON but is not a page — `results` not an array,
/// missing, or a row the model rejects — is the server's deliberate answer: a fresh
/// scan would be handed the same one, so it fails at once instead of re-paging the
/// feed twice to reach the same error.
#[tokio::test]
async fn a_cursor_page_that_is_whole_but_not_a_page_fails_without_a_restart() {
    for not_a_page in [
        json!({ "results": "truncated", "cursor": { "name": "broken", "offset": 4, "count": 3 } }),
        json!({ "cursor": { "name": "broken", "offset": 4, "count": 3 } }),
        json!({ "results": [42], "cursor": null }),
    ] {
        let (result, cursors) = scan_software(vec![
            json!({ "results": rows(2), "cursor": { "name": "broken", "offset": 2, "count": 3 } }),
            not_a_page.clone(),
            json!({ "results": rows(3), "cursor": { "name": "", "offset": 3, "count": 3 } }),
        ])
        .await;
        let err = result.expect_err("a malformed page is an error");
        assert!(!is_cursor_replay_unsafe(&err), "{not_a_page}: {err:#}");
        assert_eq!(
            cursors,
            [None, Some("broken".into())],
            "{not_a_page}: no restart"
        );
    }
}

/// An empty 2xx body under a cursor is an empty page, and short of the announced
/// count it restarts the scan exactly as `{"results": []}` does; it used to end the
/// scan there and report the rows in hand as the whole feed.
#[tokio::test]
async fn an_empty_body_short_of_the_announced_count_restarts_the_scan() {
    let (result, cursors) = scan_software(vec![
        json!({ "results": rows(2), "cursor": { "name": "broken", "offset": 2, "count": 3 } }),
        json!(""),
        json!({ "results": rows(3), "cursor": { "name": "", "offset": 3, "count": 3 } }),
    ])
    .await;
    assert_eq!(result.expect("the restarted scan completes").len(), 3);
    assert_eq!(cursors, [None, Some("broken".into()), None]);

    // At the count it is the end it always was.
    let (result, cursors) = scan_software(vec![
        json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 2 } }),
        json!(""),
    ])
    .await;
    assert_eq!(result.expect("ends").len(), 2);
    assert_eq!(cursors.len(), 2);
}

/// NinjaOne cursors have broken on their own and been refused with
/// `400 Invalid cursor.`. On a first read that used to fail the fetch, while the
/// same refusal of a re-read restarted the scan; now both start it over.
#[tokio::test]
async fn a_cursor_refused_on_a_first_read_restarts_the_scan() {
    let (result, cursors) = scan_software(vec![
        json!({ "results": rows(2), "cursor": { "name": "broken", "offset": 2, "count": 3 } }),
        json!(400),
        json!({ "results": rows(3), "cursor": { "name": "", "offset": 3, "count": 3 } }),
    ])
    .await;
    assert_eq!(result.expect("the restarted scan completes").len(), 3);
    assert_eq!(cursors, [None, Some("broken".into()), None]);

    // Bounded by the shared restart budget like every other broken scan.
    let first =
        json!({ "results": rows(2), "cursor": { "name": "scan", "offset": 2, "count": 3 } });
    let pages = (0..=SCAN_RESTARTS)
        .flat_map(|_| [first.clone(), json!(400)])
        .collect();
    let (result, cursors) = scan_software(pages).await;
    result.expect_err("a cursor refused on every scan is an error");
    assert_eq!(cursors.len(), 2 * (1 + SCAN_RESTARTS as usize));
}

/// A scan that loses a cursor page every time it is opened — and whose re-read
/// skips past it — spends the shared restart budget and is reported like the other
/// stalls, not returned short.
#[tokio::test]
async fn a_cursor_page_lost_on_every_scan_is_an_error_after_the_restart_budget() {
    let (result, cursors) = scan_live(LostPage::TimedOut, true, true).await;
    let err = result.expect_err("a scan that never completes must be reported");
    assert!(
        err.to_string().contains(&format!(
            "after starting the scan over {SCAN_RESTARTS} times"
        )),
        "unexpected error: {err:#}"
    );
    let scans = 1 + SCAN_RESTARTS as usize;
    assert_eq!(
        cursors,
        (1..=scans)
            .flat_map(|n| [None, Some(format!("scan-{n}")), Some(format!("scan-{n}"))])
            .collect::<Vec<_>>(),
        "each scan re-reads its lost page once, ends short, and starts over"
    );
}

/// A `/queries/software-patches` server over a fixed fleet of `(device, location)`
/// rows. It honors `loc` in `df` — or, unless `honors_df`, drops it silently, the way
/// NinjaOne drops a clause it does not honor — pages by `pageSize`, and announces
/// each scan's `count`. With `drifts`, a filtered page loses its first row, as a
/// device moving between locations mid-fetch would. Each `count` is the scan's rows
/// times `count_scale`, which is 1 for an honest server.
struct LocationFeed {
    rows: Vec<(i64, i64)>,
    honors_df: bool,
    drifts: bool,
    count_scale: usize,
}

impl wiremock::Respond for LocationFeed {
    fn respond(&self, req: &wiremock::Request) -> wiremock::ResponseTemplate {
        let param = |key: &str| {
            req.url
                .query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
        };
        let df = param("df");
        let page_size: usize = param("pageSize")
            .expect("pageSize")
            .parse()
            .expect("a size");
        let locations: Option<Vec<i64>> = df.as_deref().filter(|_| self.honors_df).map(|df| {
            df.trim_start_matches("loc")
                .trim_start_matches('=')
                .trim_start_matches(" in (")
                .trim_end_matches(')')
                .split(',')
                .map(|id| id.trim().parse().expect("a location id"))
                .collect()
        });
        let mut rows: Vec<i64> = self
            .rows
            .iter()
            .filter(|(_, loc)| locations.as_ref().is_none_or(|l| l.contains(loc)))
            .map(|&(device, _)| device)
            .collect();
        if self.drifts && df.is_some() && page_size > 1 && !rows.is_empty() {
            rows.remove(0);
        }
        let start: usize = param("cursor").map_or(0, |c| c.parse().expect("an offset"));
        let end = (start + page_size).min(rows.len());
        let results: Vec<_> = rows[start..end]
            .iter()
            .map(|&device| {
                crate::model::software_patch_json(
                    device,
                    "9b1deb4d-3b7d-4bad-9bdd-2b0d7b3dcb6d",
                    "7-Zip 24.09",
                    "RECOMMENDED",
                    "APPROVED",
                )
            })
            .collect();
        let name = if end < rows.len() {
            end.to_string()
        } else {
            String::new()
        };
        wiremock::ResponseTemplate::new(200).set_body_json(json!({
            "results": results,
            "cursor": { "name": name, "offset": end, "count": rows.len() * self.count_scale },
        }))
    }
}

/// What one request to a [`LocationFeed`] asked for.
#[derive(Debug, PartialEq)]
struct FeedRequest {
    df: Option<String>,
    page_size: String,
}

/// A policy that slices any feed, four rows to a slice: the fixtures are a dozen
/// rows, not the twenty thousand the shipped policy starts at.
const TINY_SLICES: SlicePolicy = SlicePolicy {
    min_rows: 1,
    rows_per_slice: 4,
    max_slices: 4,
};

/// What one sliced fetch did: the device id of every row kept (sorted), the rows
/// and total last reported as progress, and every request the server saw.
struct SlicedScan {
    kept: Vec<Option<i64>>,
    progress: usize,
    total: Option<usize>,
    requests: Vec<FeedRequest>,
}

/// Fetches the third-party feed in slices of `inventory` from a [`LocationFeed`]
/// over `feed`, under [`TINY_SLICES`].
async fn scan_sliced(inventory: &[(i64, i64)], feed: LocationFeed) -> SlicedScan {
    scan_sliced_with(TINY_SLICES, None, inventory, feed).await
}

/// [`scan_sliced`] under `policy`, with the feed scoped by `df`.
async fn scan_sliced_with(
    policy: SlicePolicy,
    df: Option<&str>,
    inventory: &[(i64, i64)],
    feed: LocationFeed,
) -> SlicedScan {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(feed)
        .mount(&server)
        .await;
    let devices: Vec<crate::model::Device> = inventory
        .iter()
        .map(|&(id, loc)| {
            serde_json::from_value(json!({ "id": id, "locationId": loc })).expect("device")
        })
        .collect();
    let plan = SlicePlan::from_devices(&devices);
    let last = std::sync::Mutex::new((0, None));
    let progress = |n: usize, total: Option<usize>| {
        *last.lock().expect("progress") = (n, total);
    };
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let mut kept: Vec<_> = NinjaApiClient::new(http, auth)
        .paged_in_slices(
            policy,
            "/queries/software-patches",
            df,
            &[],
            plan.as_ref(),
            Some(&progress),
        )
        .await
        .expect("the fetch completes")
        .iter()
        .map(|p| p.device_id)
        .collect();
    kept.sort_unstable();
    let requests = server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| {
            let param = |key: &str| {
                r.url
                    .query_pairs()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.into_owned())
            };
            FeedRequest {
                df: param("df"),
                page_size: param("pageSize").unwrap_or_default(),
            }
        })
        .collect();
    let (progress, total) = last.into_inner().expect("progress");
    SlicedScan {
        kept,
        progress,
        total,
        requests,
    }
}

/// Six `(device, location)` pairs over three locations.
const THREE_LOCATIONS: [(i64, i64); 6] = [(1, 10), (2, 10), (3, 20), (4, 20), (5, 30), (6, 30)];

/// Two feed rows per device of [`THREE_LOCATIONS`].
fn two_rows_each() -> Vec<(i64, i64)> {
    THREE_LOCATIONS.iter().flat_map(|&d| [d, d]).collect()
}

fn requests_for(requests: &[FeedRequest], page_size: &str) -> Vec<Option<String>> {
    let mut dfs: Vec<_> = requests
        .iter()
        .filter(|r| r.page_size == page_size)
        .map(|r| r.df.clone())
        .collect();
    dfs.sort();
    dfs
}

/// The slices are sized against the whole feed with one-row pages, then paged, and
/// together they are the whole feed: every row once, the progress summed across
/// them, and no whole-feed scan at all.
#[tokio::test]
async fn the_third_party_feed_is_paged_in_location_slices_that_add_up_to_it() {
    let SlicedScan {
        kept,
        progress,
        total,
        requests,
    } = scan_sliced(
        &THREE_LOCATIONS,
        LocationFeed {
            rows: two_rows_each(),
            honors_df: true,
            drifts: false,
            count_scale: 1,
        },
    )
    .await;
    assert_eq!(kept, [1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6].map(Some));
    assert_eq!(
        progress, 12,
        "the slices' progress is reported as one total"
    );
    assert_eq!(total, Some(12), "against the whole feed's size");
    let slices = ["loc=10", "loc=20", "loc=30"].map(|df| Some(df.to_string()));
    let sized: Vec<_> = std::iter::once(None).chain(slices.clone()).collect();
    assert_eq!(
        requests_for(&requests, "1"),
        sized,
        "each slice and the whole are sized"
    );
    assert_eq!(
        requests_for(&requests, &REPORTING_PAGE_SIZE.to_string()),
        slices,
        "only the slices are paged"
    );
}

/// NinjaOne drops a `df` clause it does not honor, so every slice would be the
/// whole feed. The sizes give that away before any slice is paged, and the feed is
/// paged whole instead — each row once, not once per slice.
#[tokio::test]
async fn slices_the_server_does_not_filter_are_never_paged() {
    let SlicedScan {
        kept,
        progress,
        requests,
        ..
    } = scan_sliced(
        &THREE_LOCATIONS,
        LocationFeed {
            rows: two_rows_each(),
            honors_df: false,
            drifts: false,
            count_scale: 1,
        },
    )
    .await;
    assert_eq!(kept.len(), 12);
    assert_eq!(progress, 12);
    assert_eq!(
        requests_for(&requests, &REPORTING_PAGE_SIZE.to_string()),
        [None],
        "one whole-feed scan, no slice scans"
    );
}

/// Rows on a device the inventory does not list sit in no slice. The whole feed
/// counts them and the slices do not, so the feed is paged whole and keeps them.
#[tokio::test]
async fn rows_no_slice_covers_page_the_feed_whole() {
    let mut rows = two_rows_each();
    rows.push((99, 40));
    let SlicedScan { kept, requests, .. } = scan_sliced(
        &THREE_LOCATIONS,
        LocationFeed {
            rows,
            honors_df: true,
            drifts: false,
            count_scale: 1,
        },
    )
    .await;
    assert_eq!(kept.len(), 13);
    assert!(
        kept.contains(&Some(99)),
        "the uncovered device's row is kept"
    );
    assert_eq!(
        requests_for(&requests, &REPORTING_PAGE_SIZE.to_string()),
        [None]
    );
}

/// The slices sized up but paged short — a device moved between them mid-fetch. A
/// total that no longer matches the whole feed's is not trusted; the feed is paged
/// whole.
#[tokio::test]
async fn slices_that_page_a_different_total_page_the_feed_whole() {
    let SlicedScan { kept, requests, .. } = scan_sliced(
        &THREE_LOCATIONS,
        LocationFeed {
            rows: two_rows_each(),
            honors_df: true,
            drifts: true,
            count_scale: 1,
        },
    )
    .await;
    assert_eq!(kept.len(), 12, "the whole feed, not the slices' 9 rows");
    let mut paged = requests_for(&requests, &REPORTING_PAGE_SIZE.to_string());
    paged.retain(Option::is_none);
    assert_eq!(paged, [None], "the slices were paged, then the feed whole");
}

/// Counts that add up but are absurd — a hundred billion times the rows — size
/// nothing. The join used to allocate the announced total before checking it, and
/// an allocation that size aborts the whole app. Now the slices' rows are counted
/// first, fall short of the total, and the feed is paged whole like any mismatch.
#[tokio::test]
async fn an_absurd_announced_count_is_never_allocated() {
    let SlicedScan { kept, requests, .. } = scan_sliced(
        &THREE_LOCATIONS,
        LocationFeed {
            rows: two_rows_each(),
            honors_df: true,
            drifts: false,
            count_scale: 100_000_000_000,
        },
    )
    .await;
    assert_eq!(kept.len(), 12);
    let mut paged = requests_for(&requests, &REPORTING_PAGE_SIZE.to_string());
    paged.retain(Option::is_none);
    assert_eq!(paged, [None], "the slices were paged, then the feed whole");
}

/// A feed too short to be worth slicing costs one sizing request and is then paged
/// in one scan: it used to be sized five times over and paged as four scans, for
/// what is a single page.
#[tokio::test]
async fn a_short_feed_is_sized_once_and_paged_whole() {
    let SlicedScan { kept, requests, .. } = scan_sliced_with(
        SlicePolicy {
            min_rows: 100,
            ..TINY_SLICES
        },
        None,
        &THREE_LOCATIONS,
        LocationFeed {
            rows: two_rows_each(),
            honors_df: true,
            drifts: false,
            count_scale: 1,
        },
    )
    .await;
    assert_eq!(kept.len(), 12);
    assert_eq!(
        requests_for(&requests, "1"),
        [None],
        "only the whole is sized"
    );
    assert_eq!(
        requests_for(&requests, &REPORTING_PAGE_SIZE.to_string()),
        [None]
    );
}

/// A scoped feed is cut the same way: each slice is the caller's own `df` narrowed
/// by a `loc` clause, and they are held to the scoped feed's size. This server
/// drops every `df`, so the slices are sized and then refused; what is asserted is
/// what they asked for.
#[tokio::test]
async fn the_slices_of_a_scoped_feed_keep_its_scope() {
    let SlicedScan { kept, requests, .. } = scan_sliced_with(
        TINY_SLICES,
        Some("org=5"),
        &THREE_LOCATIONS,
        LocationFeed {
            rows: two_rows_each(),
            honors_df: false,
            drifts: false,
            count_scale: 1,
        },
    )
    .await;
    assert_eq!(kept.len(), 12);
    assert_eq!(
        requests_for(&requests, "1"),
        [
            "org=5",
            "org=5 AND loc=10",
            "org=5 AND loc=20",
            "org=5 AND loc=30"
        ]
        .map(|df| Some(df.to_string())),
    );
    assert_eq!(
        requests_for(&requests, &REPORTING_PAGE_SIZE.to_string()),
        [Some("org=5".to_string())],
        "the refused slices are never paged; the scoped feed is, whole"
    );
}

/// A cursor scan reports its announced `count` beside the rows loaded, so the UI
/// can draw how far along the fetch is; the count is taken from the first cursor.
#[tokio::test]
async fn progress_carries_the_cursors_announced_count() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(LocationFeed {
            rows: two_rows_each(),
            honors_df: true,
            drifts: false,
            count_scale: 1,
        })
        .mount(&server)
        .await;
    let seen = std::sync::Mutex::new(Vec::new());
    let progress = |n: usize, total: Option<usize>| seen.lock().expect("seen").push((n, total));
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    NinjaApiClient::new(http, auth)
        .get_paginated_reporting::<crate::model::Patch>(
            "/queries/software-patches",
            &[],
            5,
            Some(&progress),
        )
        .await
        .expect("the scan completes");
    assert_eq!(
        seen.into_inner().expect("seen"),
        [(5, Some(12)), (10, Some(12)), (12, Some(12))]
    );
}

/// A response NinjaOne refused is typed by its status, under the message it always
/// carried, and is put down to a cause the frontend has words for — through any
/// context layered on top. A refusal that names something the operator sent (a 400)
/// has no such cause: its own message is the explanation.
#[tokio::test]
async fn a_refused_request_is_typed_by_its_status_and_put_down_to_a_cause() {
    use crate::error::{ERR_ACCESS, ERR_NETWORK, ERR_RATE_LIMITED, ERR_SERVER};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/roles"))
        .respond_with(ResponseTemplate::new(403).set_body_string("no monitoring scope"))
        .mount(&server)
        .await;
    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let err = NinjaApiClient::new(http, auth)
        .roles()
        .await
        .expect_err("a 403 is a failure")
        .context("loading the lookups");
    assert_eq!(status_of(&err), Some(StatusCode::FORBIDDEN));
    assert_eq!(failure_code(&err), Some(ERR_ACCESS));
    let text = format!("{err:#}");
    assert!(
        text.ends_with("/api/v2/roles failed (403 Forbidden): no monitoring scope"),
        "the message is unchanged: {text}"
    );

    let failed = |status: u16| {
        anyhow::Error::new(HttpFailure {
            status: StatusCode::from_u16(status).expect("a status"),
            message: format!("GET /x failed ({status})"),
        })
    };
    assert_eq!(failure_code(&failed(401)), Some(ERR_ACCESS));
    assert_eq!(failure_code(&failed(429)), Some(ERR_RATE_LIMITED));
    assert_eq!(failure_code(&failed(502)), Some(ERR_SERVER));
    assert_eq!(failure_code(&failed(400)), None, "a rejected filter");
    assert_eq!(failure_code(&failed(404)), None);

    // A page NinjaOne never delivered is NinjaOne failing, however it was lost.
    let lost = anyhow::Error::new(CursorReplayUnsafe {
        why: "the cursor page timed out after it was sent".into(),
        served: false,
    })
    .context("/queries/software-patches lost a cursor page");
    assert_eq!(failure_code(&lost), Some(ERR_SERVER));

    // Nothing listening: the request never got an answer.
    let unreachable = reqwest::Client::new()
        .get("http://127.0.0.1:1/")
        .send()
        .await
        .expect_err("nothing listens on port 1");
    assert_eq!(
        failure_code(&anyhow::Error::new(unreachable).context("http send")),
        Some(ERR_NETWORK)
    );
    assert_eq!(failure_code(&anyhow::anyhow!("not authenticated")), None);
}

/// `releaseDate` arrives under the vendor's own key, beside `timestamp`, and a page
/// where it is null, a string or absent on other rows still decodes whole.
#[tokio::test]
async fn a_page_carrying_release_date_binds_it_apart_from_the_collection_time() {
    use crate::auth::AuthState;
    use crate::model::software_patch_json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let mut dated = software_patch_json(1, "p", "Google Chrome 141", "RECOMMENDED", "APPROVED");
    dated["releaseDate"] = json!(1_700_000_000.0);
    let mut nulled = software_patch_json(2, "p", "Google Chrome 141", "RECOMMENDED", "APPROVED");
    nulled["releaseDate"] = json!(null);
    let mut text = software_patch_json(3, "p", "Google Chrome 141", "RECOMMENDED", "APPROVED");
    text["releaseDate"] = json!("2023-11-14");
    let absent = software_patch_json(4, "p", "Google Chrome 141", "RECOMMENDED", "APPROVED");

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [dated, nulled, text, absent],
            "cursor": { "name": "", "offset": 4 },
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);
    let patches = client
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect("the page decodes whatever releaseDate holds");

    assert_eq!(patches.len(), 4);
    assert_eq!(patches[0].release_timestamp, Some(1_700_000_000.0));
    assert_eq!(patches[0].collected_timestamp, Some(1_750_000_000.0));
    for p in &patches[1..] {
        assert_eq!(p.release_timestamp, None);
        assert_eq!(p.collected_timestamp, Some(1_750_000_000.0));
    }
}

/// `rebootRequired` arrives under the vendor's own key; a null, an unknown string or a
/// wrong type on other rows still decodes the page whole.
#[tokio::test]
async fn a_page_carrying_reboot_required_binds_it_and_survives_bad_values() {
    use crate::auth::AuthState;
    use crate::model::{RebootRequired, software_patch_json};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let with = |device_id: i64, flag: Option<serde_json::Value>| {
        let mut p = software_patch_json(
            device_id,
            "p",
            "Google Chrome 141",
            "RECOMMENDED",
            "APPROVED",
        );
        if let Some(f) = flag {
            p["rebootRequired"] = f;
        }
        p
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v2/queries/software-patches"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "results": [
                with(1, Some(json!("MAYBE"))),
                with(2, Some(json!(null))),
                with(3, Some(json!("SOMETIMES"))),
                with(4, Some(json!(7))),
                with(5, None),
            ],
            "cursor": { "name": "", "offset": 5 },
        })))
        .mount(&server)
        .await;

    let http = reqwest::Client::new();
    let auth = AuthState::seeded(http.clone(), server.uri(), "test-token");
    let client = NinjaApiClient::new(http, auth);
    let patches = client
        .fleet_software_patches_sliced(None, None, None)
        .await
        .expect("the page decodes whatever rebootRequired holds");

    assert_eq!(patches.len(), 5);
    assert_eq!(patches[0].reboot_required, Some(RebootRequired::Maybe));
    assert!(patches[1..].iter().all(|p| p.reboot_required.is_none()));
}
