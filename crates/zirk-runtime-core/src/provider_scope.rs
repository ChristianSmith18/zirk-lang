//! Typed storage primitives used by compiler-generated provider factories.
//!
//! The compiler resolves provider tokens and dependency edges before runtime.
//! Generated factories keep one typed cell per application or request
//! provider and call transient constructors directly. This module deliberately
//! has no token registry or string-based lookup API.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// An application-scoped instance cell.
///
/// A generated application container owns one cell for each application
/// provider. The constructor is called once after its first successful
/// resolution. Failed construction leaves the cell empty so normal startup
/// error handling can report the failure and retry policy remains explicit.
pub struct ApplicationProvider<T> {
    value: Mutex<Option<Arc<T>>>,
}

impl<T> Default for ApplicationProvider<T> {
    fn default() -> Self {
        Self {
            value: Mutex::new(None),
        }
    }
}

impl<T> ApplicationProvider<T> {
    /// Resolve the application instance through its statically selected
    /// constructor. Concurrent callers share the first successfully created
    /// value; the constructor runs while only this provider's cell is locked.
    pub fn resolve<E>(&self, construct: impl FnOnce() -> Result<T, E>) -> Result<Arc<T>, E> {
        let mut value = lock_unpoisoned(&self.value);
        if let Some(value) = value.as_ref() {
            return Ok(Arc::clone(value));
        }
        let instance = Arc::new(construct()?);
        *value = Some(Arc::clone(&instance));
        Ok(instance)
    }

    /// Returns whether a successful construction has populated this cell.
    pub fn is_initialized(&self) -> bool {
        lock_unpoisoned(&self.value).is_some()
    }
}

/// A request-scoped instance cell.
///
/// Generated request context structs contain their own cells, so two requests
/// cannot share an instance. The cell itself is not global and has no implicit
/// connection to process state.
pub struct RequestProvider<T> {
    value: Mutex<Option<Arc<T>>>,
}

impl<T> Default for RequestProvider<T> {
    fn default() -> Self {
        Self {
            value: Mutex::new(None),
        }
    }
}

impl<T> RequestProvider<T> {
    /// Resolve once in this request context through the statically selected
    /// constructor.
    pub fn resolve<E>(&self, construct: impl FnOnce() -> Result<T, E>) -> Result<Arc<T>, E> {
        let mut value = lock_unpoisoned(&self.value);
        if let Some(value) = value.as_ref() {
            return Ok(Arc::clone(value));
        }
        let instance = Arc::new(construct()?);
        *value = Some(Arc::clone(&instance));
        Ok(instance)
    }

    /// Returns whether a successful construction has populated this request
    /// cell.
    pub fn is_initialized(&self) -> bool {
        lock_unpoisoned(&self.value).is_some()
    }
}

/// Construct a transient provider for one generated resolution site.
///
/// The caller owns the returned value. No value is retained by a process or
/// application registry.
pub fn resolve_transient<T, E>(construct: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    construct()
}

type Cleanup = Box<dyn FnOnce() -> Result<(), String> + Send + 'static>;

enum ResourceScopeState {
    Open(Vec<Cleanup>),
    Closing,
    Closed(ResourceScopeCloseReport),
}

/// Explicit owner for application or request resources constructed by a
/// generated provider graph. Callbacks are invoked once, in reverse
/// registration order, and all failures are retained in the returned report.
pub struct ProviderResourceScope {
    state: Mutex<ResourceScopeState>,
    closed: Condvar,
}

impl Default for ProviderResourceScope {
    fn default() -> Self {
        Self {
            state: Mutex::new(ResourceScopeState::Open(Vec::new())),
            closed: Condvar::new(),
        }
    }
}

impl ProviderResourceScope {
    /// Register a cleanup callback in successful construction order.
    pub fn register(
        &self,
        cleanup: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Result<(), ResourceScopeRegistrationError> {
        match &mut *lock_unpoisoned(&self.state) {
            ResourceScopeState::Open(cleanups) => {
                cleanups.push(Box::new(cleanup));
                Ok(())
            }
            ResourceScopeState::Closing | ResourceScopeState::Closed(_) => {
                Err(ResourceScopeRegistrationError::AlreadyClosing)
            }
        }
    }

    /// Close this scope once, preserving the supplied primary failure and
    /// collecting secondary cleanup failures. Concurrent callers wait for
    /// the first close operation and receive its same report.
    pub fn close(&self, primary_failure: Option<String>) -> ResourceScopeCloseReport {
        let mut state = lock_unpoisoned(&self.state);
        let mut cleanups = loop {
            match &mut *state {
                ResourceScopeState::Open(cleanups) => {
                    let cleanups = std::mem::take(cleanups);
                    *state = ResourceScopeState::Closing;
                    break cleanups;
                }
                ResourceScopeState::Closing => {
                    state = self
                        .closed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                ResourceScopeState::Closed(report) => return report.clone(),
            }
        };
        drop(state);

        let mut cleanup_failures = Vec::new();
        while let Some(cleanup) = cleanups.pop() {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(cleanup)) {
                Ok(Ok(())) => {}
                Ok(Err(error)) => cleanup_failures.push(error),
                Err(_) => cleanup_failures.push("cleanup callback panicked".to_owned()),
            }
        }
        let report = ResourceScopeCloseReport {
            primary_failure: primary_failure.filter(|failure| !failure.is_empty()),
            cleanup_failures,
        };
        *lock_unpoisoned(&self.state) = ResourceScopeState::Closed(report.clone());
        self.closed.notify_all();
        report
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceScopeRegistrationError {
    AlreadyClosing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceScopeCloseReport {
    pub primary_failure: Option<String>,
    /// Errors are ordered by the reverse construction order in which cleanup
    /// was attempted.
    pub cleanup_failures: Vec<String>,
}

impl ResourceScopeCloseReport {
    pub fn is_success(&self) -> bool {
        self.primary_failure.is_none() && self.cleanup_failures.is_empty()
    }
}

/// Per-request lifetime state. It is created by and owned by one HTTP request
/// task; cancelling it cannot mutate another request's state.
pub struct RequestLifetime {
    cancelled: AtomicBool,
    resources: ProviderResourceScope,
}

impl Default for RequestLifetime {
    fn default() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            resources: ProviderResourceScope::default(),
        }
    }
}

impl RequestLifetime {
    pub fn register_resource(
        &self,
        cleanup: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) -> Result<(), ResourceScopeRegistrationError> {
        self.resources.register(cleanup)
    }

    /// Marks this request cancelled and closes its resources. The caller must
    /// also cancel the existing executor task scope; this value owns resource
    /// lifetime state and intentionally has no executor or host authority.
    pub fn cancel(&self) -> ResourceScopeCloseReport {
        self.cancelled.store(true, Ordering::Release);
        self.resources.close(None)
    }

    pub fn finish(&self) -> ResourceScopeCloseReport {
        self.resources.close(None)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{
        ApplicationProvider, ProviderResourceScope, RequestLifetime, RequestProvider,
        resolve_transient,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn application_provider_constructs_once_and_shares_the_instance() {
        let provider = ApplicationProvider::default();
        let constructions = AtomicUsize::new(0);

        let first = provider
            .resolve(|| {
                constructions.fetch_add(1, Ordering::SeqCst);
                Ok::<_, ()>(String::from("application"))
            })
            .unwrap();
        let second = provider
            .resolve(|| {
                constructions.fetch_add(1, Ordering::SeqCst);
                Ok::<_, ()>(String::from("unexpected"))
            })
            .unwrap();

        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(first.as_str(), "application");
        assert_eq!(constructions.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn separate_application_provider_cells_never_share_process_state() {
        let first_application = ApplicationProvider::default();
        let second_application = ApplicationProvider::default();
        let first = first_application
            .resolve(|| Ok::<_, ()>(String::from("first app")))
            .unwrap();
        let second = second_application
            .resolve(|| Ok::<_, ()>(String::from("second app")))
            .unwrap();

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(first.as_str(), "first app");
        assert_eq!(second.as_str(), "second app");
    }

    #[test]
    fn concurrent_application_resolutions_publish_only_one_instance() {
        let provider = Arc::new(ApplicationProvider::default());
        let constructions = Arc::new(AtomicUsize::new(0));
        let callers = (0..12)
            .map(|_| {
                let provider = Arc::clone(&provider);
                let constructions = Arc::clone(&constructions);
                std::thread::spawn(move || {
                    provider
                        .resolve(|| {
                            let value = constructions.fetch_add(1, Ordering::SeqCst);
                            Ok::<_, ()>(value)
                        })
                        .unwrap()
                })
            })
            .collect::<Vec<_>>();
        let instances = callers
            .into_iter()
            .map(|caller| caller.join().unwrap())
            .collect::<Vec<_>>();

        assert_eq!(constructions.load(Ordering::SeqCst), 1);
        assert!(
            instances
                .iter()
                .all(|instance| Arc::ptr_eq(instance, &instances[0]))
        );
    }

    #[test]
    fn request_provider_is_cached_only_inside_its_own_request_context() {
        let first_request = RequestProvider::default();
        let second_request = RequestProvider::default();
        let constructions = AtomicUsize::new(0);
        let create = || {
            constructions.fetch_add(1, Ordering::SeqCst);
            Ok::<_, ()>(String::from("request"))
        };

        let first = first_request.resolve(create).unwrap();
        let first_again = first_request.resolve(create).unwrap();
        let second = second_request.resolve(create).unwrap();

        assert!(Arc::ptr_eq(&first, &first_again));
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(constructions.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn transient_provider_constructs_for_each_resolution() {
        let constructions = AtomicUsize::new(0);
        let create = || {
            constructions.fetch_add(1, Ordering::SeqCst);
            Ok::<_, ()>(String::from("transient"))
        };

        assert_eq!(resolve_transient(create).unwrap(), "transient");
        assert_eq!(resolve_transient(create).unwrap(), "transient");
        assert_eq!(constructions.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failed_provider_construction_does_not_initialize_the_cell() {
        let provider = ApplicationProvider::<String>::default();
        assert_eq!(
            provider.resolve(|| Err::<String, _>("startup failed")),
            Err("startup failed")
        );
        assert!(!provider.is_initialized());
        assert_eq!(
            provider
                .resolve(|| Ok::<_, &str>(String::from("ready")))
                .unwrap()
                .as_str(),
            "ready"
        );
        assert!(provider.is_initialized());
    }

    #[test]
    fn resource_scope_closes_in_reverse_order_once_and_preserves_failures() {
        let scope = ProviderResourceScope::default();
        let events = Arc::new(Mutex::new(Vec::new()));
        for name in ["first", "second", "third"] {
            let events = Arc::clone(&events);
            let name = name.to_owned();
            scope
                .register(move || {
                    events.lock().unwrap().push(name.clone());
                    if name == "second" {
                        Err("secondary close failed".to_owned())
                    } else {
                        Ok(())
                    }
                })
                .unwrap();
        }

        let report = scope.close(Some("startup failed".to_owned()));
        let repeated = scope.close(None);

        assert_eq!(*events.lock().unwrap(), ["third", "second", "first"]);
        assert_eq!(report.primary_failure.as_deref(), Some("startup failed"));
        assert_eq!(report.cleanup_failures, ["secondary close failed"]);
        assert_eq!(repeated, report);
    }

    #[test]
    fn resource_scope_rejects_registration_after_close() {
        let scope = ProviderResourceScope::default();
        assert!(scope.close(None).is_success());
        assert!(scope.register(|| Ok(())).is_err());
    }

    #[test]
    fn concurrent_close_waiters_observe_one_completed_cleanup() {
        let scope = Arc::new(ProviderResourceScope::default());
        let cleanups = Arc::new(AtomicUsize::new(0));
        let cleanup_count = Arc::clone(&cleanups);
        scope
            .register(move || {
                cleanup_count.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(5));
                Ok(())
            })
            .unwrap();
        let closers = (0..8)
            .map(|_| {
                let scope = Arc::clone(&scope);
                std::thread::spawn(move || scope.close(None))
            })
            .collect::<Vec<_>>();
        let reports = closers
            .into_iter()
            .map(|closer| closer.join().unwrap())
            .collect::<Vec<_>>();

        assert_eq!(cleanups.load(Ordering::SeqCst), 1);
        assert!(reports.iter().all(|report| report.is_success()));
    }

    #[test]
    fn request_cancellation_closes_only_the_owning_request_lifetime() {
        let first = RequestLifetime::default();
        let sibling = RequestLifetime::default();
        let closed = Arc::new(AtomicUsize::new(0));
        let first_closed = Arc::clone(&closed);
        first
            .register_resource(move || {
                first_closed.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        let sibling_closed = Arc::clone(&closed);
        sibling
            .register_resource(move || {
                sibling_closed.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();

        assert!(first.cancel().is_success());
        assert!(first.is_cancelled());
        assert!(!sibling.is_cancelled());
        assert_eq!(closed.load(Ordering::SeqCst), 1);
        assert!(sibling.finish().is_success());
        assert_eq!(closed.load(Ordering::SeqCst), 2);
    }
}
