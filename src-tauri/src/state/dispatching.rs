//! The batches being dispatched right now, device by device, so that the app's exit
//! can close the audit records they opened.
//!
//! `run_action` stores a batch's jobs only once the whole batch has returned. Until
//! then the job store knows nothing of it, and a quit left every device at
//! "dispatching": the log could not tell a device that was sent the action from one
//! still queued behind the semaphore.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{AppState, JobSession};
use crate::actions::audit::AuditEntry;
use crate::actions::{JobReport, JobState};

/// What a device still queued when the app closed records instead of a send.
pub const NOT_SENT_APP_CLOSED: &str = "not sent: the app closed while the batch was dispatching";

/// How far one device of a dispatching batch has got.
enum Turn {
    Queued,
    /// Its request is going out, or has gone and not been answered.
    Sending,
    /// Its task returned the job held beside this, writing the close itself if the
    /// job is terminal.
    Reported,
}

struct DispatchingDevice {
    turn: Turn,
    job: JobReport,
}

struct DispatchingBatch {
    instance: String,
    client_id: Option<String>,
    devices: Vec<DispatchingDevice>,
}

impl DispatchingBatch {
    /// One closing record per device whose opening record is still open.
    fn closings(&self) -> Vec<AuditEntry> {
        self.devices
            .iter()
            .filter_map(|DispatchingDevice { turn, job }| {
                let (instance, client_id) = (self.instance.clone(), self.client_id.clone());
                match turn {
                    Turn::Queued => {
                        let mut job = job.clone();
                        job.state = JobState::Skipped(NOT_SENT_APP_CLOSED.into());
                        Some(AuditEntry::closing(&job, instance, client_id))
                    }
                    Turn::Sending => Some(AuditEntry::cut_off(job, instance, client_id)),
                    Turn::Reported => (!job.state.is_terminal())
                        .then(|| AuditEntry::unresolved(job, instance, client_id)),
                }
            })
            .collect()
    }
}

/// Every batch between its opening audit records and `run_action` taking it over.
#[derive(Default)]
pub(super) struct DispatchRegistry {
    /// The app's exit has closed every batch held here. They stay listed, so a task
    /// that outlives the exit learns its device is already closed; nothing may be
    /// sent any more.
    closed: bool,
    batches: HashMap<u64, DispatchingBatch>,
}

impl DispatchRegistry {
    fn is_closed(&self, batch_id: u64) -> bool {
        self.closed && self.batches.contains_key(&batch_id)
    }
}

/// One batch's handle on the registry, shared by its dispatch tasks.
#[derive(Clone)]
pub struct DispatchTracker {
    registry: Arc<Mutex<DispatchRegistry>>,
    batch_id: u64,
}

impl DispatchTracker {
    /// The registry holds plain data that every writer leaves whole, so a panic
    /// elsewhere is no reason to lose the closes.
    fn lock(&self) -> MutexGuard<'_, DispatchRegistry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lists the batch, every device queued. `jobs` carry what a closing record names.
    pub fn register(
        &self,
        instance: String,
        client_id: Option<String>,
        jobs: Vec<JobReport>,
    ) -> RegisteredBatch {
        let mut registry = self.lock();
        // After the exit nothing here would be closed, so the batch is left out and its
        // tasks, all refused their send, close their own records.
        if !registry.closed {
            let devices = jobs
                .into_iter()
                .map(|job| DispatchingDevice {
                    turn: Turn::Queued,
                    job,
                })
                .collect();
            registry.batches.insert(
                self.batch_id,
                DispatchingBatch {
                    instance,
                    client_id,
                    devices,
                },
            );
        }
        RegisteredBatch(self.clone())
    }

    /// Marks the device as being sent, or refuses: once the exit has recorded a
    /// queued device as not sent, it must not be sent.
    #[must_use]
    pub fn begin_send(&self, device_id: i64) -> bool {
        let mut registry = self.lock();
        if registry.closed {
            return false;
        }
        if let Some(device) = device_mut(&mut registry, self.batch_id, device_id) {
            device.turn = Turn::Sending;
        }
        true
    }

    /// Records what the device's dispatch came back with. `false` when the exit has
    /// already closed its audit record, so the caller must not close it again.
    #[must_use]
    pub fn report(&self, job: &JobReport) -> bool {
        let mut registry = self.lock();
        if registry.is_closed(self.batch_id) {
            return false;
        }
        if let Some(device) = device_mut(&mut registry, self.batch_id, job.device_id) {
            device.turn = Turn::Reported;
            device.job = job.clone();
        }
        true
    }
}

fn device_mut(
    registry: &mut DispatchRegistry,
    batch_id: u64,
    device_id: i64,
) -> Option<&mut DispatchingDevice> {
    registry
        .batches
        .get_mut(&batch_id)?
        .devices
        .iter_mut()
        .find(|d| d.job.device_id == device_id)
}

/// RAII listing of a batch, so a panic or an early return in `run_action` cannot leave
/// one behind for the exit to close long after it ended.
#[must_use]
pub struct RegisteredBatch(DispatchTracker);

impl Drop for RegisteredBatch {
    fn drop(&mut self) {
        let mut registry = self.0.lock();
        if !registry.closed {
            registry.batches.remove(&self.0.batch_id);
        }
    }
}

/// Who holds a dispatched batch now, from [`AppState::take_over_batch`].
#[derive(Debug, PartialEq, Eq)]
pub enum BatchTakeover {
    /// Its jobs are stored; the poller settles them.
    Stored,
    /// The session ended mid-dispatch: nothing stored, and the caller closes the
    /// batch's unsettled jobs.
    SessionEnded,
    /// The app is closing: nothing stored, and the exit has closed them.
    AppClosed,
}

impl AppState {
    /// The handle batch `batch_id`'s dispatch tracks its devices through.
    pub fn dispatch_tracker(&self, batch_id: u64) -> DispatchTracker {
        DispatchTracker {
            registry: Arc::clone(&self.dispatching),
            batch_id,
        }
    }

    /// Moves a dispatched batch from the registry to the job store.
    ///
    /// Both under the registry lock, which the exit holds across its own two steps
    /// ([`Self::close_for_exit`]). So a quit at this moment finds the batch in exactly
    /// one of the two, and closes each device once.
    pub fn take_over_batch(
        &self,
        batch: RegisteredBatch,
        session: &JobSession,
        jobs: Vec<JobReport>,
    ) -> BatchTakeover {
        let mut registry = batch.0.lock();
        if registry.is_closed(batch.0.batch_id) {
            return BatchTakeover::AppClosed;
        }
        registry.batches.remove(&batch.0.batch_id);
        if self.append_jobs(session, jobs) {
            BatchTakeover::Stored
        } else {
            BatchTakeover::SessionEnded
        }
    }

    /// Ends the job session for the app's exit and returns the closing record of every
    /// audit record still open: the stored jobs', as [`Self::clear_jobs`] does, and
    /// those of the batches still dispatching, which only an exit cuts off. A sign-out
    /// leaves them to `run_action`, which is still there to close them.
    #[must_use]
    pub fn close_for_exit(&self) -> Vec<AuditEntry> {
        let mut registry = self
            .dispatching
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // The session first: it stops queued sends before any is recorded as not sent.
        let mut closings = self.clear_jobs();
        if !registry.closed {
            registry.closed = true;
            closings.extend(
                registry
                    .batches
                    .values()
                    .flat_map(DispatchingBatch::closings),
            );
        }
        closings
    }
}
