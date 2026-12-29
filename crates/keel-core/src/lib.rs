//! A small framework for programs made of components, in the style of flight software.
//!
//! Each component has its own thread and its own state, and handles one event at a time.
//! Components share nothing: they send each other proto3 messages by node ID. What a component
//! can do is declared in tables, so consoles, recorders, and web pages can work with every
//! component without knowing any of them.
//!
//! This is `examples/counter`:
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use keel_core::prelude::*;
//!
//! params! {
//!     pub struct CounterParams {
//!         period_ms: u32 = 500, 1..=60_000 => "Milliseconds between counts",
//!     }
//! }
//!
//! tlm! {
//!     pub struct CounterTlm {
//!         count: u32, HI "Counted to {count}" => "Counts so far",
//!     }
//! }
//!
//! commands! {
//!     pub enum CounterCmd {
//!         1 Reset => "Start again from 0",
//!     }
//! }
//!
//! events! {
//!     pub enum CounterEvent {
//!         Cmd(CounterCmd),
//!         ParamChanged(&'static str),
//!         Tick,
//!     }
//! }
//!
//! struct Counter;
//!
//! impl Component for Counter {
//!     type Event = CounterEvent;
//!     type Params = CounterParams;
//!     type Tlm = CounterTlm;
//!
//!     fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
//!         let timer = ctx.timer(|| CounterEvent::Tick);
//!         let start = |ctx: &Context<Self>| {
//!             timer.every(Duration::from_millis(ctx.params().period_ms.into()));
//!         };
//!         start(&ctx);
//!         for event in rx {
//!             match event {
//!                 CounterEvent::Cmd(CounterCmd::Reset) => ctx.tlm.update(|t| t.count = 0),
//!                 CounterEvent::ParamChanged(_) => start(&ctx),
//!                 CounterEvent::Tick => {
//!                     ctx.tlm.update(|t| t.count += 1);
//!                     if ctx.tlm.count == 5 {
//!                         ctx.quit();
//!                     }
//!                 }
//!             }
//!         }
//!     }
//! }
//!
//! events! {
//!     enum PrinterEvent {
//!         Cmd(PrinterCmd),
//!         Recorded(Recorded),
//!     }
//! }
//!
//! commands! {
//!     enum PrinterCmd {
//!         1 Stop => "Stop printing",
//!     }
//! }
//!
//! /// Prints the log, because keel itself prints nothing.
//! struct Printer;
//!
//! impl Component for Printer {
//!     type Event = PrinterEvent;
//!     type Params = ();
//!     type Tlm = ();
//!
//!     fn run(self, rx: Inbox<Self>, _ctx: Context<Self>) {
//!         for event in rx {
//!             match event {
//!                 PrinterEvent::Cmd(PrinterCmd::Stop) => return,
//!                 PrinterEvent::Recorded(item) => {
//!                     if let (To::Log, Ok(line)) = (item.to, LogPacket::decode(&item.payload)) {
//!                         let (time, severity) = (line.timestamp_us, line.severity);
//!                         println!("{time} {severity} {}: {}", line.module, line.message);
//!                     }
//!                 }
//!             }
//!         }
//!     }
//! }
//!
//! fn main() {
//!     let mut system = System::new(Clock::os());
//!     system.spawn("printer", 0, Printer);
//!     system.spawn("counter", 1, Counter);
//!     system.wait();
//!     system.shutdown();
//! }
//! ```
//!
//! | Declare | To get |
//! |---|---|
//! | [`params!`] | settings that can be changed while running |
//! | [`tlm!`] | the component's current state, readable from anywhere |
//! | [`commands!`] | what an operator can tell it to do |
//! | [`events!`] | everything its loop reacts to |
//! | [`messages!`] | what components send each other |
//!
//! Start with [`System`](system::System), [`Component`](system::Component) and
//! [`Context`](system::Context). `use keel_core::prelude::*;` imports what a component normally needs.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod bus;
mod channel;
pub mod clock;
pub mod commands;
pub mod entry;
pub mod error;
pub mod events;
pub mod handle;
pub mod log;
pub mod messages;
pub mod params;
pub mod prelude;
pub mod proto_wire;
pub mod schema;
pub mod system;
pub mod timer;
pub mod tlm;
