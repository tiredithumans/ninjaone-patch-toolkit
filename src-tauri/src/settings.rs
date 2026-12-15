use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::filter::FilterParams;
use crate::model::Severity;

/// Default NinjaOne instance. Operators change this to their region in Settings.
pub const DEFAULT_BASE_URL: &str = "https://us2.ninjarmm.com";
pub const DEFAULT_CALLBACK_PORT: u16 = 11434;
pub const DEFAULT_INSTALL_WINDOW_DAYS: i64 = 30;
pub const DEFAULT_SLA_DAYS: i64 = 30;
/// Upper bound for every operator-supplied day window (install lookback, SLA, the
/// per-query first-seen window), matching the `max="3650"` on the frontend inputs.
///
/// This is a panic guard, not just ergonomics: these values reach
/// `chrono::Duration::days`, which panics when the day count overflows its
/// millisecond representation. A hand-edited `settings.json` or a stale frontend
/// could otherwise hand a command `i64::MAX` and take the process down.
pub const MAX_WINDOW_DAYS: i64 = 3650;

/// Whether `host` (as `url::Url::host_str` spells it) is the local machine — the
/// one place a plaintext `http://` instance is allowed, for a mock server.
pub fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

/// Whether `url` would send credentials in cleartext: `http` to anything but
/// loopback. Judged on the *parsed* URL — `url` lowercases the scheme and accepts
/// `HTTP://host`, `http:host` and `http:/host` — so the load-time upgrade and the
/// save-time check cannot be sidestepped by a spelling the raw string misses.
/// Shared by both so the two cannot disagree.
pub fn is_cleartext_remote(url: &url::Url) -> bool {
    url.scheme() == "http" && !is_loopback_host(url.host_str().unwrap_or_default())
}

/// Why `instance` cannot be the NinjaOne instance, or `None` when it can: https (or
/// http to loopback, for a mock server), and nothing but scheme, host and port.
///
/// - No user name or password: in `https://us2.ninjarmm.com@evil.example` the host
///   is `evil.example`, whatever the operator read first.
/// - No query or fragment: every endpoint is appended to the instance as written,
///   so `{instance}/ws/oauth/token` would land inside one.
/// - No path beyond `/`, for the same reason.
///
/// Shared by `save_settings`, which refuses such a value, and by `AuthState`, which
/// will not sign in to or send anything to one that reached `settings.json` some
/// other way — so the two cannot disagree.
pub fn instance_url_problem(instance: &str) -> Option<&'static str> {
    let Ok(url) = url::Url::parse(instance) else {
        return Some("instance URL is not a valid URL");
    };
    match url.scheme() {
        "https" => {}
        "http" if !is_cleartext_remote(&url) => {}
        _ => return Some("instance URL must use https:// (http is allowed only for localhost)"),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Some(
            "instance URL must not contain a user name or password (…@); enter only the \
             address you sign in to NinjaOne at, e.g. https://us2.ninjarmm.com",
        );
    }
    if url.query().is_some() || url.fragment().is_some() || url.path() != "/" {
        return Some(
            "instance URL must be only the address, e.g. https://us2.ninjarmm.com — no \
             path, ? or #",
        );
    }
    None
}

/// A named, reusable filter combination. The device/OS/search/severity facets live
/// in `filter`; the patch-query selectors (type/status/install window) are stored
/// alongside so a preset restores the whole query. The selectors are optional for
/// backward compatibility — a preset saved before this field existed leaves the
/// current Type/Status/install-window untouched when applied.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub filter: FilterParams,
    #[serde(default)]
    pub patch_type: Option<String>,
    #[serde(default)]
    pub statuses: Option<Vec<String>>,
    #[serde(default)]
    pub install_days: Option<i64>,
}

fn default_true() -> bool {
    true
}

pub const DEFAULT_ACTION_CONCURRENCY: usize = 8;
pub const MAX_ACTION_CONCURRENCY: usize = 16;
pub const DEFAULT_MAX_DEVICES_PER_ACTION: usize = 25;
pub const MAX_DEVICES_PER_ACTION_CEILING: usize = 500;
/// NinjaOne's default run-as identity for a script.
pub const DEFAULT_RUN_AS: &str = "system";

/// Write-path configuration.
///
/// Every field defaults off/empty, and `enabled` gates the rest: an install that
/// never opens this panel keeps requesting the read-only OAuth scope and can't
/// dispatch anything. That is what makes adding the write path a non-breaking
/// change for existing deployments — see `auth::scope_for`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ActionSettings {
    /// Master switch. Also decides whether sign-in asks for the `management` scope.
    pub enabled: bool,
    /// Library script id used for KB-targeted OS remediation. NinjaOne has no
    /// script-upload API, so the script is added to the library by hand and its
    /// numeric id copied out of the Admin → Library → Automation URL.
    pub os_patch_script_id: Option<i64>,
    pub software_patch_script_id: Option<i64>,
    /// The default NinjaOne `runAs` for script dispatches: a role (`system`,
    /// `loggedonuser`, `SR_LOCAL_ADMINISTRATOR`, `SR_DOMAIN_ADMINISTRATOR`, …) or a
    /// stored credential's id as a string. Case-sensitive and sent verbatim; the
    /// Settings menu and the action bar's per-dispatch menu choose it
    /// (`docs/design/actions.md#run-as-is-a-menu-of-what-ninjaone-reports`).
    pub run_as: String,
    pub concurrency: usize,
    /// Blast-radius cap. A *blocker*, not a warning — raising it is a deliberate
    /// edit here rather than a click in a confirmation dialog.
    pub max_devices_per_action: usize,
    /// How many distinct organizations one action may span. Defaults to 1 because a
    /// cross-tenant mistake is the highest-consequence error available here.
    pub max_orgs_per_action: usize,
    /// NinjaOne *queues* work for an offline device, so an action dispatched now can
    /// reboot it hours later when it comes back. Off by default.
    pub allow_offline_targets: bool,
    pub require_maintenance_window: bool,
    /// Days the window is open, `0` = Sunday, matching `jiff::civil::Weekday::to_sunday_zero_offset`.
    pub window_days: Vec<u8>,
    /// Window bounds as minutes past local midnight. A start later than the end
    /// means the window wraps past midnight.
    pub window_start_minute: u16,
    pub window_end_minute: u16,
    pub allow_window_override: bool,
}

impl Default for ActionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            os_patch_script_id: None,
            software_patch_script_id: None,
            run_as: DEFAULT_RUN_AS.to_string(),
            concurrency: DEFAULT_ACTION_CONCURRENCY,
            max_devices_per_action: DEFAULT_MAX_DEVICES_PER_ACTION,
            max_orgs_per_action: 1,
            allow_offline_targets: false,
            require_maintenance_window: false,
            // Mon–Fri 02:00–05:00 local, used only once the window is switched on.
            window_days: vec![1, 2, 3, 4, 5],
            window_start_minute: 2 * 60,
            window_end_minute: 5 * 60,
            allow_window_override: false,
        }
    }
}

/// Per-severity SLA overrides, in days. `None` falls back to [`Settings::sla_days`].
///
/// A field per band rather than a map so a severity added to the model fails to
/// compile in [`get`](Self::get) until someone decides its SLA. `Unknown` has no
/// field: an unmapped value carries no urgency to set a target for, so it always
/// takes the default. Every field is `#[serde(default)]`, so a settings file
/// written before this existed — or one that names only some bands — loads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SlaBySeverity {
    pub critical: Option<i64>,
    pub important: Option<i64>,
    pub security: Option<i64>,
    pub moderate: Option<i64>,
    pub recommended: Option<i64>,
    pub low: Option<i64>,
    pub optional: Option<i64>,
}

impl SlaBySeverity {
    /// The bands that take an override, most urgent first (`Severity::rank` order).
    pub const BANDS: [Severity; 7] = [
        Severity::Critical,
        Severity::Important,
        Severity::Security,
        Severity::Moderate,
        Severity::Recommended,
        Severity::Low,
        Severity::Optional,
    ];

    pub fn get(&self, severity: Severity) -> Option<i64> {
        match severity {
            Severity::Critical => self.critical,
            Severity::Important => self.important,
            Severity::Security => self.security,
            Severity::Moderate => self.moderate,
            Severity::Recommended => self.recommended,
            Severity::Low => self.low,
            Severity::Optional => self.optional,
            Severity::Unknown => None,
        }
    }

    /// The first override outside `1..=MAX_WINDOW_DAYS`, for the save-time check.
    pub fn first_out_of_range(&self) -> Option<Severity> {
        Self::BANDS.into_iter().find(|s| {
            self.get(*s)
                .is_some_and(|d| !(1..=MAX_WINDOW_DAYS).contains(&d))
        })
    }
}

/// The bands held to no SLA at all: a band switched on here is never past SLA, so
/// its pending patches cannot take a device out of Within SLA — they still count as
/// pending, so the device is not Fully patched.
///
/// Separate from [`SlaBySeverity`] rather than a sentinel day count inside it:
/// `Settings::save` writes every override band, so files on disk already hold
/// `"optional": null`, and a sentinel could not tell "never set" from "cleared" —
/// which would have kept every existing install from getting the Optional default.
/// Same field-per-band shape, for the same reason: a new severity fails to compile
/// in [`get`](Self::get) until someone decides it. `Unknown` has no switch — an
/// unrated patch cannot be shown to be unimportant, so it always keeps a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SlaExempt {
    pub critical: bool,
    pub important: bool,
    pub security: bool,
    pub moderate: bool,
    pub recommended: bool,
    pub low: bool,
    pub optional: bool,
}

impl Default for SlaExempt {
    /// Optional patches — driver and feature packs NinjaOne itself labels optional —
    /// are held to no SLA unless the operator says otherwise. With a window on them,
    /// a fleet that never intends to install them reads as out of SLA forever.
    fn default() -> Self {
        Self {
            optional: true,
            ..Self::NONE
        }
    }
}

impl SlaExempt {
    /// Every band held to an SLA.
    pub const NONE: Self = Self {
        critical: false,
        important: false,
        security: false,
        moderate: false,
        recommended: false,
        low: false,
        optional: false,
    };

    pub fn get(&self, severity: Severity) -> bool {
        match severity {
            Severity::Critical => self.critical,
            Severity::Important => self.important,
            Severity::Security => self.security,
            Severity::Moderate => self.moderate,
            Severity::Recommended => self.recommended,
            Severity::Low => self.low,
            Severity::Optional => self.optional,
            Severity::Unknown => false,
        }
    }
}

/// The SLA a query's aging rollups were computed under: the default window, any
/// per-band overrides, and the bands held to no SLA. Carried on the result so an
/// export states the policy its numbers were computed with, not whatever Settings
/// holds when it is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlaPolicy {
    pub default_days: i64,
    pub by_severity: SlaBySeverity,
    pub exempt: SlaExempt,
}

impl Default for SlaPolicy {
    fn default() -> Self {
        Self {
            default_days: DEFAULT_SLA_DAYS,
            by_severity: SlaBySeverity::default(),
            exempt: SlaExempt::default(),
        }
    }
}

impl SlaPolicy {
    /// The SLA window for one band — its override, else the default — or `None` for
    /// a band held to no SLA.
    pub fn window_for(&self, severity: Severity) -> Option<i64> {
        (!self.exempt.get(severity))
            .then(|| self.by_severity.get(severity).unwrap_or(self.default_days))
    }

    /// One line for the exports, e.g. `30 days (default); Critical 7 days, Important
    /// 14 days; no SLA: Optional`. Overrides in severity order; bands without one are
    /// not listed, and a band with no SLA is named only in the last clause — its
    /// override, if it kept one, applies to nothing.
    pub fn describe(&self) -> String {
        let days = |n: i64| if n == 1 { "day" } else { "days" };
        let d = self.default_days;
        let mut out = format!("{d} {} (default)", days(d));
        let overrides: Vec<String> = SlaBySeverity::BANDS
            .into_iter()
            .filter(|s| !self.exempt.get(*s))
            .filter_map(|s| {
                self.by_severity
                    .get(s)
                    .map(|n| format!("{} {n} {}", s.label(), days(n)))
            })
            .collect();
        if !overrides.is_empty() {
            out.push_str("; ");
            out.push_str(&overrides.join(", "));
        }
        let exempt: Vec<&str> = SlaBySeverity::BANDS
            .into_iter()
            .filter(|s| self.exempt.get(*s))
            .map(Severity::label)
            .collect();
        if !exempt.is_empty() {
            out.push_str("; no SLA: ");
            out.push_str(&exempt.join(", "));
        }
        out
    }
}

/// Non-secret app configuration persisted to `settings.json`. The client secret and
/// refresh token live in the OS keyring, never here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub instance_base_url: String,
    #[serde(default)]
    pub client_id: Option<String>,
    pub callback_port: u16,
    pub install_window_days: i64,
    pub sla_days: i64,
    /// Per-band overrides of `sla_days`. Absent from files written before it existed.
    #[serde(default)]
    pub sla_by_severity: SlaBySeverity,
    /// Bands held to no SLA. Absent from files written before it existed, which then
    /// get the default — Optional only.
    #[serde(default)]
    pub sla_exempt: SlaExempt,
    #[serde(default)]
    pub presets: Vec<Preset>,
    /// Whether to check GitHub for a newer release on launch. Defaults on; older
    /// settings files without the field are treated as enabled.
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    /// Whether to download Microsoft's and CISA's public exploit data and mark the
    /// Windows updates that fix exploited vulnerabilities. Defaults on; older
    /// settings files without the field are treated as enabled.
    #[serde(default = "default_true")]
    pub exploit_data: bool,
    /// Write-path configuration. Absent from every settings file written before the
    /// actions feature existed, so it defaults to fully disabled.
    #[serde(default)]
    pub actions: ActionSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            instance_base_url: DEFAULT_BASE_URL.to_string(),
            client_id: None,
            callback_port: DEFAULT_CALLBACK_PORT,
            install_window_days: DEFAULT_INSTALL_WINDOW_DAYS,
            sla_days: DEFAULT_SLA_DAYS,
            sla_by_severity: SlaBySeverity::default(),
            sla_exempt: SlaExempt::default(),
            presets: Vec::new(),
            auto_check_updates: true,
            exploit_data: true,
            actions: ActionSettings::default(),
        }
    }
}

impl Settings {
    /// The SLA policy a query is assembled under, every window clamped into
    /// `1..=MAX_WINDOW_DAYS`. Save-time validation rejects out-of-range values, but
    /// a hand-edited or pre-validation `settings.json` can still hold anything, and
    /// these reach `chrono::Duration::days`, which panics on overflow.
    pub fn sla_policy(&self) -> SlaPolicy {
        let clamp = |d: i64| d.clamp(1, MAX_WINDOW_DAYS);
        let o = self.sla_by_severity;
        SlaPolicy {
            default_days: clamp(self.sla_days),
            by_severity: SlaBySeverity {
                critical: o.critical.map(clamp),
                important: o.important.map(clamp),
                security: o.security.map(clamp),
                moderate: o.moderate.map(clamp),
                recommended: o.recommended.map(clamp),
                low: o.low.map(clamp),
                optional: o.optional.map(clamp),
            },
            exempt: self.sla_exempt,
        }
    }

    /// Loads `settings.json`, falling back to the defaults — loudly — when it cannot.
    ///
    /// This used to be `load().unwrap_or_default()` with nothing logged, so a corrupt
    /// file silently became the defaults and the next save of *any* setting wrote
    /// them over the operator's real configuration, destroying the one copy that
    /// could have been repaired. An unparseable file is now moved aside to
    /// `settings.json.corrupt-<UTC timestamp>` first, so it survives for inspection
    /// and the fresh defaults never overwrite it.
    pub fn load_or_recover() -> Self {
        match settings_path() {
            Ok(path) => Self::load_or_quarantine(&path, chrono::Utc::now()),
            Err(e) => {
                tracing::warn!(error = %e, "could not locate settings.json; using default settings");
                Self::default()
            }
        }
    }

    fn load_or_quarantine(path: &Path, now: chrono::DateTime<chrono::Utc>) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            // Unreadable is not corrupt: the file may be fine and merely locked or
            // permission-denied, so it is left exactly where it is.
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    path = %path.display(),
                    "could not read settings.json; using default settings for this session"
                );
                return Self::default();
            }
        };
        match Self::parse(&text) {
            Ok(cfg) => cfg,
            Err(e) => {
                let aside = quarantine_path(path, now);
                match fs::rename(path, &aside) {
                    Ok(()) => tracing::warn!(
                        error = %e,
                        moved_to = %aside.display(),
                        "settings.json could not be parsed; it was moved aside and default settings are in use"
                    ),
                    Err(re) => tracing::warn!(
                        error = %e,
                        rename_error = %re,
                        "settings.json could not be parsed and could not be moved aside; default settings are in use"
                    ),
                }
                Self::default()
            }
        }
    }

    /// Reads settings from an explicit path — the seam the tests use.
    /// A missing file yields the defaults (first run); a present-but-unparseable
    /// file is an error so a corrupted config surfaces loudly rather than silently
    /// resetting the operator's instance/client configuration.
    #[cfg(test)]
    fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path).context("read settings")?;
        Self::parse(&text)
    }

    /// Parses `settings.json`, upgrading a plaintext instance (see
    /// [`Self::enforce_https_instance`]).
    ///
    /// An instance `save_settings` would refuse for any other reason — a user name,
    /// a query, a fragment, a path — loads exactly as written and reads as not
    /// configured: `AuthState` will neither sign in to it nor send it anything (see
    /// [`instance_url_problem`]). It is not repaired, because the instance string,
    /// with the client id, keys the saved sign-ins, the first-seen ledger and the run
    /// snapshots — a rewritten value would orphan them, and a repaired host is a
    /// guess. Settings shows it unchanged so the operator can see what to correct.
    fn parse(text: &str) -> Result<Self> {
        let mut cfg: Settings = serde_json::from_str(text).context("parse settings")?;
        cfg.enforce_https_instance();
        if let Some(problem) = instance_url_problem(&cfg.instance_base_url) {
            // The problem, never the value: a user name may carry a password.
            tracing::warn!(
                problem,
                "settings.json names an instance Settings would refuse; sign-in stays off until a valid one is saved"
            );
        }
        Ok(cfg)
    }

    /// Upgrades a non-loopback `http://` instance URL to `https://`.
    ///
    /// `save_settings` refuses plaintext at the IPC boundary, but nothing enforced it
    /// on the *load* path — and `settings.json` is a plain file in the config
    /// directory. A hand-edited or downgrade-written `http://` host therefore
    /// survived a restart and every token request, refresh grant and API call for
    /// that session went out in cleartext, carrying the bearer token and, on the
    /// token endpoint, the client secret.
    ///
    /// Upgrading rather than rejecting keeps the operator's configured host: the
    /// alternative is resetting them to the default instance, which loses the very
    /// setting they are most likely to have deliberately changed. Loopback is left
    /// alone — it is what a local mock server uses, and `require_https_instance`
    /// permits it for the same reason.
    fn enforce_https_instance(&mut self) {
        let Ok(mut parsed) = url::Url::parse(&self.instance_base_url) else {
            return;
        };
        if !is_cleartext_remote(&parsed) {
            return;
        }
        // Rewritten from the parsed URL, not by string substitution: a
        // case-sensitive `replacen("http://", …)` missed `HTTP://host`, `http:host`
        // and `http:/host` — all of which parse as `http` — so the warning claimed an
        // upgrade while every request still went out in the clear. The trailing `/`
        // `Url` adds to an empty path is trimmed to match what `save_settings` stores.
        if parsed.set_scheme("https").is_err() {
            return;
        }
        let upgraded = parsed.as_str().trim_end_matches('/').to_string();
        // Only into an instance that is otherwise valid. Anything else stays as
        // written and unusable (see `parse`) — and its user name, which may carry a
        // password, must not reach the log line below.
        if instance_url_problem(&upgraded).is_some() {
            return;
        }
        tracing::warn!(
            from = %self.instance_base_url,
            to = %upgraded,
            "settings.json specified a plaintext instance URL; upgrading to https so credentials are not sent in the clear"
        );
        self.instance_base_url = upgraded;
    }

    /// Writes `settings.json`. **Blocking** file I/O — async callers run it on a
    /// blocking thread.
    pub fn save(&self) -> Result<()> {
        self.save_to(&settings_path()?)
    }

    /// What a settings write starts from: `settings.json` as it is now, rather than
    /// this process's snapshot. **Blocking** file I/O.
    ///
    /// A second instance of the app shares the file. Editing the in-memory snapshot
    /// meant instance A's next preset save wrote back everything A had loaded at
    /// launch, silently reverting instance B's change in between — a guardrail such
    /// as actions being switched off included. The connection fields (instance,
    /// client id, callback port) stay this process's own: they are bound to its
    /// signed-in session and its caches, and only `save_settings` re-points those. A
    /// file that is missing, unreadable or unparseable yields `snapshot` unchanged,
    /// and the write proceeds as it did before.
    pub fn rebased_on_disk(snapshot: Self) -> Self {
        match settings_path() {
            Ok(path) => Self::rebased_on(&path, snapshot),
            Err(_) => snapshot,
        }
    }

    fn rebased_on(path: &Path, snapshot: Self) -> Self {
        let Some(mut on_disk) = fs::read_to_string(path)
            .ok()
            .and_then(|text| Self::parse(&text).ok())
        else {
            return snapshot;
        };
        on_disk.instance_base_url = snapshot.instance_base_url;
        on_disk.client_id = snapshot.client_id;
        on_disk.callback_port = snapshot.callback_port;
        on_disk
    }

    /// Atomic ([`crate::paths::write_atomic`]), so a crash mid-write never leaves a
    /// half-written file the next launch cannot parse; owner-only, like the audit log
    /// and run history.
    fn save_to(&self, path: &Path) -> Result<()> {
        let dir = path
            .parent()
            .context("settings path has no parent directory")?;
        fs::create_dir_all(dir).context("create settings dir")?;
        let text = serde_json::to_string_pretty(self).context("serialize settings")?;
        crate::paths::write_atomic(path, text.as_bytes(), true).context("write settings")
    }
}

/// Where an unparseable `settings.json` is moved: beside it, stamped so a second
/// corruption never overwrites the first one's evidence.
fn quarantine_path(path: &Path, now: chrono::DateTime<chrono::Utc>) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".corrupt-{}", now.format("%Y%m%dT%H%M%SZ")));
    path.with_file_name(name)
}

fn settings_path() -> Result<PathBuf> {
    Ok(crate::paths::app_dir()
        .context("locate project config dir")?
        .join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A distinct temp path per test (tests run in parallel) that doesn't exist yet.
    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("npt-settings-{}-{tag}.json", std::process::id()))
    }

    #[test]
    fn round_trips_non_default_settings_through_disk() {
        let path = temp_path("roundtrip");
        let _ = fs::remove_file(&path);
        let original = Settings {
            instance_base_url: "https://eu.ninjarmm.com".into(),
            client_id: Some("client-abc".into()),
            callback_port: 12000,
            install_window_days: 14,
            sla_days: 7,
            sla_by_severity: SlaBySeverity {
                critical: Some(3),
                ..SlaBySeverity::default()
            },
            // Optional switched back on to an SLA, Low switched off: both directions
            // away from the default have to survive the disk.
            sla_exempt: SlaExempt {
                low: true,
                ..SlaExempt::NONE
            },
            presets: vec![Preset {
                name: "Servers".into(),
                filter: FilterParams::default(),
                patch_type: Some("OS".into()),
                statuses: Some(vec!["PENDING".into()]),
                install_days: Some(45),
            }],
            auto_check_updates: false,
            actions: ActionSettings {
                enabled: true,
                os_patch_script_id: Some(123),
                max_devices_per_action: 10,
                ..ActionSettings::default()
            },
            exploit_data: true,
        };

        original.save_to(&path).expect("save");
        let loaded = Settings::load_from(&path).expect("load");

        assert_eq!(loaded.instance_base_url, "https://eu.ninjarmm.com");
        assert_eq!(loaded.client_id.as_deref(), Some("client-abc"));
        assert_eq!(loaded.callback_port, 12000);
        assert_eq!(loaded.install_window_days, 14);
        assert_eq!(loaded.sla_days, 7);
        assert_eq!(loaded.sla_by_severity.critical, Some(3));
        assert_eq!(loaded.sla_by_severity.important, None);
        assert_eq!(
            loaded.sla_exempt,
            SlaExempt {
                low: true,
                ..SlaExempt::NONE
            }
        );
        assert!(!loaded.auto_check_updates);
        assert!(loaded.actions.enabled);
        assert_eq!(loaded.actions.os_patch_script_id, Some(123));
        assert_eq!(loaded.actions.max_devices_per_action, 10);
        assert_eq!(loaded.presets.len(), 1);
        assert_eq!(loaded.presets[0].name, "Servers");
        assert_eq!(loaded.presets[0].install_days, Some(45));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn missing_file_yields_defaults() {
        let path = temp_path("missing");
        let _ = fs::remove_file(&path);
        let loaded = Settings::load_from(&path).expect("load missing");
        assert_eq!(loaded.instance_base_url, DEFAULT_BASE_URL);
        assert_eq!(loaded.callback_port, DEFAULT_CALLBACK_PORT);
        assert!(loaded.auto_check_updates);
        assert!(loaded.presets.is_empty());
    }

    #[test]
    fn malformed_json_is_an_error_not_a_silent_reset() {
        let path = temp_path("malformed");
        fs::write(&path, "{ this is not valid json ").expect("write");
        let result = Settings::load_from(&path);
        assert!(
            result.is_err(),
            "a corrupted config must surface as an error"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn older_files_without_new_fields_fall_back_to_defaults() {
        // A settings file written before `presets`/`autoCheckUpdates` existed.
        let path = temp_path("legacy");
        fs::write(
            &path,
            r#"{
                "instanceBaseUrl": "https://us2.ninjarmm.com",
                "callbackPort": 11434,
                "installWindowDays": 30,
                "slaDays": 30
            }"#,
        )
        .expect("write");
        let loaded = Settings::load_from(&path).expect("load legacy");
        assert!(loaded.presets.is_empty());
        assert!(
            loaded.auto_check_updates,
            "a missing autoCheckUpdates defaults to enabled"
        );
        assert!(
            loaded.exploit_data,
            "a missing exploitData defaults to enabled"
        );
        // A file from before per-severity SLAs has no overrides: every band ages
        // against the single window it was configured with.
        assert_eq!(loaded.sla_by_severity, SlaBySeverity::default());
        assert_eq!(loaded.sla_policy().window_for(Severity::Critical), Some(30));
        // …and gets the No-SLA default: Optional only, so an existing install's
        // optional backlog stops counting against its SLA without being asked.
        assert_eq!(
            loaded.sla_exempt,
            SlaExempt {
                optional: true,
                ..SlaExempt::NONE
            }
        );
        assert_eq!(loaded.sla_policy().window_for(Severity::Optional), None);
        assert_eq!(
            loaded.sla_policy().window_for(Severity::Unknown),
            Some(30),
            "Unknown has no switch: an unrated patch keeps the default window"
        );
        // The load-bearing migration guarantee: an install that predates patch
        // actions stays read-only. If this ever flips, every existing deployment
        // would start requesting the `management` scope without being asked.
        assert!(
            !loaded.actions.enabled,
            "a settings file with no `actions` block must not enable the write path"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn a_partial_actions_block_keeps_the_remaining_guardrails() {
        // A file that enables actions but predates the newer guardrail fields must
        // still get their safe defaults rather than zero/empty.
        let path = temp_path("partial-actions");
        fs::write(
            &path,
            r#"{
                "instanceBaseUrl": "https://us2.ninjarmm.com",
                "callbackPort": 11434,
                "installWindowDays": 30,
                "slaDays": 30,
                "actions": { "enabled": true }
            }"#,
        )
        .expect("write");
        let loaded = Settings::load_from(&path).expect("load partial");

        assert!(loaded.actions.enabled);
        assert_eq!(
            loaded.actions.max_devices_per_action,
            DEFAULT_MAX_DEVICES_PER_ACTION
        );
        assert_eq!(loaded.actions.concurrency, DEFAULT_ACTION_CONCURRENCY);
        assert_eq!(loaded.actions.max_orgs_per_action, 1);
        assert_eq!(loaded.actions.run_as, DEFAULT_RUN_AS);
        assert!(!loaded.actions.allow_offline_targets);
        let _ = fs::remove_file(&path);
    }
    /// A file naming only some bands loads, and the rest fall back to the default.
    #[test]
    fn a_partial_sla_block_loads_and_falls_back_per_band() {
        let cfg = Settings::parse(
            r#"{
                "instanceBaseUrl": "https://us2.ninjarmm.com",
                "callbackPort": 11434,
                "installWindowDays": 30,
                "slaDays": 45,
                "slaBySeverity": { "critical": 7 }
            }"#,
        )
        .expect("parse");
        let policy = cfg.sla_policy();
        assert_eq!(policy.window_for(Severity::Critical), Some(7));
        assert_eq!(policy.window_for(Severity::Important), Some(45));
        assert_eq!(
            policy.window_for(Severity::Unknown),
            Some(45),
            "an unmapped severity has no override of its own"
        );
    }

    /// A partial No-SLA block keeps the default for every band it does not name — so
    /// switching Low off does not quietly switch Optional back on — and an explicit
    /// `false` is kept.
    #[test]
    fn a_partial_no_sla_block_keeps_the_default_for_unnamed_bands() {
        let parse = |block: &str| {
            Settings::parse(&format!(
                r#"{{
                    "instanceBaseUrl": "https://us2.ninjarmm.com",
                    "callbackPort": 11434,
                    "installWindowDays": 30,
                    "slaDays": 30,
                    "slaExempt": {block}
                }}"#
            ))
            .expect("parse")
            .sla_exempt
        };
        let low = parse(r#"{ "low": true }"#);
        assert!(low.low && low.optional, "{low:?}");
        let cleared = parse(r#"{ "optional": false }"#);
        assert_eq!(cleared, SlaExempt::NONE);
    }

    /// A band with No SLA has no window, whatever override it still carries, and
    /// every other band keeps its own.
    #[test]
    fn a_no_sla_band_has_no_window() {
        let policy = SlaPolicy {
            default_days: 30,
            by_severity: SlaBySeverity {
                low: Some(90),
                ..SlaBySeverity::default()
            },
            exempt: SlaExempt {
                low: true,
                ..SlaExempt::NONE
            },
        };
        assert_eq!(policy.window_for(Severity::Low), None);
        assert_eq!(policy.window_for(Severity::Optional), Some(30));
        assert_eq!(policy.window_for(Severity::Critical), Some(30));
    }

    /// Save-time validation rejects these, but a hand-edited file can hold anything
    /// and the windows reach `Duration::days`, which panics on overflow.
    #[test]
    fn the_sla_policy_clamps_every_window() {
        let cfg = Settings {
            sla_days: i64::MAX,
            sla_by_severity: SlaBySeverity {
                critical: Some(0),
                low: Some(-5),
                optional: Some(i64::MAX),
                ..SlaBySeverity::default()
            },
            ..Settings::default()
        };
        let policy = SlaPolicy {
            exempt: SlaExempt::NONE,
            ..cfg.sla_policy()
        };
        assert_eq!(policy.default_days, MAX_WINDOW_DAYS);
        assert_eq!(policy.window_for(Severity::Critical), Some(1));
        assert_eq!(policy.window_for(Severity::Low), Some(1));
        assert_eq!(policy.window_for(Severity::Optional), Some(MAX_WINDOW_DAYS));
        assert_eq!(policy.window_for(Severity::Moderate), Some(MAX_WINDOW_DAYS));
    }

    #[test]
    fn the_sla_policy_describes_its_overrides_in_severity_order() {
        let mut policy = SlaPolicy::default();
        assert_eq!(policy.describe(), "30 days (default); no SLA: Optional");
        policy.exempt = SlaExempt::NONE;
        assert_eq!(policy.describe(), "30 days (default)");
        policy.by_severity.important = Some(14);
        policy.by_severity.critical = Some(1);
        assert_eq!(
            policy.describe(),
            "30 days (default); Critical 1 day, Important 14 days"
        );
        // A band with No SLA is named only in its own clause; the override it kept
        // applies to nothing, so it is not listed as a window.
        policy.by_severity.low = Some(90);
        policy.exempt.low = true;
        policy.exempt.optional = true;
        assert_eq!(
            policy.describe(),
            "30 days (default); Critical 1 day, Important 14 days; no SLA: Low, Optional"
        );
    }

    #[test]
    fn an_out_of_range_override_is_found() {
        let ok = SlaBySeverity {
            critical: Some(1),
            optional: Some(MAX_WINDOW_DAYS),
            ..SlaBySeverity::default()
        };
        assert_eq!(ok.first_out_of_range(), None);
        let bad = SlaBySeverity {
            moderate: Some(0),
            ..ok
        };
        assert_eq!(bad.first_out_of_range(), Some(Severity::Moderate));
    }

    /// `save_settings` refuses plaintext at the IPC boundary, but settings.json is a
    /// plain file in the config directory: a hand-edited `http://` host used to
    /// survive a restart, and then every token request, refresh grant and API call
    /// for that session went out in the clear carrying the bearer token — and, on the
    /// token endpoint, the client secret.
    #[test]
    fn a_plaintext_instance_url_is_upgraded_on_load() {
        let mut cfg = Settings {
            instance_base_url: "http://app.ninjarmm.com".into(),
            ..Settings::default()
        };
        cfg.enforce_https_instance();
        assert_eq!(cfg.instance_base_url, "https://app.ninjarmm.com");
    }

    /// The upgrade used to be a case-sensitive `replacen("http://", …)` while the
    /// check read the parsed (lowercased, lenient) scheme, so these spellings were
    /// detected, logged as "upgrading", and then left in cleartext.
    #[test]
    fn every_spelling_of_a_plaintext_instance_url_is_upgraded_on_load() {
        for url in [
            "HTTP://eu.ninjarmm.com",
            "Http://eu.ninjarmm.com",
            "http:eu.ninjarmm.com",
            "http:/eu.ninjarmm.com",
            "http://eu.ninjarmm.com/",
        ] {
            let mut cfg = Settings {
                instance_base_url: url.into(),
                ..Settings::default()
            };
            cfg.enforce_https_instance();
            assert_eq!(
                cfg.instance_base_url, "https://eu.ninjarmm.com",
                "{url} must be upgraded"
            );
        }
    }

    /// Only scheme, host and port: a user name moves the host
    /// (`https://us2.ninjarmm.com@evil.example` is `evil.example`), and a query,
    /// fragment or path would swallow or misdirect every endpoint appended to it.
    #[test]
    fn an_instance_is_only_an_origin() {
        for valid in [
            "https://us2.ninjarmm.com",
            "https://us2.ninjarmm.com/",
            "https://us2.ninjarmm.com:8443",
            "HTTPS://US2.ninjarmm.com",
            "http://127.0.0.1:8080",
            "http://localhost",
        ] {
            assert_eq!(instance_url_problem(valid), None, "{valid}");
        }
        for invalid in [
            "https://us2.ninjarmm.com@evil.example",
            "https://user:secret@us2.ninjarmm.com",
            "https://us2.ninjarmm.com?",
            "https://us2.ninjarmm.com?region=eu",
            "https://us2.ninjarmm.com#",
            "https://us2.ninjarmm.com#frag",
            "https://us2.ninjarmm.com/ws",
            "https://evil.example\\@us2.ninjarmm.com",
            "http://eu.ninjarmm.com",
            "ftp://us2.ninjarmm.com",
            "us2.ninjarmm.com",
        ] {
            assert!(instance_url_problem(invalid).is_some(), "{invalid}");
        }
    }

    fn loaded(instance: &str) -> Settings {
        let text = serde_json::to_string(&Settings {
            instance_base_url: instance.into(),
            client_id: Some("client-on-disk".into()),
            ..Settings::default()
        })
        .unwrap();
        Settings::parse(&text).expect("parses")
    }

    /// A stored instance Settings would refuse is not repaired: the instance and
    /// client id key the saved sign-ins, the first-seen ledger and the snapshots, so
    /// a rewrite would orphan them. It loads as written (and `AuthState` refuses to
    /// use it), plaintext included — upgrading `http://user:pw@host` would log the
    /// password and still leave a user name in front of the host.
    #[test]
    fn an_instance_settings_would_refuse_loads_as_written() {
        for stored in [
            "https://us2.ninjarmm.com@evil.example",
            "http://user:secret@eu.ninjarmm.com",
            "https://us2.ninjarmm.com/ws?x=1",
        ] {
            let cfg = loaded(stored);
            assert_eq!(cfg.instance_base_url, stored);
            assert_eq!(cfg.client_id.as_deref(), Some("client-on-disk"));
        }
    }

    /// A valid stored instance is never rewritten, however it is spelled: the
    /// spelling is part of the tenant label every saved artifact is keyed by.
    #[test]
    fn a_valid_instance_loads_unchanged() {
        for stored in [
            "HTTPS://US2.ninjarmm.com",
            "https://us2.ninjarmm.com:443",
            "https://app.ninjarmm.com",
        ] {
            assert_eq!(loaded(stored).instance_base_url, stored);
        }
    }

    /// Loopback is what a local mock server uses, and `require_https_instance`
    /// permits it for the same reason — upgrading it would break that setup.
    #[test]
    fn a_loopback_instance_url_is_left_alone() {
        for url in [
            "http://127.0.0.1:8080",
            "http://localhost:3000",
            "https://app.ninjarmm.com",
        ] {
            let mut cfg = Settings {
                instance_base_url: url.into(),
                ..Settings::default()
            };
            cfg.enforce_https_instance();
            assert_eq!(cfg.instance_base_url, url, "{url} must be preserved");
        }
    }

    /// A corrupt file used to become the defaults silently, and the next save of
    /// any setting overwrote the operator's real configuration with them. It is
    /// now moved aside first, so the evidence survives and the save cannot touch it.
    #[test]
    fn a_corrupt_file_is_moved_aside_before_defaults_are_used() {
        let dir = std::env::temp_dir().join(format!("npt-settings-corrupt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("settings.json");
        fs::write(&path, "{ \"instanceBaseUrl\": ").expect("write");
        let now = chrono::DateTime::from_timestamp(1_790_000_000, 0).expect("ts");

        let loaded = Settings::load_or_quarantine(&path, now);

        assert_eq!(loaded.instance_base_url, DEFAULT_BASE_URL);
        assert!(
            !path.exists(),
            "the corrupt file must not stay where a save would overwrite it"
        );
        let aside = quarantine_path(&path, now);
        assert_eq!(
            aside.file_name().unwrap().to_string_lossy(),
            "settings.json.corrupt-20260921T141320Z"
        );
        assert_eq!(
            fs::read_to_string(&aside).expect("kept"),
            "{ \"instanceBaseUrl\": "
        );

        // A later save writes a fresh file and leaves the evidence alone.
        loaded.save_to(&path).expect("save");
        assert!(aside.exists());
        assert!(Settings::load_from(&path).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A missing file is a first run, not a corruption: nothing is moved.
    #[test]
    fn a_missing_file_is_not_quarantined() {
        let path = temp_path("quarantine-missing");
        let _ = fs::remove_file(&path);
        let loaded = Settings::load_or_quarantine(&path, chrono::Utc::now());
        assert_eq!(loaded.callback_port, DEFAULT_CALLBACK_PORT);
    }

    /// A second app instance's change on disk survives this instance's next write:
    /// the write starts from the file, not from what was loaded at launch. Only the
    /// connection fields stay this process's own.
    #[test]
    fn a_write_starts_from_the_file_so_another_instances_change_survives() {
        let path = temp_path("rebase");
        let ours = Settings {
            instance_base_url: "https://eu.ninjarmm.com".into(),
            client_id: Some("ours".into()),
            actions: ActionSettings {
                enabled: true,
                ..ActionSettings::default()
            },
            ..Settings::default()
        };
        // Instance B, sharing the file, switched actions off and changed tenant.
        let theirs = Settings {
            instance_base_url: "https://app.ninjarmm.com".into(),
            client_id: Some("theirs".into()),
            callback_port: ours.callback_port + 1,
            sla_days: 3,
            ..Settings::default()
        };
        theirs.save_to(&path).expect("save");

        let next = Settings::rebased_on(&path, ours.clone());
        assert!(!next.actions.enabled, "B's guardrail is not reverted");
        assert_eq!(next.sla_days, 3);
        assert_eq!(next.instance_base_url, ours.instance_base_url);
        assert_eq!(next.client_id, ours.client_id);
        assert_eq!(next.callback_port, ours.callback_port);

        // Unparseable or missing: the snapshot, as before.
        fs::write(&path, b"{ not json").unwrap();
        assert!(Settings::rebased_on(&path, ours.clone()).actions.enabled);
        let _ = fs::remove_file(&path);
        assert!(Settings::rebased_on(&path, ours).actions.enabled);
    }

    /// The save goes through a temporary file and a rename, leaves no temporary
    /// behind, and the result is owner-only like the audit log.
    #[test]
    fn saving_replaces_the_file_atomically_and_owner_only() {
        let dir = std::env::temp_dir().join(format!("npt-settings-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");

        Settings::default().save_to(&path).expect("first save");
        let edited = Settings {
            sla_days: 9,
            ..Settings::default()
        };
        edited.save_to(&path).expect("overwrite");

        assert_eq!(Settings::load_from(&path).expect("load").sla_days, 9);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .flatten()
            .map(|e| e.file_name())
            .filter(|n| n != "settings.json")
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files left behind: {leftovers:?}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
