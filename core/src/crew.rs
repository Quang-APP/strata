//! Threads that share out folders.
//!
//! Each keeps the folders it finds and goes on with the latest, so it stays close together on the
//! disk and rarely waits for a lock. When another has nothing to do, it hands over half, the
//! earliest first, since the most is still below those.

use std::sync::{
    Condvar, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
};

pub struct Crew<T> {
    shared: Mutex<Shared<T>>,
    wake: Condvar,
    waiting: AtomicUsize,
}

struct Shared<T> {
    tasks: Vec<T>,
    /// Those who may still find more.
    active: usize,
}

impl<T: Send> Crew<T> {
    pub fn new(tasks: Vec<T>) -> Self {
        Crew {
            shared: Mutex::new(Shared { tasks, active: 0 }),
            wake: Condvar::new(),
            waiting: AtomicUsize::new(0),
        }
    }

    /// Someone who brings tasks without doing any. Nobody goes home before they `bring` them.
    pub fn expect(&self) {
        self.shared.lock().unwrap().active += 1;
    }

    pub fn bring(&self, tasks: impl IntoIterator<Item = T>) {
        let mut shared = self.shared.lock().unwrap();
        shared.active -= 1;
        shared.tasks.extend(tasks);
        drop(shared);
        self.wake.notify_all();
    }

    /// Does tasks until none are left anywhere, or `stop` is set.
    pub fn work(&self, stop: &AtomicBool, mut visit: impl FnMut(T, &mut Vec<T>)) {
        let mut own: Vec<T> = Vec::new();
        while let Some(task) = self.take(stop) {
            own.push(task);
            while let Some(task) = own.pop() {
                if stop.load(Relaxed) {
                    own.clear();
                    break;
                }
                visit(task, &mut own);
                if own.len() > 1 && self.waiting.load(Relaxed) > 0 {
                    self.shared.lock().unwrap().tasks.extend(own.drain(..own.len() / 2));
                    self.wake.notify_all();
                }
            }
            self.shared.lock().unwrap().active -= 1;
        }
        self.wake.notify_all();
    }

    fn take(&self, stop: &AtomicBool) -> Option<T> {
        let mut shared = self.shared.lock().unwrap();
        loop {
            if stop.load(Relaxed) {
                shared.tasks.clear();
            }
            if let Some(task) = shared.tasks.pop() {
                shared.active += 1;
                return Some(task);
            }
            if shared.active == 0 {
                return None;
            }
            self.waiting.fetch_add(1, Relaxed);
            shared = self.wake.wait(shared).unwrap();
            self.waiting.fetch_sub(1, Relaxed);
        }
    }
}

/// How many threads look through folders at once. Most of the time they wait for the disk.
pub fn hands() -> usize {
    let most = if cfg!(windows) { 12 } else { 8 };
    std::thread::available_parallelism()
        .map_or(4, |count| count.get())
        .clamp(if cfg!(windows) { 4 } else { 2 }, most)
}

/// Lets the window, and everything else in use, go first.
pub fn step_back() {
    // SAFETY: the handle stands for this thread and needs no closing.
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn everything_is_done_once() {
        let crew = Crew::new(vec![12u32]);
        let (stop, done) = (AtomicBool::new(false), AtomicU64::new(0));
        crew.expect();
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    crew.work(&stop, |depth, found| {
                        done.fetch_add(1, Relaxed);
                        found.extend((0..2).filter(|_| depth > 0).map(|_| depth - 1));
                    });
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            crew.bring([0]);
        });
        assert_eq!(done.into_inner(), (1 << 13) - 1 + 1);
    }

    #[test]
    fn it_ends_when_told_to_stop() {
        let crew = Crew::new(vec![0u32]);
        let (stop, done) = (AtomicBool::new(false), AtomicU64::new(0));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                // It would never run out by itself.
                scope.spawn(|| {
                    crew.work(&stop, |_, found| {
                        done.fetch_add(1, Relaxed);
                        found.push(0);
                    });
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            stop.store(true, Relaxed);
        });
        assert!(done.into_inner() > 0);
    }
}
