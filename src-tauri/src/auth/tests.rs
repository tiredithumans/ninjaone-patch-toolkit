use super::*;

/// The pre-tenant-scoping refresh entry is one global name in the shared test
/// keyring: `logout` deletes it and a keyring lookup with no scoped entry adopts it.
/// Tests that touch it take this so they cannot see each other's value.
static LEGACY_REFRESH_ENTRY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A dead grant is the *only* thing that may clear the stored refresh token.
/// Everything else has to leave it alone: clearing on a transient failure is
/// what turned a network blip into a forced interactive sign-in.
#[test]
fn only_invalid_grant_clears_the_stored_credential() {
    use reqwest::StatusCode;

    assert!(refresh_grant_is_dead(
        StatusCode::BAD_REQUEST,
        r#"{"error":"invalid_grant","error_description":"expired"}"#
    ));
    // Case-insensitive per RFC 6749's ABNF being a bare string.
    assert!(refresh_grant_is_dead(
        StatusCode::UNAUTHORIZED,
        r#"{"error":"INVALID_GRANT"}"#
    ));

    // Transient / not-about-this-token: keep the credential.
    assert!(!refresh_grant_is_dead(
        StatusCode::TOO_MANY_REQUESTS,
        r#"{"error":"invalid_grant"}"#,
    ));
    assert!(!refresh_grant_is_dead(
        StatusCode::BAD_GATEWAY,
        "<html>upstream timeout</html>"
    ));
    assert!(!refresh_grant_is_dead(
        StatusCode::INTERNAL_SERVER_ERROR,
        ""
    ));
    // A captive portal answering 400 with HTML must not look like a dead grant.
    assert!(!refresh_grant_is_dead(
        StatusCode::BAD_REQUEST,
        "<html>sign in to the wifi</html>"
    ));
    // A different OAuth error code is not our token's problem.
    assert!(!refresh_grant_is_dead(
        StatusCode::BAD_REQUEST,
        r#"{"error":"invalid_client"}"#
    ));
}

/// RFC 7636 Appendix B test vector.
#[test]
fn pkce_matches_rfc7636_vector() {
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

fn token_response(refresh: Option<&str>) -> TokenResponse {
    TokenResponse {
        access_token: "access".into(),
        refresh_token: refresh.map(str::to_string),
        expires_in: 3600,
        scope: Some("monitoring offline_access".into()),
    }
}

/// The sev-4 case. A tenant switch left the previous tenant's grant in place, so
/// `is_authenticated()` stayed true, the old token went to the new host, and the
/// resulting `invalid_grant` deleted the credential of the tenant switched away
/// from.
#[test]
fn switching_tenant_drops_the_previous_grant() {
    let auth = AuthState::new(
        reqwest::Client::new(),
        "https://us2.example.com".into(),
        11434,
        Some("client-a".into()),
        false,
    );
    auth.store_tokens_blocking(token_response(Some("refresh-a")), auth.grant_stamp(), false)
        .expect("store");
    assert!(auth.is_authenticated());

    let changed = auth.apply_settings(
        "https://eu.example.com".into(),
        Some("client-b".into()),
        11434,
        false,
    );

    assert!(changed, "instance + client id both moved");
    assert!(
        !auth.is_authenticated(),
        "the old tenant's token must not be presented to the new host"
    );
}

/// Changing a non-tenant setting must not sign the operator out.
#[test]
fn a_non_tenant_settings_change_keeps_the_session() {
    let auth = AuthState::new(
        reqwest::Client::new(),
        "https://us2.example.com".into(),
        11434,
        Some("client-a".into()),
        false,
    );
    auth.store_tokens_blocking(token_response(Some("refresh-a")), auth.grant_stamp(), false)
        .expect("store");

    let changed = auth.apply_settings(
        "https://us2.example.com".into(),
        Some("client-a".into()),
        9999,
        true,
    );

    assert!(!changed, "only the port and the scope wish changed");
    assert!(auth.is_authenticated());
}

/// Each tenant's refresh token lives under its own entry, so signing into a
/// second instance cannot overwrite the first one's credential — and switching
/// back finds it again.
#[test]
fn each_tenant_stores_its_refresh_token_separately() {
    let a = tenant_entry(
        KEYRING_REFRESH_PREFIX,
        "https://us2.example.com",
        Some("client-a"),
    );
    let b = tenant_entry(
        KEYRING_REFRESH_PREFIX,
        "https://eu.example.com",
        Some("client-a"),
    );
    let c = tenant_entry(
        KEYRING_REFRESH_PREFIX,
        "https://us2.example.com",
        Some("client-b"),
    );

    assert_ne!(a, b, "a different instance is a different tenant");
    assert_ne!(a, c, "so is a different client id on the same instance");
    assert_eq!(
        a,
        tenant_entry(
            KEYRING_REFRESH_PREFIX,
            "https://us2.example.com/",
            Some("client-a")
        ),
        "a trailing slash is the same tenant"
    );
}

/// An install that predates tenant scoping keeps its sign-in: the global entry is
/// adopted by the configured tenant on first read, then removed.
#[test]
fn a_legacy_global_credential_is_migrated_once() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    save_keyring(LEGACY_KEYRING_USER_REFRESH, "legacy-refresh").expect("seed legacy");

    let got = load_tenant_keyring(
        KEYRING_REFRESH_PREFIX,
        LEGACY_KEYRING_USER_REFRESH,
        "https://migrate.example.com",
        Some("client-m"),
        save_keyring,
    )
    .expect("migrate");

    assert_eq!(got.as_deref(), Some("legacy-refresh"));
    assert_eq!(
        load_keyring(LEGACY_KEYRING_USER_REFRESH).expect("read legacy"),
        None,
        "the global entry is removed once the scoped one is written"
    );
    let scoped = tenant_entry(
        KEYRING_REFRESH_PREFIX,
        "https://migrate.example.com",
        Some("client-m"),
    );
    assert_eq!(
        load_keyring(&scoped).expect("read scoped").as_deref(),
        Some("legacy-refresh")
    );
}

/// RFC 6749 §6 lets a server omit `refresh_token` when it does not rotate the
/// grant. Taking that at face value dropped the token and left the session
/// dependent on a keyring copy that is explicitly allowed not to exist.
#[test]
fn a_non_rotating_refresh_keeps_the_existing_token() {
    let auth = AuthState::new(
        reqwest::Client::new(),
        "https://keep.example.com".into(),
        11434,
        Some("client-k".into()),
        false,
    );
    auth.store_tokens_blocking(
        token_response(Some("original-refresh")),
        auth.grant_stamp(),
        false,
    )
    .expect("first store");

    let set = auth
        .store_tokens_blocking(token_response(None), auth.grant_stamp(), false)
        .expect("second store, server declined to rotate");

    assert_eq!(
        set.refresh_token.as_deref(),
        Some("original-refresh"),
        "a session must not lose its refresh token to a non-rotating response"
    );
}

/// An interactive sign-in is a new grant, possibly by another operator. Carrying
/// the previous session's refresh token over paired the new access token with it,
/// and the keyring kept it for the next launch.
#[test]
fn a_new_sign_in_does_not_inherit_the_previous_refresh_token() {
    // The store below also clears the legacy entry.
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let auth = launched("https://new-session.example.com", "client-new-session");
    let entry = saved_refresh_entry("https://new-session.example.com", "client-new-session");
    auth.store_tokens_blocking(
        token_response(Some("previous-operator")),
        auth.grant_stamp(),
        false,
    )
    .expect("previous session");
    assert_eq!(
        load_keyring(&entry).unwrap().as_deref(),
        Some("previous-operator")
    );

    let set = auth
        .store_tokens_blocking(token_response(None), auth.grant_stamp(), true)
        .expect("interactive sign-in without a refresh token");

    assert_eq!(set.refresh_token, None);
    assert!(
        auth.refresh_grant().unwrap().refresh_token.is_none(),
        "the in-memory session must not keep the previous refresh token"
    );
    assert_eq!(
        load_keyring(&entry).unwrap(),
        None,
        "the keyring must not keep it for the next launch"
    );
}

#[test]
fn token_set_staleness() {
    let fresh = TokenSet {
        access_token: "a".into(),
        refresh_token: None,
        refresh_at: Timestamp::now() + SignedDuration::from_secs(60),
        expires_at: Timestamp::now() + SignedDuration::from_secs(120),
        granted_scope: None,
    };
    assert!(!fresh.is_stale());

    let due = TokenSet {
        refresh_at: Timestamp::now() - SignedDuration::from_secs(1),
        ..fresh
    };
    assert!(due.is_stale());
}

/// `expires_in` is server-controlled. Used unchecked, `0` made every token stale
/// on arrival (a refresh per API call) and a huge value overflowed
/// `Duration::seconds`, which panics.
#[test]
fn a_hostile_expires_in_is_clamped() {
    let now = Timestamp::now();
    // An ordinary hour keeps the five-minute skew.
    assert_eq!(
        refresh_deadline(now, 3600),
        now + SignedDuration::from_secs(3300)
    );
    // Tiny, zero and negative lifetimes still leave a usable window rather than
    // being stale on arrival.
    for tiny in [0, 1, -5, i64::MIN] {
        let at = refresh_deadline(now, tiny);
        assert!(
            at >= now + SignedDuration::from_secs(30),
            "expires_in={tiny} must not make the token stale on arrival"
        );
    }
    // A short-lived token is refreshed halfway through, not after it has expired.
    assert_eq!(
        refresh_deadline(now, 120),
        now + SignedDuration::from_secs(60)
    );
    // Absurd lifetimes are capped at a day and do not panic.
    for huge in [i64::MAX, 10_000_000_000] {
        assert_eq!(
            refresh_deadline(now, huge),
            now + SignedDuration::from_secs(MAX_TOKEN_LIFETIME_SECS - MAX_REFRESH_SKEW_SECS)
        );
    }
}

/// Neither token may be printable through `{:?}` — a tracing field or a test
/// failure message would otherwise carry it.
#[test]
fn debug_output_redacts_tokens() {
    let set = TokenSet {
        access_token: "access-SECRET".into(),
        refresh_token: Some("refresh-SECRET".into()),
        refresh_at: Timestamp::now(),
        expires_at: Timestamp::now(),
        granted_scope: None,
    };
    let response = TokenResponse {
        access_token: "access-SECRET".into(),
        refresh_token: Some("refresh-SECRET".into()),
        expires_in: 3600,
        scope: None,
    };
    for printed in [format!("{set:?}"), format!("{response:?}")] {
        assert!(!printed.contains("SECRET"), "a token leaked through Debug");
        assert!(printed.contains("<redacted>"));
    }
}

fn auth_url_with(scope: &str) -> String {
    build_auth_url(
        "https://us2.ninjarmm.com",
        "client123",
        "http://127.0.0.1:11434",
        "challengeABC",
        "stateXYZ",
        scope,
    )
}

/// The authorize URL is read by NinjaOne byte for byte: reserved characters are
/// escaped in uppercase hex, the unreserved set passes through, and UTF-8 is
/// escaped per byte.
#[test]
fn percent_encode_escapes_everything_but_the_unreserved_set() {
    assert_eq!(
        percent_encode("http://127.0.0.1:8080"),
        "http%3A%2F%2F127.0.0.1%3A8080"
    );
    assert_eq!(percent_encode("AZaz09-_.~"), "AZaz09-_.~");
    assert_eq!(
        percent_encode(" !*()%+&=?#"),
        "%20%21%2A%28%29%25%2B%26%3D%3F%23"
    );
    assert_eq!(percent_encode("é✓"), "%C3%A9%E2%9C%93");
    assert_eq!(percent_encode(""), "");
}

#[test]
fn auth_url_requests_read_only_scope_by_default() {
    let url = auth_url_with(scope_for(false));
    assert!(url.starts_with("https://us2.ninjarmm.com/ws/oauth/authorize?"));
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("code_challenge=challengeABC"));
    assert!(url.contains("response_type=code"));
    // monitoring + offline_access, URL-encoded space.
    assert!(url.contains("scope=monitoring%20offline_access"));
    assert!(
        !url.contains("management"),
        "an install with actions off must never ask for write access"
    );
}

#[test]
fn auth_url_requests_management_when_actions_enabled() {
    let url = auth_url_with(scope_for(true));
    assert!(url.contains("scope=monitoring%20management%20offline_access"));
}

#[test]
fn management_is_matched_as_a_whole_scope_token() {
    assert!(scope_grants_management(
        "monitoring management offline_access"
    ));
    assert!(scope_grants_management("MANAGEMENT"));
    assert!(!scope_grants_management("monitoring offline_access"));
    // A different scope that merely contains the word must not count.
    assert!(!scope_grants_management("management_readonly"));
    assert!(!scope_grants_management(""));
}

/// Builds an unsigned JWT-shaped token whose payload carries `claims`. The
/// signature is irrelevant — `scope_claim_from_jwt` never verifies it.
fn jwt_with(claims: serde_json::Value) -> String {
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("header.{payload}.signature")
}

#[test]
fn granted_scope_falls_back_to_the_jwt_claim() {
    let token = jwt_with(serde_json::json!({ "scope": "monitoring management" }));
    assert_eq!(
        scope_claim_from_jwt(&token).as_deref(),
        Some("monitoring management")
    );

    // `scp`, and the array spelling, are both in the wild.
    let scp = jwt_with(serde_json::json!({ "scp": ["monitoring", "management"] }));
    assert_eq!(
        scope_claim_from_jwt(&scp).as_deref(),
        Some("monitoring management")
    );
}

#[test]
fn opaque_token_yields_unknown_not_false() {
    // An opaque token carries no readable scope. The distinction matters: the
    // UI must not tell the operator their consent was wrong when it simply
    // cannot tell.
    assert_eq!(scope_claim_from_jwt("opaque-token-value"), None);
    assert_eq!(scope_claim_from_jwt(""), None);
    // Well-formed shape, but no scope claim at all.
    assert_eq!(scope_claim_from_jwt(&jwt_with(serde_json::json!({}))), None);
}

#[test]
fn granted_scope_prefers_the_token_response_over_the_claim() {
    let http = reqwest::Client::new();
    let auth = AuthState::new(http, "https://x".into(), 0, None, false);
    // Response says read-only; the token claims management. RFC 6749 §5.1 makes
    // the response authoritative for what was actually granted.
    auth.store_tokens_blocking(
        TokenResponse {
            access_token: jwt_with(serde_json::json!({ "scope": "monitoring management" })),
            refresh_token: None,
            expires_in: 3600,
            scope: Some("monitoring offline_access".into()),
        },
        auth.grant_stamp(),
        false,
    )
    .expect("store");
    assert_eq!(auth.management_grant(), Some(false));
}

#[test]
fn granted_scope_from_token_response_marks_write_enabled() {
    let http = reqwest::Client::new();
    let auth = AuthState::new(http, "https://x".into(), 0, None, true);
    assert_eq!(
        auth.management_grant(),
        None,
        "no token yet means the grant is unknown, not denied"
    );

    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "opaque".into(),
            refresh_token: None,
            expires_in: 3600,
            scope: Some("monitoring management offline_access".into()),
        },
        auth.grant_stamp(),
        false,
    )
    .expect("store");
    assert_eq!(auth.management_grant(), Some(true));
}

/// Drives `wait_for_callback` end-to-end: binds a loopback listener, connects a
/// client, sends a single raw HTTP request line, and returns the parsed result.
async fn drive_callback(request_target: &str) -> CallbackResult {
    drive_callback_with_state(request_target, "xyz").await
}

/// As [`drive_callback`], but lets a test choose the state this flow expects —
/// the listener now filters on it rather than aborting the sign-in on a mismatch.
async fn drive_callback_with_state(
    request_target: &str,
    expected_state: &'static str,
) -> CallbackResult {
    use tokio::net::TcpStream;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { wait_for_callback(listener, expected_state).await });

    let mut client = TcpStream::connect(addr).await.unwrap();
    let req =
        format!("GET {request_target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    client.write_all(req.as_bytes()).await.unwrap();
    // Drain the browser-facing response so the server task finishes cleanly.
    let mut resp = Vec::new();
    let _ = client.read_to_end(&mut resp).await;

    server.await.unwrap().expect("callback parsed")
}

/// The loopback port is an ordinary localhost port: browsers preconnect to it,
/// extensions and scanners probe it. Handling exactly one accept meant the first
/// such connection consumed the sign-in and the real redirect was never read —
/// the documented "hung sign-in" symptom.
#[tokio::test]
async fn a_stray_connection_does_not_consume_the_sign_in() {
    use tokio::net::TcpStream;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { wait_for_callback(listener, "xyz").await });

    // A probe that is not the redirect — no code, no state, no error.
    let mut probe = TcpStream::connect(addr).await.unwrap();
    probe
        .write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut drained = Vec::new();
    let _ = probe.read_to_end(&mut drained).await;
    assert!(
        String::from_utf8_lossy(&drained).contains("404"),
        "a non-callback request should be turned away, not treated as the redirect"
    );

    // The browser then arrives, and must still be served.
    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(
            b"GET /?code=abc123&state=xyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut resp = Vec::new();
    let _ = client.read_to_end(&mut resp).await;

    let r = server.await.unwrap().expect("callback parsed");
    assert_eq!(r.code.as_deref(), Some("abc123"));
    assert_eq!(r.state, "xyz");
}

/// A connection that opens and says nothing must not pin the sign-in: it is
/// abandoned on its own timeout and the wait continues.
#[tokio::test]
async fn a_silent_connection_does_not_pin_the_sign_in() {
    use tokio::net::TcpStream;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { wait_for_callback(listener, "s").await });

    // Connect and immediately drop without sending anything — the read returns
    // 0 bytes, which used to `bail!("empty callback request")` out of the whole
    // sign-in.
    drop(TcpStream::connect(addr).await.unwrap());

    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(
            b"GET /?code=ok&state=s HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut resp = Vec::new();
    let _ = client.read_to_end(&mut resp).await;

    assert_eq!(
        server
            .await
            .unwrap()
            .expect("callback parsed")
            .code
            .as_deref(),
        Some("ok")
    );
}

/// The server has already rotated the grant by the time `store_tokens` runs, so
/// the old refresh token is spent either way. A keyring outage must therefore
/// degrade to "no persistence", not throw away a valid session — the next
/// attempt would otherwise replay a consumed token into `invalid_grant`, which
/// clears the credential and forces an interactive sign-in.
#[test]
fn a_keyring_failure_keeps_the_session_it_just_obtained() {
    let http = reqwest::Client::new();
    let auth = AuthState::new(http, "https://x".into(), 0, None, true);

    // Backed by the in-process test keyring, so the write does land and this
    // asserts the in-memory assignment rather than tolerating either outcome.
    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "fresh-access".into(),
            refresh_token: Some("fresh-refresh".into()),
            expires_in: 3600,
            scope: Some("monitoring management offline_access".into()),
        },
        auth.grant_stamp(),
        false,
    )
    .expect("a keyring problem must not fail the store");

    assert!(
        auth.is_authenticated(),
        "the session must survive a keyring write that did not land"
    );
    assert_eq!(auth.management_grant(), Some(true));
}

/// The keyring failure above must not leave the *previous* operator's token behind
/// either. A new sign-in whose own refresh token could not be saved kept the
/// earlier session's entry on disk, so the next launch restored it and signed the
/// earlier operator back in — the shared-workstation case the `None` arm already
/// closed for a grant that issued no refresh token.
#[test]
fn a_new_sign_in_whose_token_cannot_be_saved_drops_the_previous_operators_token() {
    // The store below also clears the legacy entry.
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let base_url = "https://keyring-refuses.example.com";
    let client_id = "client-keyring-refuses";
    let entry = saved_refresh_entry(base_url, client_id);
    save_keyring(&entry, "previous-operator-refresh").expect("seed the previous session");
    save_keyring(LEGACY_KEYRING_USER_REFRESH, "legacy-refresh").expect("seed the legacy entry");
    test_keyring::refuse_writes_to(&entry);

    let auth = launched(base_url, client_id);
    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "fresh-access".into(),
            refresh_token: Some("fresh-refresh".into()),
            expires_in: 3600,
            scope: Some("monitoring offline_access".into()),
        },
        auth.grant_stamp(),
        true,
    )
    .expect("a keyring problem must not fail the store");

    assert!(
        auth.is_authenticated(),
        "the session it just obtained survives"
    );
    assert_eq!(
        load_keyring(&entry).expect("read"),
        None,
        "the previous operator's token must not outlive a sign-in that could not save its own"
    );
    assert_eq!(
        load_keyring(LEGACY_KEYRING_USER_REFRESH).expect("read legacy"),
        None,
        "nor the pre-tenant-scoping entry, which the next read would otherwise adopt"
    );
}

/// A keyring read fault was not recorded, so every caller queued behind the
/// refresh lock repeated the blocking keyring read in turn: a locked keychain
/// stalled a query's fan-out once per request instead of once.
#[tokio::test]
async fn callers_queued_behind_a_failed_keyring_read_share_its_failure() {
    // Nothing scoped is saved, so the read falls through to the legacy entry.
    let _legacy = LEGACY_REFRESH_ENTRY.lock().await;
    let base_url = "https://keyring-shared-read.example.com";
    let client_id = "client-keyring-shared-read";
    let entry = saved_refresh_entry(base_url, client_id);
    // Nothing saved for this tenant, so the read ends in "not authenticated".
    // Held open long enough for every caller to queue behind it: the in-process
    // keyring otherwise answers before `join!` has polled the second caller, and
    // a caller that arrives after the failure is meant to read for itself.
    test_keyring::slow_reads_of(&entry, std::time::Duration::from_millis(200));
    let auth = launched(base_url, client_id);

    let (a, b, c, d) = tokio::join!(
        auth.access_token(),
        auth.access_token(),
        auth.access_token(),
        auth.access_token(),
    );

    for result in [a, b, c, d] {
        let err = result.expect_err("every queued caller sees the failure");
        assert!(err.to_string().contains("not authenticated"), "{err}");
    }
    assert_eq!(
        test_keyring::reads_of(&entry),
        1,
        "the queued callers share the one read instead of repeating it"
    );
}

/// RFC 6749 §5.1 lets a refresh response omit `scope` when it is unchanged. With
/// an opaque token that read as "unknowable", so `management_grant()` flipped to
/// `None` mid-session and `require_actions_enabled` blocked every write.
#[test]
fn a_refresh_that_omits_scope_keeps_the_granted_scope() {
    let auth = launched("https://scope-keep.example.com", "client-scope-keep");
    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "opaque-1".into(),
            refresh_token: Some("refresh-1".into()),
            expires_in: 3600,
            scope: Some("monitoring management offline_access".into()),
        },
        auth.grant_stamp(),
        true,
    )
    .expect("interactive sign-in");

    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "opaque-2".into(),
            refresh_token: Some("refresh-2".into()),
            expires_in: 3600,
            scope: None,
        },
        auth.grant_stamp(),
        false,
    )
    .expect("refresh that omits scope");

    assert_eq!(auth.management_grant(), Some(true));
}

/// The fallback is for a refresh only: an interactive sign-in may be another
/// operator, and must not inherit the previous session's scope.
#[test]
fn a_new_sign_in_does_not_inherit_the_previous_scope() {
    let auth = launched("https://scope-new.example.com", "client-scope-new");
    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "opaque-1".into(),
            refresh_token: Some("refresh-1".into()),
            expires_in: 3600,
            scope: Some("monitoring management offline_access".into()),
        },
        auth.grant_stamp(),
        false,
    )
    .expect("first session");

    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "opaque-2".into(),
            refresh_token: Some("refresh-2".into()),
            expires_in: 3600,
            scope: None,
        },
        auth.grant_stamp(),
        true,
    )
    .expect("interactive sign-in");

    assert_eq!(auth.management_grant(), None);
}

/// A query fans out many concurrent requests, so a 401 answering the *old*
/// token routinely lands after the single-flight refresh stored a new one.
/// Stamping unconditionally marked the fresh token stale and turned a burst of
/// lagging 401s into a chain of redundant grants.
#[test]
fn a_late_401_does_not_invalidate_a_token_that_replaced_it() {
    let http = reqwest::Client::new();
    let auth = AuthState::new(http, "https://x".into(), 0, None, true);

    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "new-token".into(),
            refresh_token: None,
            expires_in: 3600,
            scope: None,
        },
        auth.grant_stamp(),
        false,
    )
    .expect("store");
    assert!(auth.is_authenticated());

    // The 401 was provoked by the token this one replaced.
    auth.invalidate_access_token("old-token");
    assert!(
        auth.is_authenticated(),
        "a 401 for a superseded token must leave the current one alone"
    );

    // The 401 that really does name the live token still invalidates it.
    auth.invalidate_access_token("new-token");
    assert!(!auth.is_authenticated());
}

#[tokio::test]
async fn callback_extracts_code_and_state() {
    let r = drive_callback("/?code=abc123&state=xyz").await;
    assert_eq!(r.code.as_deref(), Some("abc123"));
    assert_eq!(r.state, "xyz");
    assert!(r.error.is_none());
}

#[tokio::test]
async fn callback_surfaces_provider_error() {
    let r = drive_callback("/?error=access_denied&state=xyz").await;
    assert_eq!(r.error.as_deref(), Some("access_denied"));
    assert!(r.code.is_none());
}

#[tokio::test]
async fn callback_url_decodes_percent_encoded_values() {
    let r = drive_callback_with_state("/?code=a%20b&state=s%2Fx", "s/x").await;
    assert_eq!(r.code.as_deref(), Some("a b"));
    assert_eq!(r.state, "s/x");
}

/// A request carrying only `state` is not the redirect and must not end the
/// wait. It used to satisfy the old "any one of code/state/error" test, so any
/// local process could kill an in-progress sign-in by fetching
/// `http://127.0.0.1:<port>/?state=x` — and the operator was shown
/// "state mismatch — possible CSRF" for what was really a stray request.
#[tokio::test]
async fn a_bare_state_is_not_the_redirect() {
    use tokio::net::TcpStream;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { wait_for_callback(listener, "xyz").await });

    let mut probe = TcpStream::connect(addr).await.unwrap();
    probe
        .write_all(b"GET /?state=xyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut drained = Vec::new();
    let _ = probe.read_to_end(&mut drained).await;
    assert!(
        String::from_utf8_lossy(&drained).contains("404"),
        "a bare state carries no authorization result, so it is not the redirect"
    );

    // The real redirect still lands.
    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(
            b"GET /?code=real&state=xyz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut resp = Vec::new();
    let _ = client.read_to_end(&mut resp).await;

    let r = server.await.unwrap().expect("callback parsed");
    assert_eq!(r.code.as_deref(), Some("real"));
}

/// A `code` whose `state` belongs to some other flow must be ignored rather than
/// aborting this one. Checking state in the listener turns it from an abort into
/// a filter: an attacker who cannot guess the state cannot end the sign-in, which
/// was previously a trivial local denial of service against it.
#[tokio::test]
async fn a_code_with_the_wrong_state_does_not_end_the_wait() {
    use tokio::net::TcpStream;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { wait_for_callback(listener, "expected").await });

    let mut attacker = TcpStream::connect(addr).await.unwrap();
    attacker
        .write_all(
            b"GET /?code=injected&state=wrong HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut drained = Vec::new();
    let _ = attacker.read_to_end(&mut drained).await;
    assert!(
        String::from_utf8_lossy(&drained).contains("404"),
        "a mismatched state is turned away"
    );

    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(
            b"GET /?code=genuine&state=expected HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut resp = Vec::new();
    let _ = client.read_to_end(&mut resp).await;

    let r = server.await.unwrap().expect("callback parsed");
    assert_eq!(
        r.code.as_deref(),
        Some("genuine"),
        "the injected code must never be the one exchanged"
    );
}

#[tokio::test]
async fn callback_decodes_percent_encoded_keys() {
    // A percent-encoded key must still match — form_urlencoded decodes both sides.
    let r = drive_callback("/?%63ode=abc&state=xyz").await;
    assert_eq!(r.code.as_deref(), Some("abc"));
}

#[tokio::test]
async fn callback_decodes_plus_as_space() {
    // x-www-form-urlencoded semantics: `+` is a space (providers send `%2B`
    // for a literal plus, so real flows are unaffected).
    let r = drive_callback("/?code=a+b&state=xyz").await;
    assert_eq!(r.code.as_deref(), Some("a b"));
}

#[tokio::test]
async fn callback_duplicate_keys_last_wins() {
    let r = drive_callback("/?code=first&code=second&state=xyz").await;
    assert_eq!(r.code.as_deref(), Some("second"));
}
/// A refresh takes a round trip and an interactive sign-in waits up to three
/// minutes — ample room for the operator to change instance in Settings. The
/// tokens in hand were issued by the *previous* instance's authorization server,
/// so filing them under the new tenant's keyring entry would hand tenant A's
/// refresh token to tenant B's API host. `state.rs` solved the identical hazard
/// with `QueryToken`; this is the auth-side counterpart.
#[test]
fn tokens_are_discarded_when_the_instance_changes_mid_grant() {
    let auth = AuthState::new(
        reqwest::Client::new(),
        "https://a.example.com".into(),
        11434,
        Some("client-a".into()),
        false,
    );
    let started = auth.grant_stamp();

    // The operator switches instance while the grant is in flight.
    auth.apply_settings(
        "https://b.example.com".into(),
        Some("client-b".into()),
        11434,
        false,
    );

    let err = auth
        .store_tokens_blocking(token_response(Some("refresh-a")), started, false)
        .expect_err("a grant issued by the previous instance must not be stored");
    assert!(
        err.to_string().contains("instance changed"),
        "the message must name the cause: {err}"
    );
    assert!(
        !auth.is_authenticated(),
        "the new tenant must not inherit the old tenant's session"
    );
}

/// A refresh that finishes after a tenant switch has already spent the token saved
/// for the tenant it started under. Dropping its replacement left that spent token
/// on disk, so switching back ended in `invalid_grant` and a forced sign-in.
#[test]
fn a_refresh_that_outlives_a_tenant_switch_saves_the_rotated_token() {
    let (base_a, client_a) = ("https://drift-a.example.com", "client-drift-a");
    let (base_b, client_b) = ("https://drift-b.example.com", "client-drift-b");
    let entry_a = saved_refresh_entry(base_a, client_a);
    let entry_b = saved_refresh_entry(base_b, client_b);
    save_keyring(&entry_a, "spent-refresh").unwrap();
    let auth = launched(base_a, client_a);
    let started = auth.grant_stamp();

    auth.apply_settings(base_b.into(), Some(client_b.into()), 11434, false);
    auth.store_tokens_blocking(
        TokenResponse {
            access_token: "b-access".into(),
            ..token_response(Some("b-refresh"))
        },
        auth.grant_stamp(),
        false,
    )
    .expect("the tenant switched to has a session of its own");

    let err = auth
        .store_tokens_blocking(token_response(Some("rotated-refresh")), started, false)
        .expect_err("the old tenant's access token is never handed out");

    assert!(err.to_string().contains("instance changed"), "{err}");
    assert_eq!(
        load_keyring(&entry_a).unwrap().as_deref(),
        Some("rotated-refresh"),
        "the tenant the refresh started under keeps a working sign-in"
    );
    assert!(
        read_refresh_index(auth.refresh_index)
            .unwrap()
            .contains(&entry_a),
        "and a sign-out can still find it"
    );
    assert_eq!(
        load_keyring(&entry_b).unwrap().as_deref(),
        Some("b-refresh"),
        "the current tenant's saved sign-in is untouched"
    );
    let inner = auth.inner.read().unwrap();
    let tokens = inner.tokens.as_ref().expect("the current session survives");
    assert_eq!(tokens.access_token, "b-access");
    assert_eq!(tokens.refresh_token.as_deref(), Some("b-refresh"));
}

/// The save above is for a refresh in an unbroken session only. After a sign-out it
/// would put back what the sign-out deleted, and an interactive sign-in abandoned by
/// a tenant switch was never the saved one's replacement.
#[test]
fn a_drifted_grant_saves_nothing_after_a_sign_out_or_for_a_new_sign_in() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let base_b = "https://drift-none-b.example.com";
    for (client_a, sign_out, new_session) in [
        ("client-drift-signed-out", true, false),
        ("client-drift-interactive", false, true),
    ] {
        let base_a = "https://drift-none-a.example.com";
        let auth = launched(base_a, client_a);
        let started = auth.grant_stamp();
        auth.apply_settings(base_b.into(), Some(client_a.into()), 11434, false);
        if sign_out {
            auth.logout().expect("sign out");
        }

        auth.store_tokens_blocking(token_response(Some("late")), started, new_session)
            .expect_err("a drifted grant is refused");

        assert_eq!(
            load_keyring(&saved_refresh_entry(base_a, client_a)).unwrap(),
            None,
            "{client_a}"
        );
        assert!(!auth.is_authenticated());
    }
}

/// The stamp must not reject the ordinary case, or every sign-in fails.
#[test]
fn tokens_are_stored_when_the_instance_is_unchanged() {
    let auth = AuthState::new(
        reqwest::Client::new(),
        "https://a.example.com".into(),
        11434,
        Some("client-a".into()),
        false,
    );
    let started = auth.grant_stamp();
    auth.store_tokens_blocking(token_response(Some("refresh-a")), started, false)
        .expect("an unchanged tenant stores normally");
    assert!(auth.is_authenticated());
}

/// Signing out must not report success over a refresh token still on disk: the
/// next `access_token()` would use it to sign the next operator back in as the
/// previous one, which on a shared workstation is the whole threat. A *missing*
/// entry is not a failure, so a second sign-out stays quiet.
#[test]
fn logout_clears_the_session_and_is_idempotent() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let auth = AuthState::new(
        reqwest::Client::new(),
        "https://a.example.com".into(),
        11434,
        Some("client-a".into()),
        false,
    );
    auth.store_tokens_blocking(token_response(Some("refresh-a")), auth.grant_stamp(), false)
        .expect("store");
    assert!(auth.is_authenticated());

    auth.logout().expect("sign out");
    assert!(!auth.is_authenticated());
    auth.logout().expect("signing out twice is not an error");
}
/// The authorize URL's query string carries the anti-CSRF `state`, the PKCE
/// `code_challenge` and the client id. Five analyzers in the 2026-08-20 review
/// converged on the single `debug!` that used to emit it whole — the highest
/// agreement in that run — because `state` is the only value distinguishing the
/// genuine redirect from any other local process hitting the callback port.
#[test]
fn logging_an_authorize_url_drops_everything_secret() {
    let auth_url = "https://app.ninjarmm.com/ws/oauth/authorize?response_type=code\
                    &client_id=abc123&state=super-secret-nonce\
                    &code_challenge=Zm9vYmFy&redirect_uri=http%3A%2F%2F127.0.0.1%3A11434";
    let logged = url_without_query(auth_url);

    assert_eq!(logged, "https://app.ninjarmm.com/ws/oauth/authorize");
    // The failure message names the fragment by position, not by value: echoing
    // the matched text into a panic message is what CodeQL's cleartext-logging
    // query flags, and the list is short enough to find by index.
    for (index, fragment) in [
        "state",
        "super-secret-nonce",
        "code_challenge",
        "Zm9vYmFy",
        "abc123",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            !logged.contains(fragment),
            "authorize-URL fragment #{index} must not reach the log stream"
        );
    }
}

/// A URL with nothing to hide must survive intact, or the log stops being useful.
#[test]
fn a_url_without_a_query_is_unchanged() {
    let plain = "https://app.ninjarmm.com/ws/oauth/authorize";
    assert_eq!(url_without_query(plain), plain);
    assert_eq!(
        url_without_query("https://example.com/path#frag"),
        "https://example.com/path"
    );
}
// --- Session restore, sign-out races, dead grants ---------------------------

/// An `AuthState` pointed at `base_url` with `client_id` and nothing in memory —
/// what a fresh launch looks like.
fn launched(base_url: &str, client_id: &str) -> AuthState {
    AuthState::new(
        reqwest::Client::new(),
        base_url.to_string(),
        11434,
        Some(client_id.to_string()),
        false,
    )
}

fn saved_refresh_entry(base_url: &str, client_id: &str) -> String {
    tenant_entry(KEYRING_REFRESH_PREFIX, base_url, Some(client_id))
}

async fn token_endpoint(
    server: &wiremock::MockServer,
    response: wiremock::ResponseTemplate,
    expected_calls: u64,
) {
    use wiremock::Mock;
    use wiremock::matchers::{method, path};
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .respond_with(response)
        .expect(expected_calls)
        .mount(server)
        .await;
}

/// Waits until the token endpoint has received the grant. A fixed sleep only guesses
/// at that: on a loaded machine the POST took longer than 100 ms to go out, and the
/// test then failed on a request that was still on its way.
async fn until_posted(server: &wiremock::MockServer) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the grant is never POSTed"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

fn granted(access: &str, refresh: &str) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "access_token": access,
        "refresh_token": refresh,
        "expires_in": 3600,
        "scope": "monitoring offline_access",
    }))
}

/// The "signed out on every launch" bug: the access token is in-memory only, so
/// a restart read as unauthenticated even with a working refresh token saved.
/// `auth_status` and `sign_in` both go through `restore_session`.
#[tokio::test]
async fn a_saved_sign_in_is_reused_after_a_restart() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(&server, granted("restored-access", "rotated-refresh"), 1).await;
    let base = server.uri();
    save_keyring(
        &saved_refresh_entry(&base, "client-restore"),
        "saved-refresh",
    )
    .unwrap();

    let auth = launched(&base, "client-restore");
    assert!(!auth.is_authenticated(), "nothing is in memory at launch");

    assert!(auth.restore_session().await);
    assert!(auth.is_authenticated());
    assert_eq!(auth.access_token().await.unwrap(), "restored-access");
    assert_eq!(
        load_keyring(&saved_refresh_entry(&base, "client-restore"))
            .unwrap()
            .as_deref(),
        Some("rotated-refresh"),
        "the rotated refresh token replaces the spent one"
    );
}

/// With nothing saved there is nothing to try: no request, and a plain "not
/// signed in" rather than an error.
#[tokio::test]
async fn restoring_with_nothing_saved_is_quietly_signed_out() {
    let _legacy = LEGACY_REFRESH_ENTRY.lock().await;
    let server = wiremock::MockServer::start().await;
    token_endpoint(&server, granted("never", "never"), 0).await;

    let auth = launched(&server.uri(), "client-nothing-saved");
    assert!(!auth.restore_session().await);
    assert!(!auth.is_authenticated());
}

/// A saved credential the server rejects as `invalid_grant` reads as signed out,
/// and is deleted so the next launch does not retry it.
#[tokio::test]
async fn a_dead_saved_sign_in_reads_as_signed_out() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(
        &server,
        wiremock::ResponseTemplate::new(400)
            .set_body_json(serde_json::json!({ "error": "invalid_grant" })),
        1,
    )
    .await;
    let base = server.uri();
    let entry = saved_refresh_entry(&base, "client-dead");
    save_keyring(&entry, "revoked-refresh").unwrap();

    let auth = launched(&base, "client-dead");
    assert!(!auth.restore_session().await);
    assert_eq!(load_keyring(&entry).unwrap(), None);
}

/// Sign-out used to be undoable: a refresh already in flight carried the same
/// tenant, so when its response landed it stored the tokens in memory *and* wrote
/// the refresh token back to the keyring `logout` had just cleared.
#[tokio::test]
async fn a_refresh_in_flight_cannot_undo_a_sign_out() {
    let _legacy = LEGACY_REFRESH_ENTRY.lock().await;
    let server = wiremock::MockServer::start().await;
    token_endpoint(
        &server,
        granted("late-access", "late-refresh").set_delay(std::time::Duration::from_millis(300)),
        1,
    )
    .await;
    let base = server.uri();
    let entry = saved_refresh_entry(&base, "client-signout");
    save_keyring(&entry, "saved-refresh").unwrap();

    let auth = launched(&base, "client-signout");
    let in_flight = {
        let auth = auth.clone();
        tokio::spawn(async move { auth.access_token().await })
    };
    // Let the request reach the (delayed) token endpoint, then sign out.
    until_posted(&server).await;
    auth.logout_async().await.expect("sign out");

    let result = in_flight.await.expect("join");
    assert!(result.is_err(), "the stale grant must be refused");
    assert!(!auth.is_authenticated(), "the sign-out must stick");
    assert_eq!(
        load_keyring(&entry).unwrap(),
        None,
        "the keyring must not get the refresh token back"
    );
}

/// The same race without the network: a grant stamped before the sign-out is
/// refused at the store.
#[test]
fn a_grant_started_before_sign_out_is_not_stored() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let auth = launched("https://signout.example.com", "client-stamp");
    let started = auth.grant_stamp();
    auth.logout().expect("sign out");

    let err = auth
        .store_tokens_blocking(token_response(Some("late-refresh")), started, false)
        .expect_err("a pre-sign-out grant must be refused");
    assert!(err.to_string().contains("signed out"), "{err}");
    assert!(!auth.is_authenticated());
    assert_eq!(
        load_keyring(&saved_refresh_entry(
            "https://signout.example.com",
            "client-stamp"
        ))
        .unwrap(),
        None
    );
}

/// A completed interactive sign-in starts a new session, so a refresh begun
/// before it cannot overwrite (or, on `invalid_grant`, delete) its credential.
#[test]
fn an_interactive_sign_in_supersedes_an_older_refresh() {
    let auth = launched("https://supersede.example.com", "client-supersede");
    let refresh_started = auth.grant_stamp();

    auth.store_tokens_blocking(
        token_response(Some("interactive")),
        auth.grant_stamp(),
        true,
    )
    .expect("interactive sign-in");

    assert!(
        auth.store_tokens_blocking(
            token_response(Some("stale")),
            refresh_started.clone(),
            false
        )
        .is_err()
    );
    assert!(!auth.discard_dead_grant(&refresh_started, "stale"));
    assert!(auth.is_authenticated(), "the newer session survives");
    assert_eq!(
        load_keyring(&saved_refresh_entry(
            "https://supersede.example.com",
            "client-supersede"
        ))
        .unwrap()
        .as_deref(),
        Some("interactive")
    );
}

/// A refresh that outlives a tenant switch and then fails with `invalid_grant`
/// used to delete the credential of whichever tenant was configured *now* — the
/// one the operator had just switched to — and leave the dead one in place.
#[tokio::test]
async fn a_dead_grant_deletes_the_tenant_it_started_under() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(
        &server,
        wiremock::ResponseTemplate::new(400)
            .set_body_json(serde_json::json!({ "error": "invalid_grant" }))
            .set_delay(std::time::Duration::from_millis(300)),
        1,
    )
    .await;
    let base_a = server.uri();
    let entry_a = saved_refresh_entry(&base_a, "client-switch-a");
    let base_b = "https://switched-to.example.com";
    let entry_b = saved_refresh_entry(base_b, "client-switch-b");
    save_keyring(&entry_a, "dead-refresh").unwrap();
    save_keyring(&entry_b, "live-refresh").unwrap();

    let auth = launched(&base_a, "client-switch-a");
    let in_flight = {
        let auth = auth.clone();
        tokio::spawn(async move { auth.access_token().await })
    };
    until_posted(&server).await;
    auth.apply_settings(base_b.into(), Some("client-switch-b".into()), 11434, false);

    assert!(in_flight.await.expect("join").is_err());
    assert_eq!(
        load_keyring(&entry_a).unwrap(),
        None,
        "the dead grant's own entry is the one removed"
    );
    assert_eq!(
        load_keyring(&entry_b).unwrap().as_deref(),
        Some("live-refresh"),
        "the tenant switched to keeps its sign-in"
    );
}

/// Answers `invalid_grant` for `dead` and grants anything else, as a server that has
/// rotated `dead` away does.
async fn rotated_away(server: &wiremock::MockServer, dead: &str) {
    use wiremock::Mock;
    use wiremock::matchers::{body_string_contains, method, path};
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .and(body_string_contains(format!("refresh_token={dead}")))
        .respond_with(
            wiremock::ResponseTemplate::new(400)
                .set_body_json(serde_json::json!({ "error": "invalid_grant" }))
                .set_delay(std::time::Duration::from_millis(200)),
        )
        .expect(1)
        .mount(server)
        .await;
}

/// A second copy of the app shares the keyring, so the token the server refused may
/// already have been replaced there. Deleting the entry unread cost both copies a
/// sign-in that worked.
#[tokio::test]
async fn a_dead_grant_leaves_a_sign_in_another_copy_renewed() {
    let server = wiremock::MockServer::start().await;
    rotated_away(&server, "spent-refresh").await;
    token_endpoint(&server, granted("renewed-access", "rotated-again"), 1).await;
    let base = server.uri();
    let client_id = "client-two-copies";
    let entry = saved_refresh_entry(&base, client_id);
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        base,
        "expired-access",
        "spent-refresh",
        client_id,
    );
    save_keyring(&entry, "renewed-by-the-other-copy").unwrap();
    auth.invalidate_access_token("expired-access");

    let (a, b, c) = tokio::join!(
        auth.access_token(),
        auth.access_token(),
        auth.access_token()
    );

    for result in [a, b, c] {
        let err = format!("{:#}", result.expect_err("the refused grant is an error"));
        assert!(err.contains("Another copy"), "{err}");
        assert!(
            !err.contains("Sign in again"),
            "there is a working sign-in: {err}"
        );
    }
    assert_eq!(
        load_keyring(&entry).unwrap().as_deref(),
        Some("renewed-by-the-other-copy"),
        "only the token that was refused may be deleted"
    );
    assert_eq!(
        auth.access_token().await.unwrap(),
        "renewed-access",
        "the next call uses the newer saved token"
    );
}

/// Whether the refused token is the saved one is unknowable while the keyring cannot
/// be read, so the entry stays.
#[tokio::test]
async fn a_dead_grant_leaves_an_entry_it_cannot_read() {
    let server = wiremock::MockServer::start().await;
    rotated_away(&server, "spent-refresh").await;
    let base = server.uri();
    let client_id = "client-dead-unreadable";
    let entry = saved_refresh_entry(&base, client_id);
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        base,
        "expired-access",
        "spent-refresh",
        client_id,
    );
    save_keyring(&entry, "unknown-refresh").unwrap();
    test_keyring::refuse_reads_of(&entry);
    auth.invalidate_access_token("expired-access");

    let err = auth.access_token().await.expect_err("the grant is dead");

    assert!(err.to_string().contains("Sign in again"), "{err:#}");
    assert!(auth.inner.read().unwrap().tokens.is_none());
    test_keyring::allow_reads_of(&entry);
    assert_eq!(
        load_keyring(&entry).unwrap().as_deref(),
        Some("unknown-refresh")
    );
}

/// A failed refresh used to record nothing, so after a 503 every caller queued
/// behind `refresh_lock` POSTed again in turn — a query's fan-out turned one
/// outage (or one 429) into a serial retry storm against the token endpoint.
#[tokio::test]
async fn callers_queued_behind_a_failed_refresh_share_its_failure() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(
        &server,
        wiremock::ResponseTemplate::new(503).set_delay(std::time::Duration::from_millis(200)),
        1,
    )
    .await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "expired-access",
        "live-refresh",
        "client-queued",
    );
    auth.invalidate_access_token("expired-access");

    let (a, b, c, d) = tokio::join!(
        auth.access_token(),
        auth.access_token(),
        auth.access_token(),
        auth.access_token(),
    );

    for result in [a, b, c, d] {
        let err = result.expect_err("every queued caller sees the failure");
        assert!(err.to_string().contains("503"), "{err}");
    }
    assert_eq!(
        auth.refresh_grant().unwrap().refresh_token.as_deref(),
        Some("live-refresh"),
        "a transient failure keeps the credential"
    );
}

/// The shared failure is for the callers that waited on it. One that arrives
/// afterwards tries again, so a blip is not stretched into an outage.
#[tokio::test]
async fn a_caller_after_a_failed_refresh_tries_again() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/ws/oauth/token"))
        .respond_with(wiremock::ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    token_endpoint(&server, granted("recovered-access", "rotated-refresh"), 1).await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "expired-access",
        "live-refresh",
        "client-retry",
    );
    auth.invalidate_access_token("expired-access");

    assert!(auth.access_token().await.is_err());
    assert_eq!(auth.access_token().await.unwrap(), "recovered-access");
}

/// A caller can go away with the refresh POSTed: the inventory stops waiting for the
/// device-health feed, or the operator cancels the query. The server has rotated the
/// refresh token by then, so a response dropped with the caller left the spent one to
/// be presented next, and the `invalid_grant` it earned deleted the saved sign-in.
#[tokio::test]
async fn a_refresh_outlives_the_caller_that_started_it() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/ws/oauth/token"))
        .respond_with(
            granted("rotated-access", "rotated-refresh")
                .set_delay(std::time::Duration::from_millis(300)),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    // Rotation: the token spent above is dead to anyone who presents it again.
    token_endpoint(
        &server,
        wiremock::ResponseTemplate::new(400)
            .set_body_json(serde_json::json!({ "error": "invalid_grant" })),
        0,
    )
    .await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "expired-access",
        "live-refresh",
        "client-dropped-caller",
    );
    auth.invalidate_access_token("expired-access");

    // The caller is dropped with the grant in flight: received, not yet answered.
    tokio::select! {
        biased;
        () = until_posted(&server) => {}
        early = auth.access_token() => panic!("answered before the caller gave up: {early:?}"),
    }

    assert_eq!(
        auth.access_token().await.expect("still signed in"),
        "rotated-access"
    );
    assert_eq!(
        auth.refresh_grant().unwrap().refresh_token.as_deref(),
        Some("rotated-refresh")
    );
}

/// A recorded failure belongs to the grant it was recorded for. A caller that
/// queued before a sign-out and a fresh sign-in must refresh the *new* grant, not
/// hand back the previous session's error.
#[tokio::test]
async fn a_failure_from_a_previous_session_is_not_shared() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(&server, granted("new-session-access", "rotated-refresh"), 1).await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "expired-access",
        "old-refresh",
        "client-stamp-scope",
    );
    auth.invalidate_access_token("expired-access");

    // Hold the lock as an in-flight refresh would, so the caller queues behind it
    // having noted the failure count.
    let mut held = auth.refresh_lock.lock().await;
    let queued = {
        let auth = auth.clone();
        tokio::spawn(async move { auth.access_token().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // The held attempt fails transiently for the old session...
    *held = Some(RefreshFailure {
        stamp: auth.grant_stamp(),
        message: "refresh failed (503 Service Unavailable): ".into(),
    });
    auth.refresh_failures.fetch_add(1, Ordering::AcqRel);
    // ...and before the caller runs, the operator signs in afresh, with a token
    // that is already due for refresh.
    auth.store_tokens_blocking(
        token_response(Some("new-refresh")),
        auth.grant_stamp(),
        true,
    )
    .expect("interactive sign-in");
    auth.invalidate_access_token("access");
    drop(held);

    assert_eq!(
        queued
            .await
            .expect("join")
            .expect("the new grant is refreshed"),
        "new-session-access"
    );
}

/// A legacy migration whose scoped write failed leaves the pre-tenant-scoping
/// entry in place, and the next keyring read adopts it. A new sign-in that issued
/// no refresh token clears it, as `logout` does, so the next launch cannot restore
/// the previous operator's grant from it.
#[test]
fn a_new_sign_in_clears_a_leftover_legacy_refresh_token() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    save_keyring(LEGACY_KEYRING_USER_REFRESH, "previous-operator").expect("seed legacy");
    let auth = launched("https://legacy-left.example.com", "client-legacy-left");

    auth.store_tokens_blocking(token_response(None), auth.grant_stamp(), true)
        .expect("interactive sign-in without a refresh token");

    assert_eq!(load_keyring(LEGACY_KEYRING_USER_REFRESH).unwrap(), None);
}

// --- Tenant-bound tokens ----------------------------------------------------

/// The API client stamps a request with the tenant its URL was built for. Once
/// `apply_settings` has moved to another tenant, that request gets no token at
/// all: neither the new tenant's live one nor a freshly refreshed one, so tenant
/// B's bearer token cannot reach host A.
#[tokio::test]
async fn a_token_is_not_handed_out_for_a_tenant_switched_away_from() {
    let host_b = wiremock::MockServer::start().await;
    token_endpoint(&host_b, granted("b-access", "b-refresh"), 0).await;
    let base_b = host_b.uri();
    let entry_b = saved_refresh_entry(&base_b, "client-bound-b");
    save_keyring(&entry_b, "saved-b-refresh").unwrap();

    let auth = launched("https://bound-a.example.com", "client-bound-a");
    let stamp_a = auth.tenant_stamp();
    auth.apply_settings(base_b.clone(), Some("client-bound-b".into()), 11434, false);

    // B has no token in memory yet: the refresh path must not run for A's request.
    let err = auth
        .access_token_for(&stamp_a)
        .await
        .expect_err("tenant moved");
    assert!(is_tenant_moved(&err), "{err:#}");
    assert_eq!(
        test_keyring::reads_of(&entry_b),
        0,
        "not even B's saved credential is read"
    );

    // B holds a live token now: it is still not A's to send.
    auth.store_tokens_blocking(token_response(Some("refresh-b")), auth.grant_stamp(), false)
        .expect("store B's grant");
    let err = auth
        .access_token_for(&stamp_a)
        .await
        .expect_err("tenant moved");
    assert!(is_tenant_moved(&err), "{err:#}");
    assert_eq!(
        auth.access_token_for(&auth.tenant_stamp()).await.unwrap(),
        "access",
        "B's own requests get B's token"
    );
    host_b.verify().await;
}

/// A request queued behind the refresh lock when the tenant moves must not run
/// the refresh it was waiting for: that refresh would be the new tenant's grant,
/// fetched for a request still addressed to the old host.
#[tokio::test]
async fn a_request_queued_behind_a_refresh_does_not_refresh_a_new_tenant() {
    let host_b = wiremock::MockServer::start().await;
    token_endpoint(&host_b, granted("b-access", "b-refresh"), 0).await;
    let base_b = host_b.uri();
    save_keyring(
        &saved_refresh_entry(&base_b, "client-queued-b"),
        "saved-b-refresh",
    )
    .unwrap();

    let auth = launched("https://queued-a.example.com", "client-queued-a");
    auth.store_tokens_blocking(token_response(Some("refresh-a")), auth.grant_stamp(), false)
        .expect("store A's grant");
    auth.invalidate_access_token("access");
    let stamp_a = auth.tenant_stamp();

    let held = auth.refresh_lock.lock().await;
    let queued = {
        let auth = auth.clone();
        tokio::spawn(async move { auth.access_token_for(&stamp_a).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    auth.apply_settings(base_b, Some("client-queued-b".into()), 11434, false);
    drop(held);

    let err = queued.await.expect("join").expect_err("tenant moved");
    assert!(is_tenant_moved(&err), "{err:#}");
    host_b.verify().await;
}

// --- Sign-out removes every tenant's saved sign-in ---------------------------

/// Signing out deleted only the configured tenant's refresh token. A tenant switch
/// keeps the previous tenant's on purpose, so the next operator to point Settings
/// at it was silently signed in as the previous one.
#[test]
fn signing_out_deletes_every_tenants_saved_sign_in() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let (base_a, client_a) = ("https://every-tenant-a.example.com", "client-every-a");
    let (base_b, client_b) = ("https://every-tenant-b.example.com", "client-every-b");
    let entry_a = saved_refresh_entry(base_a, client_a);
    let entry_b = saved_refresh_entry(base_b, client_b);

    let auth = launched(base_a, client_a);
    auth.store_tokens_blocking(token_response(Some("refresh-a")), auth.grant_stamp(), true)
        .expect("sign in to A");
    auth.apply_settings(base_b.into(), Some(client_b.into()), 11434, false);
    assert_eq!(
        load_keyring(&entry_a).unwrap().as_deref(),
        Some("refresh-a"),
        "a tenant switch keeps the other tenant's sign-in for switching back"
    );
    auth.store_tokens_blocking(token_response(Some("refresh-b")), auth.grant_stamp(), true)
        .expect("sign in to B");

    auth.logout().expect("sign out");

    assert_eq!(
        load_keyring(&entry_b).unwrap(),
        None,
        "the configured tenant's"
    );
    assert_eq!(
        load_keyring(&entry_a).unwrap(),
        None,
        "and the tenant switched away from, which is the one that used to survive"
    );
    assert_eq!(
        load_keyring(auth.refresh_index).unwrap(),
        None,
        "the index is cleared once everything it named is gone"
    );
}

/// The whole shared-workstation path: Alice signs in to A, switches to B and
/// signs out there; Bob points Settings back at A. Nothing may be restored, and
/// nothing may be sent to A's token endpoint.
#[tokio::test]
async fn switching_back_after_a_sign_out_restores_nobody() {
    let _legacy = LEGACY_REFRESH_ENTRY.lock().await;
    let server = wiremock::MockServer::start().await;
    token_endpoint(&server, granted("never", "never"), 0).await;
    let base_a = server.uri();
    let auth = launched(&base_a, "client-switch-back-a");
    auth.store_tokens_blocking(
        token_response(Some("alice-refresh")),
        auth.grant_stamp(),
        true,
    )
    .expect("Alice signs in to A");

    auth.apply_settings(
        "https://switch-back-b.example.com".into(),
        Some("client-switch-back-b".into()),
        11434,
        false,
    );
    auth.logout_async().await.expect("Alice signs out from B");
    auth.apply_settings(
        base_a.clone(),
        Some("client-switch-back-a".into()),
        11434,
        false,
    );

    assert!(
        !auth.restore_session().await,
        "Bob must not be signed in as Alice"
    );
    server.verify().await;
}

/// The index is written before the token, and a token whose entry cannot be
/// indexed is not written at all: a saved sign-in the index does not name is
/// exactly the one a sign-out from another tenant could not find.
#[test]
fn a_refresh_token_that_cannot_be_indexed_is_not_saved() {
    let base_url = "https://index-refuses.example.com";
    let client_id = "client-index-refuses";
    let entry = saved_refresh_entry(base_url, client_id);
    let auth = launched(base_url, client_id);
    test_keyring::refuse_writes_to(auth.refresh_index);

    auth.store_tokens_blocking(token_response(Some("unindexed")), auth.grant_stamp(), false)
        .expect("an index failure degrades like any keyring failure");

    assert!(auth.is_authenticated(), "the session survives in memory");
    assert_eq!(load_keyring(&entry).unwrap(), None, "but nothing is saved");
}

/// A saved sign-in is named in the index as soon as it is written.
#[test]
fn a_saved_refresh_token_is_indexed() {
    let base_url = "https://indexed.example.com";
    let client_id = "client-indexed";
    let auth = launched(base_url, client_id);

    auth.store_tokens_blocking(token_response(Some("indexed")), auth.grant_stamp(), false)
        .expect("store");

    assert_eq!(
        read_refresh_index(auth.refresh_index).unwrap(),
        vec![saved_refresh_entry(base_url, client_id)]
    );
    // Storing the same tenant again does not list it twice.
    auth.store_tokens_blocking(token_response(Some("rotated")), auth.grant_stamp(), false)
        .expect("store again");
    assert_eq!(read_refresh_index(auth.refresh_index).unwrap().len(), 1);
}

/// A delete that fails is reported, as before — and the index survives it, so the
/// next sign-out can retry the entry it could not remove.
#[test]
fn a_saved_sign_in_that_cannot_be_deleted_is_reported_and_stays_indexed() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let (base_a, client_a) = ("https://undeletable-a.example.com", "client-undeletable-a");
    let entry_a = saved_refresh_entry(base_a, client_a);
    let auth = launched(base_a, client_a);
    auth.store_tokens_blocking(token_response(Some("refresh-a")), auth.grant_stamp(), true)
        .expect("sign in to A");
    auth.apply_settings(
        "https://undeletable-b.example.com".into(),
        Some("client-undeletable-b".into()),
        11434,
        false,
    );
    test_keyring::refuse_deletes_of(&entry_a);

    let err = auth.logout().expect_err("a failed delete must be reported");

    assert!(
        format!("{err:#}").contains("could not be deleted"),
        "{err:#}"
    );
    assert!(!auth.is_authenticated(), "the session ends regardless");
    assert_eq!(
        read_refresh_index(auth.refresh_index).unwrap(),
        vec![entry_a],
        "the entry it could not delete stays listed for the next sign-out"
    );
}

/// A token saved before the index existed is not in it. Visiting its tenant reads
/// it, and from then on a sign-out from any tenant removes it.
#[test]
fn a_sign_in_saved_before_the_index_is_indexed_when_its_tenant_is_visited() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let (base_a, client_a) = ("https://pre-index-a.example.com", "client-pre-index-a");
    let entry_a = saved_refresh_entry(base_a, client_a);
    save_keyring(&entry_a, "saved-before-the-index").unwrap();
    let auth = launched(base_a, client_a);

    let read = auth
        .load_saved_refresh_blocking(&auth.grant_stamp())
        .expect("read");

    assert_eq!(read.as_deref(), Some("saved-before-the-index"));
    assert_eq!(
        read_refresh_index(auth.refresh_index).unwrap(),
        vec![entry_a.clone()]
    );
    auth.apply_settings(
        "https://pre-index-b.example.com".into(),
        Some("client-pre-index-b".into()),
        11434,
        false,
    );
    auth.logout().expect("sign out from B");
    assert_eq!(load_keyring(&entry_a).unwrap(), None);
}

/// Adopting the pre-tenant-scoping entry writes the tenant's, so it is indexed
/// like any other saved refresh token.
#[test]
fn a_legacy_sign_in_adopted_by_a_tenant_is_indexed() {
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    save_keyring(LEGACY_KEYRING_USER_REFRESH, "legacy-refresh").expect("seed legacy");
    let base_url = "https://legacy-indexed.example.com";
    let client_id = "client-legacy-indexed";
    let auth = launched(base_url, client_id);

    let read = auth
        .load_saved_refresh_blocking(&auth.grant_stamp())
        .expect("adopt");

    assert_eq!(read.as_deref(), Some("legacy-refresh"));
    assert_eq!(
        read_refresh_index(auth.refresh_index).unwrap(),
        vec![saved_refresh_entry(base_url, client_id)]
    );
}

/// A caller that queued for the keyring while its session ended reads nothing. It
/// used to read on regardless — after a new interactive sign-in that meant finding
/// the *new* session's refresh token and POSTing it for a grant `store_tokens` then
/// refused, which under rotation spent the new session's credential.
#[test]
fn a_session_that_ended_reads_no_saved_sign_in() {
    let base_url = "https://ended-session.example.com";
    let client_id = "client-ended-session";
    let entry = saved_refresh_entry(base_url, client_id);
    let auth = launched(base_url, client_id);
    let queued = auth.grant_stamp();
    auth.store_tokens_blocking(
        token_response(Some("new-operator")),
        auth.grant_stamp(),
        true,
    )
    .expect("a new interactive sign-in");

    let read = auth.load_saved_refresh_blocking(&queued).expect("read");

    assert_eq!(
        read, None,
        "the new session's token is not the old one's to use"
    );
    assert_eq!(test_keyring::reads_of(&entry), 0, "nor even read for it");
}

/// Whatever the index holds, sign-out deletes only refresh tokens: a client secret
/// or the index's own name in it is ignored, as is anything not spelled the way
/// `tenant_entry` spells a refresh entry.
#[test]
fn the_index_can_only_name_refresh_tokens() {
    // The sign-out below also clears the legacy entry.
    let _legacy = LEGACY_REFRESH_ENTRY.blocking_lock();
    let auth = launched("https://hostile-index.example.com", "client-hostile-index");
    let secret = tenant_entry(
        KEYRING_SECRET_PREFIX,
        "https://hostile-index.example.com",
        Some("client-hostile-index"),
    );
    save_keyring(&secret, "client-secret").unwrap();
    let real = "refresh_token.0123456789abcdef";
    save_keyring(
        auth.refresh_index,
        &format!(
            "{secret}\n{real}\n{}\nrefresh_token\nrefresh_token.0123456789ABCDEF\n\
             refresh_token.0123456789abcde\nnot-an-entry",
            auth.refresh_index
        ),
    )
    .unwrap();

    assert_eq!(read_refresh_index(auth.refresh_index).unwrap(), vec![real]);
    auth.logout().expect("sign out");
    assert_eq!(
        load_keyring(&secret).unwrap().as_deref(),
        Some("client-secret"),
        "the client secret is configuration, not a sign-in"
    );
}

/// An instance `save_settings` would refuse can still come from `settings.json`.
/// It reads as not configured: its saved sign-in is not read, the browser is not
/// opened, and nothing — probe, grant or request — is sent to it.
#[tokio::test]
async fn an_instance_settings_would_refuse_is_never_contacted() {
    let server = wiremock::MockServer::start().await;
    let instance = format!("{}/ws", server.uri());
    let entry = saved_refresh_entry(&instance, "client-refused-instance");
    save_keyring(&entry, "saved-refresh").unwrap();
    let auth = launched(&instance, "client-refused-instance");

    assert!(!auth.restore_session().await);
    let err = auth
        .login_pkce()
        .await
        .expect_err("refused before the browser opens");

    assert!(format!("{err:#}").contains("no path"), "{err:#}");
    assert_eq!(
        test_keyring::reads_of(&entry),
        0,
        "its saved sign-in is not even read"
    );
    assert!(
        server
            .received_requests()
            .await
            .unwrap_or_default()
            .is_empty(),
        "nothing is sent to it"
    );
}

/// A second Re-authorize while the first waits on the browser must not sign out
/// under it: the session generation it was started in has to survive, or
/// `store_tokens` discards the consent the operator is about to complete.
#[tokio::test]
async fn a_second_reauthorize_leaves_the_pending_sign_in_alone() {
    let auth = launched("https://reauth-twice.example", "client-reauth-twice");
    let session = || auth.inner.read().unwrap().session;
    let before = session();
    let _pending = auth.login_gate.try_lock().expect("the first flow's claim");

    let cleared = std::sync::atomic::AtomicBool::new(false);
    let err = auth
        .reauthorize(async {
            cleared.store(true, std::sync::atomic::Ordering::SeqCst);
        })
        .await
        .expect_err("refused while a sign-in is pending");

    assert!(
        format!("{err:#}").contains("already in progress"),
        "{err:#}"
    );
    assert_eq!(session(), before, "the pending flow's session is untouched");
    assert!(
        !cleared.load(std::sync::atomic::Ordering::SeqCst),
        "and nothing of the session was cleared"
    );
}

/// A keyring fault reading the client secret used to become "no secret" for the
/// whole process: a keychain locked at launch and unlocked later still refreshed as
/// a public client. It is read again before the refresh, nothing is sent while it
/// cannot be, and the saved sign-in survives — a Web client's grant presented
/// without its secret could otherwise be answered `invalid_grant` and deleted.
#[tokio::test]
async fn a_client_secret_the_keyring_could_not_read_is_read_again_never_sent_missing() {
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = wiremock::MockServer::start().await;
    let base = server.uri();
    let client_id = "client-secret-locked";
    let secret_entry = tenant_entry(KEYRING_SECRET_PREFIX, &base, Some(client_id));
    let refresh_entry = saved_refresh_entry(&base, client_id);
    save_keyring(&secret_entry, "web-secret").unwrap();
    save_keyring(&refresh_entry, "saved-refresh").unwrap();
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .and(body_string_contains("client_secret=web-secret"))
        .respond_with(granted("unlocked-access", "rotated-refresh"))
        .expect(1)
        .mount(&server)
        .await;
    // Anything sent without the secret is answered as a dead grant.
    Mock::given(method("POST"))
        .and(path("/ws/oauth/token"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_json(serde_json::json!({ "error": "invalid_grant" })),
        )
        .expect(0)
        .mount(&server)
        .await;

    test_keyring::refuse_reads_of(&secret_entry);
    let auth = launched(&base, client_id);
    assert!(
        !auth.has_client_secret(),
        "unreadable is not a stored secret"
    );

    let err = auth
        .access_token()
        .await
        .expect_err("no refresh while the secret cannot be read");
    assert!(format!("{err:#}").contains("client secret"), "{err:#}");
    assert_eq!(
        load_keyring(&refresh_entry).unwrap().as_deref(),
        Some("saved-refresh"),
        "a keyring fault never costs the saved sign-in"
    );

    test_keyring::allow_reads_of(&secret_entry);
    assert_eq!(
        auth.access_token()
            .await
            .expect("the unlocked keychain is read"),
        "unlocked-access"
    );
    assert!(auth.has_client_secret(), "and kept for the session");
}

/// A browser that could not be opened used to be logged only: the operator waited out
/// the callback's three minutes and was then told nothing came back from it. The
/// launcher's error quotes the whole authorize URL, so none of it may be shown.
#[tokio::test]
async fn a_browser_that_cannot_be_opened_ends_the_sign_in_at_once() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/ws/oauth/authorize"))
        .respond_with(wiremock::ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let auth = AuthState::new(
        reqwest::Client::new(),
        server.uri(),
        port,
        Some("client-no-browser".into()),
        false,
    );
    let claim = auth.claim_login().unwrap();

    let err = timeout(
        std::time::Duration::from_secs(20),
        auth.login_pkce_claimed(&claim, |url| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("launcher failed: {url}"),
            ))
        }),
    )
    .await
    .expect("the sign-in ends without waiting for a callback")
    .expect_err("there is no browser to finish it in");

    let shown = format!("{err:#}");
    assert!(shown.contains("browser could not be opened"));
    for secret in ["state", "code_challenge", "/ws/oauth/authorize"] {
        assert!(!shown.contains(secret), "the message quotes `{secret}`");
    }
    TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("the callback port is free for the next try");
}

/// On Windows `explorer.exe` can exit 1 after handing the URL to the running shell, so
/// stopping on it closed the callback port under a sign-in page already on screen.
#[tokio::test]
async fn a_windows_launcher_that_exits_nonzero_may_have_opened_the_browser() {
    use std::io::ErrorKind;

    assert!(may_have_opened(ErrorKind::Other, true));
    assert!(!may_have_opened(ErrorKind::Other, false));
    // Nothing was started, so nothing can come back.
    for kind in [ErrorKind::NotFound, ErrorKind::PermissionDenied] {
        assert!(!may_have_opened(kind, true), "{kind:?}");
    }

    let waits = open_browser("https://ninja.test/ws/oauth/authorize".into(), |_| {
        Err(std::io::Error::other("the launcher exited with 1"))
    })
    .await;
    assert_eq!(
        waits,
        cfg!(windows),
        "the launch follows the platform's rule"
    );
}

// --- A refresh that fails while the current token still works -----------------

/// Puts the in-memory token inside its refresh skew, with `left` seconds to live.
fn due_for_refresh(auth: &AuthState, left: i64) {
    let mut inner = auth.inner.write().unwrap();
    let tokens = inner.tokens.as_mut().expect("a token in memory");
    tokens.refresh_at = Timestamp::now() - SignedDuration::from_secs(1);
    tokens.expires_at = Timestamp::now() + SignedDuration::from_secs(left);
}

fn refresh_at(auth: &AuthState) -> Timestamp {
    auth.inner
        .read()
        .unwrap()
        .tokens
        .as_ref()
        .unwrap()
        .refresh_at
}

/// A token is due for refresh up to five minutes before it expires. One 503 in that
/// window failed the whole query, with a token in hand that still worked. The
/// refresh is put off, not given up: it is tried again after the interval.
#[tokio::test]
async fn a_failed_refresh_keeps_a_token_that_still_works() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/ws/oauth/token"))
        .respond_with(
            wiremock::ResponseTemplate::new(503).set_delay(std::time::Duration::from_millis(200)),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    token_endpoint(&server, granted("next-access", "next-refresh"), 1).await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "current-access",
        "live-refresh",
        "client-skew",
    );
    due_for_refresh(&auth, 240);

    let (a, b, c, d) = tokio::join!(
        auth.access_token(),
        auth.access_token(),
        auth.access_token(),
        auth.access_token(),
    );

    for result in [a, b, c, d] {
        assert_eq!(result.expect("the token still works"), "current-access");
    }
    assert!(auth.is_authenticated());
    let put_off = refresh_at(&auth).duration_since(Timestamp::now());
    assert!(
        put_off <= SignedDuration::from_secs(REFRESH_RETRY_SECS),
        "put off by one interval, not until expiry: {put_off:?}"
    );

    // The interval has passed.
    auth.inner
        .write()
        .unwrap()
        .tokens
        .as_mut()
        .unwrap()
        .refresh_at = Timestamp::now() - SignedDuration::from_secs(1);
    assert_eq!(auth.access_token().await.unwrap(), "next-access");
}

/// The delay never outlasts the token: it stops a margin short of expiry, and a token
/// already inside that margin is not used, so its failure is an error as before.
#[tokio::test]
async fn a_failed_refresh_does_not_stretch_a_token_past_its_expiry() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(&server, wiremock::ResponseTemplate::new(503), 3).await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "current-access",
        "live-refresh",
        "client-near-expiry",
    );

    due_for_refresh(&auth, EXPIRY_MARGIN_SECS + 10);
    assert_eq!(auth.access_token().await.unwrap(), "current-access");
    let put_off = refresh_at(&auth).duration_since(Timestamp::now());
    assert!(put_off <= SignedDuration::from_secs(10), "{put_off:?}");

    for left in [EXPIRY_MARGIN_SECS - 1, -1] {
        due_for_refresh(&auth, left);
        let err = auth.access_token().await.expect_err("too little life left");
        assert!(err.to_string().contains("503"), "{err}");
    }
}

/// A keyring that cannot produce the grant is as transient as a 503, and costs a
/// working token no more.
#[tokio::test]
async fn a_keyring_fault_keeps_a_token_that_still_works() {
    let base_url = "https://skew-keyring.example.com";
    let client_id = "client-skew-keyring";
    let entry = saved_refresh_entry(base_url, client_id);
    test_keyring::refuse_reads_of(&entry);
    let auth = launched(base_url, client_id);
    // No refresh token in memory, so the refresh has to read the keyring.
    auth.store_tokens_blocking(token_response(None), auth.grant_stamp(), false)
        .expect("store");
    due_for_refresh(&auth, 240);
    assert_eq!(auth.access_token().await.unwrap(), "access");

    let secret_entry = tenant_entry(KEYRING_SECRET_PREFIX, base_url, Some(client_id));
    test_keyring::refuse_reads_of(&secret_entry);
    auth.inner.write().unwrap().client_secret = ClientSecret::Unreadable;
    due_for_refresh(&auth, 240);
    assert_eq!(auth.access_token().await.unwrap(), "access");
}

/// A token that drew a 401 is dead whatever its expiry says. It is not handed out
/// again, neither before the refresh is tried nor when the 401 lands during it.
#[tokio::test]
async fn a_token_that_drew_a_401_is_not_kept() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(
        &server,
        wiremock::ResponseTemplate::new(503).set_delay(std::time::Duration::from_millis(200)),
        2,
    )
    .await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "refused-access",
        "live-refresh",
        "client-refused-token",
    );

    auth.invalidate_access_token("refused-access");
    assert!(auth.access_token().await.is_err());

    due_for_refresh(&auth, 240);
    let (during, ()) = tokio::join!(auth.access_token(), async {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        auth.invalidate_access_token("refused-access");
    });
    assert!(during.is_err());
}

/// Only a transient failure keeps the token. A dead grant clears it, however much
/// life it has left, and a session that ended while the refresh was out keeps nothing.
#[tokio::test]
async fn a_dead_or_superseded_grant_does_not_keep_the_token() {
    let server = wiremock::MockServer::start().await;
    token_endpoint(
        &server,
        wiremock::ResponseTemplate::new(400)
            .set_body_json(serde_json::json!({ "error": "invalid_grant" })),
        1,
    )
    .await;
    let auth = AuthState::seeded_refreshable(
        reqwest::Client::new(),
        server.uri(),
        "current-access",
        "revoked-refresh",
        "client-skew-dead",
    );
    due_for_refresh(&auth, 240);

    let err = auth.access_token().await.expect_err("the grant is dead");

    assert!(err.to_string().contains("Sign in again"), "{err}");
    assert!(auth.inner.read().unwrap().tokens.is_none());

    let started = auth.grant_stamp();
    auth.store_tokens_blocking(token_response(None), started.clone(), false)
        .expect("store");
    assert!(auth.keep_current_token(&started).is_some());
    for stale in [
        GrantStamp {
            session: started.session + 1,
            ..started.clone()
        },
        GrantStamp {
            tenant: TenantStamp {
                base_url: "https://skew-other.example.com".into(),
                client_id: None,
            },
            ..started
        },
    ] {
        assert!(auth.keep_current_token(&stale).is_none());
    }
}
