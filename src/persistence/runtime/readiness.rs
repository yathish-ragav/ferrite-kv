//! Test-only startup evidence. The owner writes fixed-size atomic stages;
//! the test reads them before cancellation, even when a syscall is blocked.
use super::*;
use std::{
    cell::RefCell,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

macro_rules! stages {
    ($($stage:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(in crate::persistence) enum Stage { $($stage),+ }
        const STAGES: &[Stage] = &[$(Stage::$stage),+];
    };
}

stages!(
    Scheduled,
    OwnerEntry,
    DirectoryTraversal,
    ParentDirectorySync,
    LockValidation,
    LockAcquisition,
    LockContentsValidation,
    LockFileSync,
    LockDirectorySync,
    AofValidation,
    Initialization,
    PrologueSync,
    PrologueDirectorySync,
    MetadataValidation,
    MetadataWrite,
    MetadataSync,
    MetadataVerification,
    MetadataReplace,
    MetadataDirectorySync,
    Replay,
    RecoveryValidation,
    StaleDirectorySync,
    ScratchReserve,
    RecoveryBarrier,
    AofSync,
    BarrierValidation,
    RecoveryComplete,
    FixturePreparation,
    ReadinessPublication,
    Ready,
    ReadinessReceiverClosed,
    OwnerClose
);

pub(super) struct Trace {
    pub(super) context: String,
    stage: AtomicUsize,
    supervisor: AtomicUsize,
    owner: AtomicUsize,
}

impl Trace {
    pub(super) fn new(context: String) -> Arc<Self> {
        Arc::new(Self {
            context,
            stage: AtomicUsize::new((Stage::Scheduled as usize + 1) << 8),
            supervisor: AtomicUsize::new(0),
            owner: AtomicUsize::new(0),
        })
    }

    // One writer per owner, one atomic snapshot for current and last completed.
    pub(super) fn start(&self, stage: Stage) {
        let last = self.stage.load(SeqCst) >> 8;
        self.stage.store((last << 8) | (stage as usize + 1), SeqCst);
    }

    pub(super) fn end(&self, stage: Stage) {
        self.stage.store((stage as usize + 1) << 8, SeqCst);
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        let state = self.stage.load(SeqCst);
        let lookup = |index: usize| index.checked_sub(1).and_then(|i| STAGES.get(i)).copied();
        Snapshot {
            last: lookup(state >> 8),
            active: lookup(state & 255),
            supervisor: self.supervisor.load(SeqCst),
            owner: self.owner.load(SeqCst),
        }
    }

    pub(super) fn supervisor(&self, outcome: usize) {
        self.supervisor.store(outcome, SeqCst);
    }
    pub(super) fn owner(&self, outcome: usize) {
        self.owner.store(outcome, SeqCst);
    }
}

pub(super) struct Snapshot {
    pub(super) last: Option<Stage>,
    pub(super) active: Option<Stage>,
    // 0 = not entered, 1 = running, 2 = success, 3 = error, 4 = panic.
    pub(super) supervisor: usize,
    pub(super) owner: usize,
}

thread_local! {
    static TRACE: RefCell<Option<Arc<Trace>>> = const { RefCell::new(None) };
}

pub(super) fn enter(trace: Option<&Arc<Trace>>) {
    TRACE.with_borrow_mut(|slot| *slot = trace.cloned());
    if let Some(trace) = trace {
        trace.owner(1);
        trace.end(Stage::OwnerEntry);
    }
}

pub(super) fn leave() {
    TRACE.with_borrow_mut(|slot| *slot = None);
}

pub(in crate::persistence) fn start(stage: Stage) {
    TRACE.with_borrow(|trace| {
        if let Some(trace) = trace {
            trace.start(stage);
        }
    });
}

pub(in crate::persistence) fn end(stage: Stage) {
    TRACE.with_borrow(|trace| {
        if let Some(trace) = trace {
            trace.end(stage);
        }
    });
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let outcomes = ["not entered", "running", "success", "error", "panic"];
        formatter
            .debug_struct("Readiness")
            .field("last_completed", &self.last)
            .field("in_progress", &self.active)
            .field("supervisor", &outcomes[self.supervisor])
            .field("owner", &outcomes[self.owner])
            .finish()
    }
}
