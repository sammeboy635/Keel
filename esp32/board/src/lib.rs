//! The chip's own memory and CPU use, as telemetry, and a list of its threads.

mod threads;

use std::ffi::c_void;
use std::ptr;

use esp_idf_svc::sys;
use keel_core::prelude::*;

pub use threads::{name_threads, with_thread_name};
use threads::{Thread, HEADER};

const CORES: usize = 2;
/// The memory inside the chip, where every stack is. Counted apart from PSRAM, which would hide it
/// running out.
const FAST_RAM: u32 = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;

params! {
    pub struct BoardParams {
        interval_ms: u32 = 1000, 0..=3_600_000 => "Milliseconds between measurements (0 = off, keeps the last)",
    }
}

telemetry! {
    pub struct BoardTlm {
        free_ram_kb: f64 => "KB of the chip's own fast memory free now",
        least_free_ram_kb: f64 => "The least KB that were ever free since it started",
        largest_block_kb: f64 => "KB in the largest free piece of it",
        free_psram_kb: f64 => "KB of PSRAM free now: slower, for large data (0 = the board has none)",
        core0_percent: f64 => "% of the time that core 0 was busy, since the last measurement",
        core1_percent: f64 => "% of the time that core 1 was busy, since the last measurement",
    }
}

commands! {
    pub enum BoardCmd {
        1 Threads => "List every thread, with its stack in bytes and its share of a core",
    }
}

events! {
    pub enum BoardEvent {
        Cmd(BoardCmd) to self,
        Measure every BoardParams.interval_ms ms,
        IntervalChanged on BoardParams.interval_ms,
    }
}

/// Measures the chip it runs on.
pub struct Board;

impl Component for Board {
    type Event = BoardEvent;
    type Params = BoardParams;
    type Tlm = BoardTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut last = Idle::now();
        while let Some(event) = ctx.next().await {
            match event {
                BoardEvent::Measure => {
                    let now = Idle::now();
                    let [core0, core1] = now.busy_percent_since(&last);
                    last = now;
                    // SAFETY: these only read counts, and can be called at any time.
                    let (free, least, largest, psram) = unsafe {
                        (
                            sys::heap_caps_get_free_size(FAST_RAM),
                            sys::heap_caps_get_minimum_free_size(FAST_RAM),
                            sys::heap_caps_get_largest_free_block(FAST_RAM),
                            sys::heap_caps_get_free_size(sys::MALLOC_CAP_SPIRAM),
                        )
                    };
                    tlm!(
                        ctx,
                        free_ram_kb = kb(free as u32),
                        least_free_ram_kb = kb(least as u32),
                        largest_block_kb = kb(largest as u32),
                        free_psram_kb = kb(psram as u32),
                        core0_percent = core0,
                        core1_percent = core1,
                    );
                }
                BoardEvent::Cmd(BoardCmd::Threads) => {
                    log!(ctx, HI, "{HEADER}");
                    for thread in Thread::all() {
                        log!(ctx, HI, "{thread}");
                    }
                }
                // Otherwise the first measurement after being off would include all of that time.
                BoardEvent::IntervalChanged => last = Idle::now(),
            }
        }
    }
}

/// Bytes as KB of 1024 bytes, to a tenth.
fn kb(bytes: u32) -> f64 {
    (f64::from(bytes) / 102.4).round() / 10.0
}

/// How long each core has had nothing to do since the chip started, in microseconds.
struct Idle {
    at: i64,
    cores: [u64; CORES],
}

impl Idle {
    fn now() -> Self {
        let cores = std::array::from_fn(|core| {
            // The count only goes up when the core stops being idle, so this has it run something.
            // SAFETY: `nothing` matches what it's called as, and ignores its argument.
            unsafe { sys::esp_ipc_call_blocking(core as u32, Some(nothing), ptr::null_mut()) };
            // SAFETY: it only reads a count, of a core that exists.
            unsafe { sys::ulTaskGetIdleRunTimeCounterForCore(core as i32) }
        });
        // SAFETY: it only reads the time.
        Self { at: unsafe { sys::esp_timer_get_time() }, cores }
    }

    /// To a tenth of a percent.
    fn busy_percent_since(&self, last: &Self) -> [f64; CORES] {
        let passed = (self.at - last.at).max(1) as f64;
        std::array::from_fn(|core| {
            let idle = (self.cores[core] - last.cores[core]) as f64;
            ((1.0 - idle / passed) * 1000.0).round().clamp(0.0, 1000.0) / 10.0
        })
    }
}

extern "C" fn nothing(_: *mut c_void) {}
