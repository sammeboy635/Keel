//! A small framework for programs made of components, in the style of flight software.
//!
//! Each component has its own state, and handles one event at a time.
//! Components share nothing: they send each other proto3 messages by node ID. What a component
//! can do is declared in tables, so consoles, recorders, and web pages can work with every
//! component without knowing any of them.
//!
//! This is `examples/counter`:
//!
//! ```no_run
//! use keel_core::prelude::*;
//!
//! params! {
//!     pub struct CounterParams {
//!         period_ms: u32 = 500, 1..=60_000 => "Milliseconds between counts",
//!     }
//! }
//!
//! telemetry! {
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
//!         Cmd(CounterCmd) to self,
//!         Tick every CounterParams.period_ms ms,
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
//!     async fn run(self, mut ctx: Context<Self>) {
//!         while let Some(event) = ctx.next().await {
//!             match event {
//!                 CounterEvent::Cmd(CounterCmd::Reset) => tlm!(ctx, count = 0),
//!                 CounterEvent::Tick => {
//!                     tlm!(ctx, count += 1);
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
//!         Recorded(Msg) from all,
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
//!     async fn run(self, mut ctx: Context<Self>) {
//!         while let Some(event) = ctx.next().await {
//!             match event {
//!                 PrinterEvent::Recorded(message) => {
//!                     if let Some(line) = message.decode::<LogPacket>() {
//!                         let (time, severity) = (line.timestamp_us.as_secs_f64(), line.severity);
//!                         println!("{time:.3} {severity} {}: {}", line.module, line.message);
//!                     }
//!                 }
//!             }
//!         }
//!     }
//! }
//!
//! nodes! {
//!     PRINTER,
//!     COUNTER,
//! }
//!
//! fn main() {
//!     let mut system = System::new(Clock::os());
//!     system.spawn("printer", PRINTER, Printer);
//!     system.spawn("counter", COUNTER, Counter);
//!     system.wait();
//!     system.shutdown();
//! }
//! ```
//!
//! | Declare | To get |
//! |---|---|
//! | [`params!`] | settings that can be changed while running |
//! | [`telemetry!`] | the component's current state, readable from anywhere |
//! | [`commands!`] | what an operator can tell it to do |
//! | [`events!`] | everything its loop reacts to |
//! | [`messages!`] | what components send each other |
//!
//! Start with [`System`](system::System), [`Component`](system::Component) and
//! [`Context`](context::Context). `use keel_core::prelude::*;` imports what a component normally needs.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod address;
pub mod bus;
mod channel;
pub mod clock;
pub mod commands;
pub mod context;
pub mod entry;
pub mod error;
pub mod events;
pub mod handle;
pub mod hub;
pub mod log;
pub mod messages;
pub mod params;
pub mod prelude;
pub mod proto_wire;
pub mod schema;
pub mod sequence;
pub mod system;
pub mod timer;
pub mod tlm;
pub mod when;
