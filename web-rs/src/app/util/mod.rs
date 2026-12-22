//! Small, standalone view helpers shared across the app components: option/date
//! parsing, number formatting, and CSS-class pickers. They touch no `AppState`, so
//! they live here rather than bloating `app.rs`. Every helper here is JS-free and
//! unit-tests on the host target — the date pair used to reach for `js_sys::Date`
//! and so could not be tested at all; it is now plain arithmetic.
//!
//! Split by concern; every submodule is re-exported here so callers keep
//! writing `util::name`. Anything worth asserting from a component or from
//! `state.rs` lands in one of these files, never inline in a `#[component]`.

mod changelog;
mod changes;
mod column_help;
mod columns;
mod compliance;
mod device;
mod exploits;
mod filters;
mod flags;
mod format;
mod guardrails;
mod help_tip;
mod jobs;
mod live_jobs;
mod onboarding;
mod pager;
mod query;
mod refresh;
mod run_as;
mod selection;
mod shortcuts;
mod sla;
mod sort;
mod table_sort;
mod theme;
mod view_link;

pub(crate) use changelog::*;
pub(crate) use changes::*;
pub(crate) use column_help::*;
pub(crate) use columns::*;
pub(crate) use compliance::*;
pub(crate) use device::*;
pub(crate) use exploits::*;
pub(crate) use filters::*;
pub(crate) use flags::*;
pub(crate) use format::*;
pub(crate) use guardrails::*;
pub(crate) use help_tip::*;
pub(crate) use jobs::*;
pub(crate) use live_jobs::*;
pub(crate) use onboarding::*;
pub(crate) use pager::*;
pub(crate) use query::*;
pub(crate) use refresh::*;
pub(crate) use run_as::*;
pub(crate) use selection::*;
pub(crate) use shortcuts::*;
pub(crate) use sla::*;
pub(crate) use sort::*;
pub(crate) use table_sort::*;
pub(crate) use theme::*;
pub(crate) use view_link::*;

#[cfg(test)]
mod tests;
