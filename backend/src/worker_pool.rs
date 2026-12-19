//! Application-wide CPU budget and reusable execution pools. Session commands
//! stay on their owner thread; only Send-safe numerical work enters Rayon.
use rayon::ThreadPool;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

#[cfg(target_os = "macos")]
fn performance_cores() -> Option<usize> {
    let mut count = 0u32;
    let mut size = std::mem::size_of_val(&count);
    // SAFETY: the name is a terminated constant string; count/size are writable
    // with matching lengths, and null newp makes this a read-only system query.
    let status = unsafe {
        libc::sysctlbyname(
            c"hw.perflevel0.physicalcpu".as_ptr(),
            (&mut count as *mut u32).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && size == std::mem::size_of_val(&count) && count > 0).then_some(count as usize)
}

#[cfg(not(target_os = "macos"))]
fn performance_cores() -> Option<usize> {
    None
}

pub(crate) const SINGLE_FRAME_MAX_WORKERS: usize = 32;

fn automatic_workers(available: usize, performance: Option<usize>) -> usize {
    performance
        .filter(|&n| n > 0)
        .unwrap_or(available)
        .min(available)
        .saturating_sub(2)
        .max(1)
}

fn single_frame_effective(effective_workers: usize) -> usize {
    effective_workers.clamp(1, SINGLE_FRAME_MAX_WORKERS)
}

pub(crate) struct SessionPools {
    batch_threads: usize,
    single_frame: Arc<ThreadPool>,
    batch: Mutex<Option<Arc<ThreadPool>>>,
}

impl SessionPools {
    fn new(requested: Option<usize>) -> Result<Self, String> {
        let batch_threads = effective(requested);
        let single_threads = single_frame_effective(batch_threads);
        let single_frame = pool_for_threads(single_threads)?;
        let batch = if batch_threads == single_threads {
            Some(single_frame.clone())
        } else {
            None
        };
        Ok(Self {
            batch_threads,
            single_frame,
            batch: Mutex::new(batch),
        })
    }

    #[cfg(test)]
    fn from_pool(pool: Arc<ThreadPool>) -> Self {
        let batch_threads = pool.current_num_threads();
        let single_threads = single_frame_effective(batch_threads);
        let single_frame = if single_threads == batch_threads {
            pool.clone()
        } else {
            pool_for_threads(single_threads).unwrap_or_else(|_| pool.clone())
        };
        Self {
            batch_threads,
            single_frame,
            batch: Mutex::new(Some(pool)),
        }
    }

    fn single_frame_pool(&self) -> Arc<ThreadPool> {
        self.single_frame.clone()
    }

    fn batch_pool(&self) -> Arc<ThreadPool> {
        if let Some(pool) = self.batch.lock().unwrap().clone() {
            return pool;
        }
        match pool_for_threads(self.batch_threads) {
            Ok(pool) => {
                let mut slot = self.batch.lock().unwrap();
                slot.get_or_insert(pool).clone()
            }
            Err(_) => self.single_frame.clone(),
        }
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<Arc<SessionPools>>> = const { RefCell::new(None) };
}

pub(crate) fn available() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}
pub(crate) fn initial() -> Option<usize> {
    [
        "DIOPTAS_WORKERS",
        "DIOPTAS_INTEGRATION_THREADS",
        "DIOPTAS_BACKGROUND_WORKERS",
    ]
    .iter()
    .find_map(|name| {
        std::env::var(name)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > 0)
    })
    .map(|n| n.min(available()))
}
pub(crate) fn effective(requested: Option<usize>) -> usize {
    requested
        .unwrap_or_else(|| automatic_workers(available(), performance_cores()))
        .clamp(1, available())
}
pub(crate) fn metadata(requested: Option<usize>) -> Value {
    json!({"requested":requested,"effective":effective(requested),"available":available(),
        "automatic":effective(None)})
}
fn pool_for_threads(threads: usize) -> Result<Arc<ThreadPool>, String> {
    static POOLS: OnceLock<Mutex<HashMap<usize, Weak<ThreadPool>>>> = OnceLock::new();
    let mut pools = POOLS.get_or_init(Mutex::default).lock().unwrap();
    if let Some(pool) = pools.get(&threads).and_then(Weak::upgrade) {
        return Ok(pool);
    }
    let pool = Arc::new(
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("dioptas-worker-{i}"))
            .build()
            .map_err(|e| format!("Cannot start processing workers: {e}"))?,
    );
    pools.insert(threads, Arc::downgrade(&pool));
    Ok(pool)
}
#[cfg(test)]
pub(crate) fn pool(requested: Option<usize>) -> Result<Arc<ThreadPool>, String> {
    pool_for_threads(effective(requested))
}
pub(crate) fn session_pools(requested: Option<usize>) -> Result<Arc<SessionPools>, String> {
    Ok(Arc::new(SessionPools::new(requested)?))
}
fn active_pools() -> Arc<SessionPools> {
    ACTIVE
        .with(|active| active.borrow().clone())
        .unwrap_or_else(|| {
            static DEFAULT: OnceLock<Arc<SessionPools>> = OnceLock::new();
            DEFAULT
                .get_or_init(|| session_pools(initial()).expect("Cannot start processing pool"))
                .clone()
        })
}
pub(crate) fn current() -> Arc<ThreadPool> {
    active_pools().batch_pool()
}
fn single_frame_pool() -> Arc<ThreadPool> {
    active_pools().single_frame_pool()
}
pub(crate) fn current_pools() -> Option<Arc<SessionPools>> {
    ACTIVE.with(|active| active.borrow().clone())
}
pub(crate) fn install_on_single_frame<R: Send>(
    pools: Option<&Arc<SessionPools>>,
    work: impl FnOnce() -> R + Send,
) -> R {
    let pool = pools
        .map(|p| p.single_frame_pool())
        .unwrap_or_else(single_frame_pool);
    pool.install(work)
}
pub(crate) fn enter_session<R>(pools: Arc<SessionPools>, work: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<SessionPools>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.with(|active| {
                active.replace(self.0.take());
            });
        }
    }
    let _restore = Restore(ACTIVE.with(|active| active.replace(Some(pools))));
    work()
}
#[cfg(test)]
pub(crate) fn enter<R>(pool: Arc<ThreadPool>, work: impl FnOnce() -> R) -> R {
    enter_session(Arc::new(SessionPools::from_pool(pool)), work)
}
pub(crate) fn install<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    if rayon::current_thread_index().is_some() {
        work()
    } else {
        single_frame_pool().install(work)
    }
}
pub(crate) fn threads() -> usize {
    if rayon::current_thread_index().is_some() {
        rayon::current_num_threads()
    } else {
        single_frame_pool().current_num_threads()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_workers_respect_hybrid_cpus_and_available_capacity() {
        assert_eq!(automatic_workers(14, Some(10)), 8);
        assert_eq!(automatic_workers(4, Some(10)), 2);
        assert_eq!(automatic_workers(8, None), 6);
        assert_eq!(automatic_workers(1, Some(1)), 1);
        assert_eq!(automatic_workers(1, None), 1);
        assert_eq!(automatic_workers(8, Some(0)), 6);
    }
    #[test]
    fn shared_pool_is_reused_and_nested_work_honors_the_selected_budget() {
        let a = pool(Some(1)).unwrap();
        let b = pool(Some(1)).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        enter(a, || install(|| assert_eq!(threads(), 1)));
        let count = available().min(4);
        enter(pool(Some(count)).unwrap(), || {
            install(|| assert_eq!(threads(), count))
        });
    }
    #[test]
    fn single_frame_workers_cap_at_32_while_preserving_lower_budgets() {
        assert_eq!(single_frame_effective(1), 1);
        assert_eq!(single_frame_effective(8), 8);
        assert_eq!(single_frame_effective(16), 16);
        assert_eq!(single_frame_effective(32), 32);
        assert_eq!(single_frame_effective(33), 32);
        assert_eq!(single_frame_effective(64), 32);
        assert_eq!(single_frame_effective(126), 32);
    }
    #[test]
    fn session_pools_cap_single_frame_install_and_preserve_full_batch_pool() {
        let count = available().min(4);
        let small = session_pools(Some(count)).unwrap();
        assert!(Arc::ptr_eq(&small.single_frame_pool(), &small.batch_pool()));
        enter_session(small, || {
            assert_eq!(threads(), count);
            assert_eq!(install(threads), count);
            assert_eq!(current().current_num_threads(), count);
        });

        let auto_batch = effective(None);
        let auto_single = auto_batch.min(SINGLE_FRAME_MAX_WORKERS);
        let auto_pools = session_pools(None).unwrap();
        if auto_batch > SINGLE_FRAME_MAX_WORKERS {
            assert!(auto_pools.batch.lock().unwrap().is_none());
        }
        enter_session(auto_pools.clone(), || {
            assert_eq!(threads(), auto_single);
            assert_eq!(install(threads), auto_single);
            assert_eq!(current().current_num_threads(), auto_batch);
        });
        assert!(auto_pools.batch.lock().unwrap().is_some());
    }
}
