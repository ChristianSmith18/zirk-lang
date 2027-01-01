//! What the request bodies of one server may hold at the same time.
//!
//! A small body never waits. To hold more, a request first takes room for all
//! that its body may need: taking it little by little, two requests could wait
//! for each other for ever. The ones that wait are not read, so their peers
//! stop sending, and they enter in order of arrival.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::http_limits::ServerLimits;
use crate::http_runtime::HttpRuntimeError;

/// What a body may hold without taking room.
pub(crate) const FREE_BYTES: usize = 64 * 1024;
/// What the bodies of a server may hold, when it does not say how much.
pub(crate) const DEFAULT_BYTES: usize = 256 * 1024 * 1024;
/// How long a request waits for room before it is told to come back later.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

pub(crate) struct BodyMemory {
    room: Arc<Semaphore>,
    bytes: usize,
    longest_wait: Duration,
}

/// [`DEFAULT_BYTES`], or a quarter of the memory of a container that has less
/// than four times that: a body is copied once to reach the program, and what it
/// leaves is not collected at once.
fn usual_bytes() -> usize {
    static USUAL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *USUAL.get_or_init(|| {
        let read = |path| std::fs::read_to_string(path).ok();
        let memory = if cfg!(target_os = "linux") {
            least_memory(
                [
                    "/sys/fs/cgroup/memory.max",
                    "/sys/fs/cgroup/memory/memory.limit_in_bytes",
                ]
                .map(read),
                read("/proc/meminfo"),
            )
        } else {
            None
        };
        memory.map_or(DEFAULT_BYTES, |memory| (memory / 4).min(DEFAULT_BYTES))
    })
}

/// The least of the limits of the container, which can be `max`, and of the
/// memory of the machine.
fn least_memory(limits: [Option<String>; 2], machine: Option<String>) -> Option<usize> {
    let machine = machine.and_then(|text| {
        let line = text
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))?;
        let kib: usize = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kib.checked_mul(1024)
    });
    (limits.iter().flatten())
        .filter_map(|limit| limit.trim().parse().ok())
        .chain(machine)
        .min()
}

impl BodyMemory {
    pub(crate) fn new(limits: &ServerLimits) -> Arc<Self> {
        Self::waiting_up_to(limits, LONGEST_WAIT)
    }

    fn waiting_up_to(limits: &ServerLimits, longest_wait: Duration) -> Arc<Self> {
        // The largest body that is allowed has to fit.
        let chosen = match limits.body_memory {
            DEFAULT_BYTES => usual_bytes(),
            chosen => chosen,
        };
        let bytes = chosen.max(limits.body_bytes);
        let bytes = bytes.min(Semaphore::MAX_PERMITS);
        Arc::new(Self {
            room: Arc::new(Semaphore::new(bytes)),
            bytes,
            longest_wait,
        })
    }
}

/// What one request has of [`BodyMemory`], until it has been answered.
#[derive(Default)]
pub(crate) struct BodyRoom {
    memory: Option<Arc<BodyMemory>>,
    held: Option<OwnedSemaphorePermit>,
}

impl BodyRoom {
    /// Without `memory`, nothing is counted.
    pub(crate) fn new(memory: Option<&Arc<BodyMemory>>) -> Self {
        Self {
            memory: memory.map(Arc::clone),
            held: None,
        }
    }

    /// Takes the room of a body of `length` bytes, before any is read.
    pub(crate) async fn prepare(
        &mut self,
        length: usize,
        coded: bool,
        limits: &ServerLimits,
    ) -> Result<(), HttpRuntimeError> {
        // A body over the limit is not kept, and one that is coded can become
        // as large as the limit.
        if length <= FREE_BYTES || length > limits.body_bytes {
            return Ok(());
        }
        let bytes = if coded { limits.body_bytes } else { length };
        self.take(bytes).await
    }

    /// The body holds, or is about to hold, `bytes`.
    pub(crate) async fn grow(
        &mut self,
        bytes: usize,
        limits: &ServerLimits,
    ) -> Result<(), HttpRuntimeError> {
        self.grow_up_to(bytes, limits.body_bytes).await
    }

    /// The same, for what never holds more than `most` bytes.
    pub(crate) async fn grow_up_to(
        &mut self,
        bytes: usize,
        most: usize,
    ) -> Result<(), HttpRuntimeError> {
        if bytes <= FREE_BYTES || self.held.is_some() {
            return Ok(());
        }
        self.take(most).await
    }

    async fn take(&mut self, bytes: usize) -> Result<(), HttpRuntimeError> {
        let Some(memory) = &self.memory else {
            return Ok(());
        };
        // A route can have a larger limit than all the memory: it waits for all.
        let bytes = u32::try_from(bytes.min(memory.bytes)).unwrap_or(u32::MAX);
        let room = Arc::clone(&memory.room).acquire_many_owned(bytes);
        match tokio::time::timeout(memory.longest_wait, room).await {
            Ok(Ok(held)) => {
                self.held = Some(held);
                Ok(())
            }
            _ => Err(HttpRuntimeError::Overloaded),
        }
    }

    /// Keeps what a body of `length` bytes needs, and gives back the rest.
    pub(crate) fn settle(&mut self, length: usize) {
        if let Some(mut held) = self.held.take()
            && length > FREE_BYTES
        {
            drop(held.split(held.num_permits().saturating_sub(length)));
            self.held = Some(held);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    #[test]
    fn the_least_limit_is_the_memory_of_a_container() {
        let text = |text: &str| Some(text.to_owned());
        let machine = || text("MemFree:  1 kB\nMemTotal:    2048 kB\n");
        assert_eq!(
            least_memory([text("1048576\n"), None], machine()),
            Some(MIB)
        );
        assert_eq!(
            least_memory([text("max\n"), None], machine()),
            Some(2 * MIB)
        );
        assert_eq!(
            least_memory([None, text("9223372036854771712\n")], machine()),
            Some(2 * MIB)
        );
        assert_eq!(least_memory([None, None], None), None);
    }

    fn limits() -> ServerLimits {
        ServerLimits {
            body_bytes: 4 * MIB,
            body_memory: 4 * MIB,
            ..ServerLimits::default()
        }
    }

    fn block_on<T>(scenario: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("a runtime")
            .block_on(scenario)
    }

    #[test]
    fn a_small_body_never_waits() {
        block_on(async {
            let memory = BodyMemory::waiting_up_to(&limits(), Duration::from_millis(20));
            let mut whole = BodyRoom::new(Some(&memory));
            whole.prepare(4 * MIB, false, &limits()).await.unwrap();
            let mut small = BodyRoom::new(Some(&memory));
            small.prepare(FREE_BYTES, true, &limits()).await.unwrap();
            small.grow(FREE_BYTES, &limits()).await.unwrap();
            let refused = small.grow(FREE_BYTES + 1, &limits()).await;
            assert_eq!(refused, Err(HttpRuntimeError::Overloaded));
        });
    }

    #[test]
    fn what_a_body_did_not_need_is_for_the_next_one() {
        block_on(async {
            let memory = BodyMemory::waiting_up_to(&limits(), Duration::from_millis(20));
            let mut unknown = BodyRoom::new(Some(&memory));
            unknown.grow(MIB, &limits()).await.unwrap();
            let mut next = BodyRoom::new(Some(&memory));
            assert!(next.prepare(MIB, false, &limits()).await.is_err());
            unknown.settle(MIB);
            next.prepare(3 * MIB, false, &limits()).await.unwrap();
            assert_eq!(memory.room.available_permits(), 0);
            unknown.settle(10);
            drop(next);
            assert_eq!(memory.room.available_permits(), 4 * MIB);
        });
    }

    #[test]
    fn a_coded_body_takes_all_that_it_may_become() {
        block_on(async {
            let memory = BodyMemory::waiting_up_to(&limits(), Duration::from_millis(20));
            let mut coded = BodyRoom::new(Some(&memory));
            coded.prepare(MIB, true, &limits()).await.unwrap();
            assert_eq!(memory.room.available_permits(), 0);
        });
    }

    #[test]
    fn the_largest_body_always_fits() {
        block_on(async {
            let limits = ServerLimits {
                body_memory: 1,
                ..limits()
            };
            let memory = BodyMemory::waiting_up_to(&limits, Duration::from_millis(20));
            let mut room = BodyRoom::new(Some(&memory));
            room.prepare(4 * MIB, false, &limits).await.unwrap();
        });
    }
}
