//! Auto-update commands. Thin wrappers over `tauri-plugin-updater` so the frontend
//! can show a changelog splash and trigger the install. The updater fetches the
//! signed `latest.json` from the GitHub releases endpoint configured in
//! `tauri.conf.json` (backend egress — not subject to the webview CSP).

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::UpdaterExt;

use crate::error::UiError;

/// The plugin sets no timeout of its own, and the splash cannot be dismissed while
/// an install runs — so a connection that went quiet held the app until it was
/// force-quit. The check is one small JSON; the download is a whole installer, and
/// this bounds the request end to end, hence minutes.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// What `update-test.yml` starts the app with, and the line it then asks for.
pub const TEST_SWITCH: &str = "--test-updater";
const TEST_PASSED: &str = "updater OK";

fn updater(app: &AppHandle) -> Result<tauri_plugin_updater::Updater, UiError> {
    app.updater_builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(|e| UiError::new(format!("updater unavailable: {e}")))
}

/// Update metadata surfaced to the frontend splash. `notes` is the published
/// release body (the changelog).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub notes: Option<String>,
}

/// Checks the configured endpoint for a newer release. Returns `None` when the
/// installed version is current.
#[tauri::command]
pub async fn check_for_update(app: AppHandle) -> Result<Option<UpdateInfo>, UiError> {
    let updater = updater(&app)?;
    match updater.check().await {
        Ok(Some(update)) => Ok(Some(UpdateInfo {
            version: update.version.clone(),
            current_version: update.current_version.clone(),
            notes: update.body.clone(),
        })),
        Ok(None) => Ok(None),
        Err(e) => Err(UiError::new(format!("update check failed: {e}"))),
    }
}

/// Downloads and installs the available update, then relaunches the app. Re-checks
/// rather than holding the `Update` across IPC calls. On success the process
/// restarts, so this never returns `Ok`; an error means the install failed.
#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<(), UiError> {
    let updater = updater(&app)?;
    let mut update = updater
        .check()
        .await
        .map_err(|e| UiError::new(format!("update check failed: {e}")))?
        .ok_or_else(|| UiError::new("no update available"))?;
    // `check` hands back an `Update` with no timeout, whatever the updater had.
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    update
        .download_and_install(|_chunk, _total| {}, || {})
        .await
        .map_err(|e| UiError::new(format!("update install failed: {e}")))?;
    app.restart();
}

/// All of an update but the install, on the live feed; returns the exit code.
/// `update-test.yml` runs it with the bundles of every release before that is published,
/// because an app that can no longer update cannot be repaired by an update.
pub fn test_updater<R: Runtime>(app: &AppHandle<R>) -> i32 {
    match tauri::async_runtime::block_on(fetch_and_verify(app)) {
        Ok(done) => {
            tracing::info!("{TEST_PASSED}: {done}");
            0
        }
        Err(err) => {
            tracing::error!("updater FAILED: {err:#}");
            1
        }
    }
}

async fn fetch_and_verify<R: Runtime>(app: &AppHandle<R>) -> anyhow::Result<String> {
    // The bundler writes this into a release build, and only warns when it cannot.
    // Without it a .deb would be offered the AppImage, and that download verifies too.
    let bundle = tauri::utils::platform::bundle_type();
    anyhow::ensure!(
        cfg!(debug_assertions) || bundle.is_some(),
        "the app does not know which bundle it came from"
    );
    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        // The build under test is newer than the feed, which would end the check with
        // "no update". Here every version counts as one.
        .version_comparator(|_, _| true)
        .build()?;
    let mut update = updater
        .check()
        .await?
        .ok_or_else(|| anyhow::anyhow!("the feed offers no release"))?;
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    // `download` checks the signature before it returns the bytes.
    let bytes = update.download(|_, _| {}, || {}).await?;
    refuse_a_changed_file(bytes, |changed| update.verify(changed).is_ok())?;
    Ok(format!(
        "v{} ({bundle:?}) fetched and verified v{} from {}",
        update.current_version, update.version, update.download_url
    ))
}

/// A signature check that also takes a changed file proves nothing.
fn refuse_a_changed_file(mut bytes: Vec<u8>, takes: impl Fn(&[u8]) -> bool) -> anyhow::Result<()> {
    bytes[0] ^= 1;
    anyhow::ensure!(!takes(&bytes), "a changed file passed the signature check");
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use wiremock::matchers::path;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    /// A throwaway key made for this test, and its signature on `BUNDLE` as 1.0.0:
    /// `cargo tauri signer sign --app-version 1.0.0`.
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDRBRDYyQkIyQTEwMzMwODcKUldTSE1BT2hzaXZXU3NkZWR1eWRSVUxreWJYY0VXdkZxMmhZYUIzclpFd1pCVVZHMXhuSHNpOEsK";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTSE1BT2hzaXZXU2dobWovaDJ0NUFBSXhQVXVFLzBQTWdWeFowM2VxTklsTkNJeGZxcHplRDY0OW0ydm9hdExNd1Vad1NUcUd4Mmh6S3NQMzJxSTJiWTYxWTBvcEdoNnc4PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3OTA1NDg1CWZpbGU6YnVuZGxlCXZlcnNpb246MS4wLjAKSTJXUEl5VnkzcXNqTVhyalFpUGJIZnJVVm9UcUZWWGJBaGYrTlhlQnVKSTcvL0c2ZmU5RE9sUWlwb0tIN0J1WmxhczJ6WGtFdGh1Nk1wMHF6dno1QXc9PQo=";
    const BUNDLE: &str = "the release before this build";

    /// The exit code of a 2.0.0 app whose feed offers 1.0.0 with `bundle` behind it.
    /// A build under test is always newer than the feed.
    fn exit_code(bundle: ResponseTemplate) -> i32 {
        let server = tauri::async_runtime::block_on(async {
            let server = MockServer::start().await;
            let entry =
                json!({ "url": format!("{}/bundle", server.uri()), "signature": SIGNATURE });
            let feed = json!({
                "version": "1.0.0",
                "platforms": { tauri_plugin_updater::target().unwrap(): entry },
            });
            Mock::given(path("/latest.json"))
                .respond_with(ResponseTemplate::new(200).set_body_json(feed))
                .mount(&server)
                .await;
            Mock::given(path("/bundle"))
                .respond_with(bundle)
                .mount(&server)
                .await;
            server
        });
        let mut context = mock_context(noop_assets());
        context.package_info_mut().version = "2.0.0".parse().unwrap();
        context.config_mut().plugins.0.insert(
            "updater".into(),
            json!({ "pubkey": KEY, "endpoints": [format!("{}/latest.json", server.uri())] }),
        );
        let app = mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .unwrap();
        test_updater(app.handle())
    }

    #[test]
    fn the_updater_test_passes_on_an_older_release_signed_with_this_apps_key() {
        assert_eq!(
            exit_code(ResponseTemplate::new(200).set_body_string(BUNDLE)),
            0
        );
    }

    #[test]
    fn the_updater_test_fails_on_a_bundle_that_is_changed_or_missing() {
        let changed = BUNDLE.replace("before", "behind");
        assert_eq!(
            exit_code(ResponseTemplate::new(200).set_body_string(changed)),
            1
        );
        assert_eq!(exit_code(ResponseTemplate::new(404)), 1);
    }

    #[test]
    fn the_updater_test_fails_when_the_signature_check_takes_anything() {
        assert!(refuse_a_changed_file(vec![0], |_| true).is_err());
        assert!(refuse_a_changed_file(vec![0], |_| false).is_ok());
    }

    /// Without the job, or without its question for the line, an app that can no longer
    /// update would be published.
    #[test]
    fn every_release_runs_the_updater_test() {
        let runs = |workflow: &str, line: &str| workflow.lines().any(|l| l.trim() == line);
        let release = include_str!("../../../.github/workflows/release.yml");
        assert!(runs(release, "uses: ./.github/workflows/update-test.yml"));
        let test = include_str!("../../../.github/workflows/update-test.yml");
        assert!(runs(
            test,
            &format!("${{{{ matrix.app }}}} {TEST_SWITCH} | tee update.log")
        ));
        assert!(runs(test, &format!("grep -q '{TEST_PASSED}' update.log")));
    }
}
