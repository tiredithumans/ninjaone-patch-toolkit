//! [`TenantCache`]: the one protocol every TTL'd whole-fleet/lookup slot uses.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use jiff::Timestamp;

use super::stamp::Stamp;
use super::{FORCE_MIN_INTERVAL, TenantKey};

/// How long a degraded [`Fetched`] entry may be served, whatever TTL the caller
/// asks for — the first time. Each consecutive degraded store for the same tenant
/// doubles it (see [`degraded_cap`]), and the caller's TTL still bounds it.
///
/// Not zero ("don't store"): a token that permanently cannot list `/groups` would
/// then refetch the organizations and roles on every query, and a health feed it
/// cannot read would re-page the whole device inventory with it. The floor a forced
/// refresh gets is the right bound — a minute of a blank picker, not five, and not
/// fifteen minutes of reboot reasons silently missing.
const DEGRADED_TTL: Duration = FORCE_MIN_INTERVAL;

/// The cap for the `streak`-th consecutive degraded store (1-based): one
/// [`DEGRADED_TTL`], then doubling. An optional feed that fails every time — a
/// token that cannot read the health feed — used to throw the whole slot away every
/// minute, re-paging the entire device inventory with it; a blip still costs one
/// minute, a permanent failure backs off towards the slot's own TTL.
fn degraded_cap(streak: u32) -> Duration {
    DEGRADED_TTL.saturating_mul(1u32 << streak.saturating_sub(1).min(16))
}

/// What a fetch closure hands [`TenantCache::get_or_fetch`]: the value, and whether
/// it is only partial because an optional sub-feed failed and was replaced by an
/// empty fallback.
pub(super) struct Fetched<T> {
    pub(super) value: T,
    pub(super) degraded: bool,
}

impl<T> Fetched<T> {
    /// A fetch with nothing optional in it, or whose optional parts all arrived.
    pub(super) fn complete(value: T) -> Self {
        Self {
            value,
            degraded: false,
        }
    }
}

/// One tenant-stamped, TTL'd, epoch-gated, single-flight cache slot.
///
/// The same protocol was written out four times in `state.rs` — once for lookups,
/// once for the device inventory, and twice for the current-patch families via
/// `current_family`. Each copy had to get the same sequence right:
///
/// 1. sample the epoch on *entry*, before anything else;
/// 2. probe the slot (tenant match **and** within the TTL) and return a hit;
/// 3. take the single-flight gate, so the loser of a race waits instead of paging a
///    six-figure feed a second time;
/// 4. re-probe under the gate — this is what turns that wait into a cache hit;
/// 5. store only if the epoch is unchanged when the slot lock is retaken, and only
///    under a capped TTL ([`degraded_cap`]) if the fetch was degraded.
///
/// The epoch check is the subtle part and it is not optional: without it, a fetch
/// already in flight when an invalidation lands writes its pre-invalidation rows
/// straight back and restarts the TTL on exactly the data the caller wanted gone.
/// The tenant stamp cannot cover that case, because a sign-out or a post-action
/// invalidation is the *same* tenant.
///
/// The epoch is sampled at entry rather than after the gate because the caller
/// read its tenant key before calling. Sampled after the gate, a tenant switch that
/// landed while this caller was parked behind another fetch went unseen, and the
/// store proceeded under the departed tenant's key. The price is that a caller
/// which waited across a same-tenant invalidation does not cache its (fresh)
/// fetch; the next caller does.
///
/// The degraded cap exists because "an optional feed failed, fall back to empty"
/// used to be cached exactly like a clean fetch: a `/groups` blip left the Group
/// filter empty for the full five-minute lookup TTL, a health-feed blip hid every
/// reboot reason for the fifteen-minute inventory TTL, and a forced refresh cleared
/// neither.
///
/// Prose did not keep the four copies in step. `lookups_epoch`'s field comment used
/// to read "Mirrors `devices_epoch`/`current_epoch`, which the lookups cache was
/// missing" — the epoch check was simply absent there until someone noticed, and
/// the lookups slot also never grew the gate at all. Both are now structural: a
/// fifth cache cannot be added without the protocol, because the protocol is the
/// type.
///
/// A value displaced from the slot (by an invalidation or a store) is dropped only
/// after the slot lock is released. The slot holds whole-fleet `Vec`s, and freeing
/// six figures of rows under a `std` mutex on an async worker stalls every other
/// reader of the slot for the length of that free.
pub(crate) struct TenantCache<T> {
    slot: Mutex<Option<CacheEntry<T>>>,
    /// Bumped by [`TenantCache::invalidate`] before it clears the slot, and re-read
    /// under the slot lock at the store. Both interleavings of a racing write lose:
    /// one that stores before the clear is wiped by it, one that stores after sees
    /// the new epoch and declines.
    epoch: AtomicU64,
    /// The single-flight gate. Held across `.await`, so a `tokio` mutex rather than
    /// a `std` one. It also holds the last failed fetch, so callers that queued
    /// behind it return that error instead of re-running the fetch one after
    /// another — the same shape as auth's `refresh_lock`.
    fetch_lock: tokio::sync::Mutex<Option<FetchFailure>>,
    /// Counts the failures recorded under `fetch_lock`. Readable without the gate,
    /// so a caller notes it on entry and can tell, once it holds the gate, whether a
    /// fetch failed while it was parked.
    failures: AtomicU64,
}

/// The last failed fetch, shared with the callers parked behind it.
struct FetchFailure {
    /// A failure under one tenant says nothing about another.
    tenant: TenantKey,
    message: String,
}

struct CacheEntry<T> {
    /// When the fetch finished: both clocks for the TTL comparison (see [`Stamp`]),
    /// and the wall-clock half for the UI's "patch data as of …" label.
    stamp: Stamp,
    /// The longest this entry may be served regardless of the caller's TTL:
    /// [`degraded_cap`] for a degraded fetch, unbounded otherwise.
    cap: Duration,
    /// How many degraded stores in a row this entry ends (0 for a clean one). Read
    /// off the entry it displaces, so an invalidation — which empties the slot —
    /// or a tenant change starts the backoff over.
    degraded_streak: u32,
    tenant: TenantKey,
    /// Behind an `Arc` so a hit is a refcount bump rather than a deep copy of a
    /// whole-fleet `Vec`.
    value: Arc<T>,
}

impl<T> Default for TenantCache<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
            epoch: AtomicU64::new(0),
            fetch_lock: tokio::sync::Mutex::new(None),
            failures: AtomicU64::new(0),
        }
    }
}

impl<T> TenantCache<T> {
    /// A live entry for `tenant`, or `None` on a miss, a tenant change, or past
    /// `ttl` (or the entry's own cap, if shorter). One definition, used by both the
    /// pre-lock probe and the post-gate re-check so the two cannot disagree about
    /// what "fresh" means.
    pub(super) fn peek(&self, tenant: &TenantKey, ttl: Duration) -> Option<(Arc<T>, Timestamp)> {
        let guard = self.slot.lock().ok()?;
        let entry = guard.as_ref()?;
        (entry.tenant == *tenant && entry.stamp.age(Stamp::now()) < ttl.min(entry.cap))
            .then(|| (entry.value.clone(), entry.stamp.wall))
    }

    /// `tenant`'s entry however old it is — for a caller that wants a *hint* and
    /// checks what it does with it, like the slice plan, whose slices are sized
    /// against the feed before any is paged. Never a substitute for [`Self::peek`]
    /// where the value is the answer.
    pub(super) fn peek_stale(&self, tenant: &TenantKey) -> Option<Arc<T>> {
        let guard = self.slot.lock().ok()?;
        let entry = guard.as_ref()?;
        (entry.tenant == *tenant).then(|| entry.value.clone())
    }

    /// Serves `tenant`'s entry, fetching it if there isn't a fresh one.
    ///
    /// `ttl` is a parameter rather than a field because the current-patch families
    /// use two: a normal re-filter accepts `CURRENT_PATCHES_TTL`, while a forced
    /// refresh drops to `FORCE_MIN_INTERVAL` so a fast auto-refresh cadence cannot
    /// become a refetch loop.
    ///
    /// A failed fetch is shared, like a successful one: a caller that was parked at
    /// the gate while the leader's fetch failed returns that error rather than
    /// running the whole fetch again. Without it each waiter took the gate in turn
    /// and re-ran the fetch serially, so four lookups against an unreachable
    /// instance took about five minutes to fail. A caller that arrives after the
    /// failure fetches afresh.
    ///
    /// The slot lock is never held across the fetch.
    pub(super) async fn get_or_fetch<F, Fut>(
        &self,
        tenant: &TenantKey,
        ttl: Duration,
        label: &'static str,
        fetch: F,
    ) -> Result<(Arc<T>, Timestamp)>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Fetched<T>>>,
    {
        // Before the gate, not after it: `tenant` was read before this call, so an
        // invalidation during the wait must decline this caller's store too.
        let epoch = self.epoch.load(Ordering::SeqCst);
        if let Some(hit) = self.peek(tenant, ttl) {
            return Ok(hit);
        }
        let failures_before = self.failures.load(Ordering::Acquire);
        let mut last_failure = self.fetch_lock.lock().await;
        // Re-probe under the gate: the winner of the race has usually stored by now,
        // which is what makes waiting cheaper than fetching.
        if let Some(hit) = self.peek(tenant, ttl) {
            return Ok(hit);
        }
        if self.failures.load(Ordering::Acquire) != failures_before
            && let Some(failure) = last_failure.as_ref()
            && failure.tenant == *tenant
        {
            anyhow::bail!("{}", failure.message);
        }
        let Fetched { value, degraded } = match fetch().await {
            Ok(fetched) => fetched,
            Err(e) => {
                *last_failure = Some(FetchFailure {
                    tenant: tenant.clone(),
                    message: format!("{e:#}"),
                });
                self.failures.fetch_add(1, Ordering::AcqRel);
                return Err(e);
            }
        };
        let value = Arc::new(value);
        let stamp = Stamp::now();
        let mut displaced = None;
        if let Ok(mut guard) = self.slot.lock() {
            if self.epoch.load(Ordering::SeqCst) == epoch {
                let degraded_streak = match (degraded, guard.as_ref()) {
                    (false, _) => 0,
                    (true, Some(prev)) if prev.tenant == *tenant => prev.degraded_streak + 1,
                    (true, _) => 1,
                };
                let cap = if degraded {
                    degraded_cap(degraded_streak)
                } else {
                    Duration::MAX
                };
                if degraded {
                    tracing::debug!("{label} fetched degraded; caching for {cap:?} only");
                }
                displaced = guard.replace(CacheEntry {
                    stamp,
                    cap,
                    degraded_streak,
                    tenant: tenant.clone(),
                    value: value.clone(),
                });
            } else {
                tracing::debug!("{label} invalidated mid-fetch; not caching");
            }
        }
        // The slot lock is released by now, so the displaced rows are freed outside it.
        drop(displaced);
        Ok((value, stamp.wall))
    }

    /// The current epoch, for tests asserting an invalidation happened.
    #[cfg(test)]
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Back-dates the stored entry by `by` on the monotonic clock, so a test can step
    /// past a TTL or the degraded cap without sleeping through it.
    #[cfg(test)]
    pub(super) fn age(&self, by: Duration) {
        if let Ok(mut guard) = self.slot.lock()
            && let Some(entry) = guard.as_mut()
        {
            entry.stamp.at = entry.stamp.at.checked_sub(by).expect("instant underflow");
        }
    }

    /// Drops the entry and makes any fetch already in flight decline to store.
    pub(crate) fn invalidate(&self) {
        // Bump *before* clearing, so both interleavings of a racing write lose.
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let old = match self.slot.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => None,
        };
        // Outside the lock: the entry can be a whole-fleet `Vec`.
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tenant() -> TenantKey {
        TenantKey {
            instance_base_url: "https://app.ninjarmm.com".into(),
            client_id: None,
        }
    }

    /// A partial fetch is served only until the cap, a clean one for the full TTL.
    /// Without the cap a blip on an optional feed was cached as if it were the
    /// answer: a blank Group filter for five minutes, missing reboot reasons for
    /// fifteen.
    #[tokio::test]
    async fn a_degraded_entry_expires_at_the_cap_and_a_clean_one_does_not() {
        let ttl = Duration::from_secs(300);
        let clean: TenantCache<u32> = TenantCache::default();
        let degraded: TenantCache<u32> = TenantCache::default();
        clean
            .get_or_fetch(&tenant(), ttl, "clean", || async {
                Ok(Fetched::complete(1))
            })
            .await
            .expect("clean fetch");
        degraded
            .get_or_fetch(&tenant(), ttl, "degraded", || async {
                Ok(Fetched {
                    value: 1,
                    degraded: true,
                })
            })
            .await
            .expect("degraded fetch");
        assert!(clean.peek(&tenant(), ttl).is_some());
        assert!(
            degraded.peek(&tenant(), ttl).is_some(),
            "fresh within the cap"
        );

        let past_cap = DEGRADED_TTL + Duration::from_secs(1);
        clean.age(past_cap);
        degraded.age(past_cap);
        assert!(
            clean.peek(&tenant(), ttl).is_some(),
            "a clean entry keeps its full TTL"
        );
        assert!(
            degraded.peek(&tenant(), ttl).is_none(),
            "a degraded entry must expire at the cap, not the TTL"
        );
        // The apply preview peeks with an unbounded TTL; the cap still applies.
        assert!(degraded.peek(&tenant(), Duration::MAX).is_none());
    }

    /// An `Instant` stops while the computer sleeps, so an inventory fetched last
    /// night passed for one fetched minutes ago. A clock set back is the case the
    /// `Instant` is there for: it neither voids the entry nor keeps it past the TTL.
    #[tokio::test]
    async fn an_entry_expires_on_the_wall_clock_after_a_sleep_but_not_on_a_clock_set_back() {
        let ttl = Duration::from_secs(15 * 60);
        let hour = jiff::SignedDuration::from_hours(1);
        let cache: TenantCache<u32> = TenantCache::default();
        let key = tenant();
        let store = || {
            cache.get_or_fetch(&key, Duration::ZERO, "test", || async {
                Ok(Fetched::complete(1))
            })
        };
        let move_stamp = |by: jiff::SignedDuration| {
            let mut guard = cache.slot.lock().expect("slot");
            guard.as_mut().expect("entry").stamp.wall += by;
        };

        store().await.expect("fetch");
        assert!(cache.peek(&tenant(), ttl).is_some());
        // Slept an hour: the wall clock moved on, the monotonic one did not.
        move_stamp(-hour);
        assert!(
            cache.peek(&tenant(), ttl).is_none(),
            "an hour-old entry is not fresh because the computer slept through it"
        );

        store().await.expect("fetch");
        // Set back an hour: the stamp is now in the wall clock's future.
        move_stamp(hour);
        assert!(
            cache.peek(&tenant(), ttl).is_some(),
            "a clock set back does not void a fresh entry"
        );
        cache.age(ttl + Duration::from_secs(1));
        assert!(
            cache.peek(&tenant(), ttl).is_none(),
            "nor does it extend a stale one"
        );
    }

    /// The epoch used to be sampled after the gate, while the caller's tenant key
    /// was read before it. An invalidation (a tenant switch) that landed while this
    /// caller was parked behind another fetch was invisible to it, and it stored
    /// under the departed tenant's key.
    #[tokio::test]
    async fn an_invalidation_while_parked_at_the_gate_declines_the_store() {
        let cache: Arc<TenantCache<u32>> = Arc::new(TenantCache::default());
        let (release, hold) = tokio::sync::oneshot::channel::<()>();

        // The gate holder: its fetch does not finish until released.
        let holder = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .get_or_fetch(&tenant(), Duration::MAX, "holder", || async {
                        hold.await.ok();
                        Ok(Fetched::complete(1))
                    })
                    .await
                    .expect("holder")
            })
        };
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        // The waiter: misses, then parks on the gate the holder has.
        let waiter = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .get_or_fetch(&tenant(), Duration::MAX, "waiter", || async {
                        Ok(Fetched::complete(2))
                    })
                    .await
                    .expect("waiter")
            })
        };
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }

        // A tenant switch lands while the waiter is parked.
        cache.invalidate();
        release.send(()).expect("release the holder");
        holder.await.expect("join holder");
        let (value, _) = waiter.await.expect("join waiter");
        assert_eq!(*value, 2, "the waiter still fetched for its own caller");
        assert!(
            cache.peek(&tenant(), Duration::MAX).is_none(),
            "neither fetch may store across the invalidation"
        );
    }

    /// The leader's failure used to be private: each waiter took the gate in turn
    /// and re-ran the whole fetch, so N callers against an unreachable instance
    /// failed N fetches in series.
    #[tokio::test]
    async fn waiters_parked_behind_a_failed_fetch_share_its_error() {
        use std::sync::atomic::AtomicUsize;

        let cache: Arc<TenantCache<u32>> = Arc::new(TenantCache::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let (release, hold) = tokio::sync::oneshot::channel::<()>();

        let leader = {
            let (cache, calls) = (cache.clone(), calls.clone());
            tokio::spawn(async move {
                cache
                    .get_or_fetch(&tenant(), Duration::MAX, "leader", || async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        hold.await.ok();
                        anyhow::bail!("instance unreachable")
                    })
                    .await
            })
        };
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let waiters: Vec<_> = (0..3)
            .map(|_| {
                let (cache, calls) = (cache.clone(), calls.clone());
                tokio::spawn(async move {
                    cache
                        .get_or_fetch(&tenant(), Duration::MAX, "waiter", || async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Ok(Fetched::complete(2))
                        })
                        .await
                })
            })
            .collect();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }

        release.send(()).expect("release the leader");
        assert!(leader.await.expect("join leader").is_err());
        for waiter in waiters {
            let err = waiter
                .await
                .expect("join waiter")
                .expect_err("a parked waiter returns the leader's failure");
            assert!(err.to_string().contains("instance unreachable"), "{err:#}");
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "one fetch for four callers"
        );

        // A caller arriving after the failure is not handed a stale error.
        let (value, _) = cache
            .get_or_fetch(&tenant(), Duration::MAX, "later", || async {
                Ok(Fetched::complete(3))
            })
            .await
            .expect("a later caller fetches afresh");
        assert_eq!(*value, 3);
    }

    /// A sub-feed that fails every time backs off instead of discarding the slot
    /// every minute; a clean fetch, or an invalidation, starts it over.
    #[tokio::test]
    async fn repeated_degraded_fetches_back_off_and_a_clean_one_resets() {
        let ttl = Duration::from_secs(15 * 60);
        let cache: TenantCache<u32> = TenantCache::default();
        let key = tenant();
        let store = |degraded: bool| {
            cache.get_or_fetch(&key, Duration::ZERO, "test", move || async move {
                Ok(Fetched { value: 1, degraded })
            })
        };
        let cap_now = || {
            let guard = cache.slot.lock().expect("slot");
            guard.as_ref().map(|e| e.cap)
        };

        for expected in [1, 2, 4, 8, 16] {
            store(true).await.expect("degraded fetch");
            assert_eq!(cap_now(), Some(DEGRADED_TTL * expected));
        }
        // Bounded by the caller's TTL: past it the entry is stale whatever the cap.
        cache.age(ttl + Duration::from_secs(1));
        assert!(cache.peek(&tenant(), ttl).is_none());

        store(false).await.expect("clean fetch");
        assert_eq!(cap_now(), Some(Duration::MAX));
        store(true).await.expect("degraded after clean");
        assert_eq!(
            cap_now(),
            Some(DEGRADED_TTL),
            "a clean fetch resets the backoff"
        );

        store(true).await.expect("second degraded");
        cache.invalidate();
        store(true).await.expect("degraded after invalidate");
        assert_eq!(
            cap_now(),
            Some(DEGRADED_TTL),
            "an invalidation resets the backoff"
        );
    }
}
