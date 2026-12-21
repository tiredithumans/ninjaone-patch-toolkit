use serde::Serialize;
use tauri::State;

use crate::error::UiError;
use crate::model::{DeviceGroup, Location, Organization, Role};
use crate::state::AppState;

/// The reference lists all come from the same tenant-scoped cache
/// (`AppState::lookups`), which the device→row join already populates. Fetching them
/// per command instead meant startup pulled organizations and roles twice — once for
/// the dropdowns and again for the join — and a scope change re-fetched locations
/// every time.
#[tauri::command]
pub async fn list_orgs(state: State<'_, AppState>) -> Result<Vec<Organization>, UiError> {
    let lookups = state.lookups().await.map_err(UiError::from)?;
    Ok(lookups.orgs.clone())
}

/// Locations belonging to any of `org_ids`; an empty list means every organization.
///
/// Served from the same cache, rather than from `/organization/{id}/locations` per
/// selected org. With the organization facet multi-select, the per-org endpoint would
/// have meant one round trip per tick of a checkbox — and the rows it returns are
/// already in memory, `organizationId` and all.
///
/// An error when their fetch failed, though the lookups as a whole did not: an empty
/// list reads as "this tenant has none", and the frontend then drops the locations the
/// operator had picked, widening the next query's scope.
#[tauri::command]
pub async fn list_locations(
    state: State<'_, AppState>,
    org_ids: Vec<i64>,
) -> Result<Vec<Location>, UiError> {
    let lookups = state.lookups().await.map_err(UiError::from)?;
    if let Some(error) = &lookups.locations_error {
        return Err(UiError::new(error.clone()));
    }
    Ok(lookups
        .locations
        .iter()
        .filter(|l| org_ids.is_empty() || l.organization_id.is_some_and(|id| org_ids.contains(&id)))
        .cloned()
        .collect())
}

#[tauri::command]
pub async fn list_roles(state: State<'_, AppState>) -> Result<Vec<Role>, UiError> {
    let lookups = state.lookups().await.map_err(UiError::from)?;
    Ok(lookups.roles.clone())
}

/// NinjaOne device groups, for the Group facet. Empty when the tenant has none or
/// the token may not list them; an error when their fetch failed any other way.
#[tauri::command]
pub async fn list_device_groups(state: State<'_, AppState>) -> Result<Vec<DeviceGroup>, UiError> {
    let lookups = state.lookups().await.map_err(UiError::from)?;
    if let Some(error) = &lookups.device_groups_error {
        return Err(UiError::new(error.clone()));
    }
    Ok(lookups.device_groups.clone())
}

/// Makes the next `list_*` call fetch again if a list failed to load; see
/// [`AppState::forget_failed_lookups`]. For the pickers' Retry.
#[tauri::command]
pub fn forget_failed_lookups(state: State<'_, AppState>) {
    state.forget_failed_lookups();
}

/// Starts the whole-fleet device inventory fetch ahead of the first query.
///
/// Every query needs the inventory, whatever its scope or patch type, and it is the
/// one `after`-paged whole-fleet fetch: 500 devices a request, in sequence. Nothing
/// used to ask for it until the operator pressed Run, so the first query of a
/// session waited on all of it. The frontend calls this as the session becomes
/// signed in, beside the lookups; a Run that arrives meanwhile joins this fetch at
/// the cache's single-flight gate rather than starting its own.
///
/// Only the inventory: the patch feeds depend on what the operator is about to ask
/// for, and warming a six-figure feed nobody queries is the opposite of a saving.
/// A failure is the first query's to report — it fetches again and says why.
#[tauri::command]
pub async fn prewarm_fleet(state: State<'_, AppState>) -> Result<(), UiError> {
    if let Err(err) = state.fleet_devices_with_time(None).await {
        tracing::debug!(
            error = format!("{err:#}").as_str(),
            "inventory prewarm failed"
        );
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeClass {
    pub value: &'static str,
    pub label: &'static str,
}

/// The patch-relevant NinjaOne node classes offered as the coarse "OS Type" facet.
#[tauri::command]
pub fn list_node_classes() -> Vec<NodeClass> {
    [
        ("WINDOWS_SERVER", "Windows Server"),
        ("WINDOWS_WORKSTATION", "Windows Workstation"),
        ("MAC_SERVER", "macOS Server"),
        ("MAC", "macOS"),
        ("LINUX_SERVER", "Linux Server"),
        ("LINUX_WORKSTATION", "Linux Workstation"),
    ]
    .into_iter()
    .map(|(value, label)| NodeClass { value, label })
    .collect()
}
