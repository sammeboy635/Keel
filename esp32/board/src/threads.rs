//! Every thread on the chip, keel's and ESP-IDF's: how much of its stack it has used, and of the CPU.

use std::ffi::CStr;
use std::fmt;

use esp_idf_svc::hal::task::thread::ThreadSpawnConfiguration;
use esp_idf_svc::sys;

/// Names the threads that this thread starts from now on, up to 15 characters. Rust's own names don't
/// reach the chip's list, where every thread would be called `pthread`.
pub fn name_threads(name: &'static CStr) {
    let config = ThreadSpawnConfiguration { name: Some(name), ..Default::default() };
    if let Err(error) = config.set() {
        println!("Can't name threads {name:?}: {error}");
    }
}

/// Names only the threads that `start` starts. For components, because the thread that runs one also runs
/// others, and theirs shouldn't get the same name.
pub fn with_thread_name<T>(name: &'static CStr, start: impl FnOnce() -> T) -> T {
    let before = ThreadSpawnConfiguration::get().unwrap_or_default();
    name_threads(name);
    let started = start();
    if let Err(error) = before.set() {
        println!("Can't stop naming threads {name:?}: {error}");
    }
    started
}

pub(crate) struct Thread {
    name: String,
    /// `None` if it can run on either.
    core: Option<i32>,
    /// Higher goes first.
    priority: u32,
    /// Of one core, since the chip started.
    cpu_percent: f64,
    /// In bytes.
    stack_size: usize,
    /// The least that was ever left of it.
    stack_left: usize,
}

impl Thread {
    /// All of them, with those closest to running out of stack first.
    pub fn all() -> Vec<Self> {
        // SAFETY: it only reads a count.
        let count = unsafe { sys::uxTaskGetNumberOfTasks() } as usize;
        // A few more, in case some start just now. With too little room, the list would be empty.
        let mut tasks = vec![sys::TaskStatus_t::default(); count + 4];
        let mut uptime = 0;
        // SAFETY: `tasks` has room for as many as it's told, and it says how many it wrote.
        let written = unsafe {
            sys::uxTaskGetSystemState(tasks.as_mut_ptr(), tasks.len() as u32, &mut uptime)
        };
        tasks.truncate(written as usize);

        let mut threads: Vec<_> = tasks.iter().filter_map(|task| Self::new(task, uptime)).collect();
        threads.sort_by_key(|thread| thread.stack_left);
        threads
    }

    /// `None` if it's ending.
    fn new(task: &sys::TaskStatus_t, uptime: u64) -> Option<Self> {
        if task.eCurrentState == sys::eTaskState_eDeleted {
            return None;
        }
        let mut stack = sys::TaskSnapshot_t::default();
        // SAFETY: the task was running a moment ago. Threads here rarely end, and if this one did since,
        // its memory can still be read, so at worst this line of the list is wrong.
        let (found, name, core) = unsafe {
            let found = sys::vTaskGetSnapshot(task.xHandle, &mut stack);
            (found, CStr::from_ptr(task.pcTaskName), sys::xTaskGetCoreID(task.xHandle))
        };
        if found == 0 {
            return None;
        }
        // The end is the start of the last 16 bytes, rounded to an address that divides by 16. That makes
        // the size up to 12 bytes too big, which rounding it down takes off again.
        let end = stack.pxEndOfStack as usize + 16;
        let stack_size = end.saturating_sub(task.pxStackBase as usize) / 16 * 16;
        Some(Self {
            name: name.to_string_lossy().into_owned(),
            core: (0..crate::CORES as i32).contains(&core).then_some(core),
            priority: task.uxCurrentPriority,
            cpu_percent: task.ulRunTimeCounter as f64 * 100.0 / uptime.max(1) as f64,
            stack_size,
            stack_left: task.usStackHighWaterMark as usize,
        })
    }
}

/// One line of the list, under `HEADER`.
impl fmt::Display for Thread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { name, priority, cpu_percent, stack_size, stack_left, .. } = self;
        let used = stack_size.saturating_sub(*stack_left);
        let core = self.core.map_or("any".to_string(), |core| core.to_string());
        write!(f, "{name:<16}{stack_size:>6}{used:>7}{stack_left:>7}{cpu_percent:>7.1}{core:>6}{priority:>6}")
    }
}

pub(crate) const HEADER: &str = "thread           stack   used   left   cpu%  core  prio";
