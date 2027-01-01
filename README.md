# Keel

A small Rust framework for programs made of components, in the style of flight software such as NASA's cFS and F´.

- **Nothing is shared.** Each component owns everything in its `ctx`, and handles one event at a time. It never needs an `Arc`, `Mutex`, or `Atomic*`.
- **Threads are taken care of.** A few threads run every component. The same program can also be simulated, an hour in a second.
- **One kind of data.** Messages, log lines, telemetry, and param changes are all proto3 messages, so anything can be recorded, shown, or sent on in the same way.
- **Declared, not registered.** Tables say what a component can do. Consoles, recorders, and web pages then work with every component without knowing any of them.
- **No dependencies.** Only the standard library, and no `unsafe`.

Keel is young: expect the API to change.

## Use it

```toml
[dependencies]
keel-core = { git = "https://github.com/sammeboy635/keel" }
```

It needs Rust 1.85 or later.

## A component

```rust
use keel_core::prelude::*;

params! {
    pub struct CounterParams {
        period_ms: u32 = 500, 1..=60_000 => "Milliseconds between counts",
    }
}

telemetry! {
    pub struct CounterTlm {
        count: u32, HI "Counted to {count}" => "Counts so far",
    }
}

commands! {
    pub enum CounterCmd {
        1 Reset => "Start again from 0",
    }
}

events! {
    pub enum CounterEvent {
        Cmd(CounterCmd),
        Tick every CounterParams.period_ms ms,
    }
}

struct Counter;

impl Component for Counter {
    type Event = CounterEvent;
    type Params = CounterParams;
    type Tlm = CounterTlm;

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                CounterEvent::Cmd(CounterCmd::Reset) => tlm!(ctx, count = 0),
                CounterEvent::Tick => {
                    tlm!(ctx, count += 1);
                    if ctx.tlm.count == 5 {
                        ctx.quit();
                    }
                }
            }
        }
    }
}
```

Start it with a name and a node ID:

```rust
nodes! {
    COUNTER,
}

fn main() {
    let mut system = System::new(Clock::os());
    system.spawn("counter", COUNTER, Counter);
    system.wait();
    system.shutdown();
}
```

Keel itself prints nothing. [`examples/counter`](examples/counter/src/main.rs) is this program with a small component that prints the log:

```sh
cargo run -p keel-counter
```

## Messages between components

[`examples/ping-pong`](examples/ping-pong) has two pingers and a ponger that answers them. It's the place to see `messages!`, commands, and two instances of one component:

```sh
cargo run -p keel-ping-pong
```

[`examples/follow`](examples/follow) has two GNSS receivers and a navigator that listens to only one of them. Which one is a param, so it can switch while running. Two monitors each listen to the one they were given in `main.rs`:

```sh
cargo run -p keel-follow
```

## The demo

[`examples/demo`](examples/demo) is a whole app: a [console](crates/components/console), a live web page, MCAP recordings, saved params, health checks, a GNSS receiver, and an IMU. Each is an ordinary component that you can use or copy in your own project.

```sh
cargo run -p keel-demo    # then open http://127.0.0.1:8080
```

## The tables

| Declare | To get |
|---|---|
| `params!` | settings with a default, and a range or a list of choices, that can be changed while running |
| `telemetry!` | the component's current state, readable from anywhere; a value can also write a log line when it changes |
| `commands!` | what an operator or another component can tell it to do, with parsing and help. Also a program's own arguments, with `read_args` |
| `events!` | everything its loop reacts to |
| `messages!` | what components send each other, as proto3 |
| `settings!` | what the program must be told before it starts, such as a Wi-Fi password: from a text file, never shown, and an error if one is missing |
| `nodes!` | the program's node IDs, numbered from 1 |

| Inside `run` | To |
|---|---|
| `log!(ctx, WARN, "Can't send: {error}")` | write a log line |
| `tlm!(ctx, sent += 1, last_ping = count)` | change telemetry; for more than `=` or `+=`, there's `ctx.update_tlm` |
| `send!(ctx, id, message)` | send a message to a node, or to all of them with `ALL_NODES` |

To start one instance with other params than the defaults, say so where it's spawned: `Serial { to: IMU }.with(|params| params.baud = 921_600)`. `param reset` goes back to that. With a [saver](crates/components/saver), a param set from the console keeps its value across restarts, whatever the code says, until it's reset.

What a component lists in `events!` decides what it's sent:

| Event | Arrives when |
|---|---|
| `Cmd(MyCmd)` | an operator or another component sends it, or everyone, one of its commands (any name) |
| `Ping(Msg<PingMsg>)` | another node sends that message to it, or to everyone (any name) |
| `Ping(PingMsg)` | the same, when only the contents matter, not who sent it or when |
| `Position(Msg<GnssPosition>) from MyParams.gnss` | the node with the ID in that param, or field of the component, sends that message (any name). A field can also be a `Vec<NodeId>`, for several |
| `Heard(Msg)` | another node sends it, or everyone, anything: also log lines and telemetry (any name) |
| `PortChanged on MyParams.port` | that param was set (any name) |
| `Changed(Msg<ParamChange>)` | a param of another component is set (any name) |
| `Imu(Msg<IimTlm>) from MyParams.imu` | telemetry of that type changes, in the node with that ID (any name) |
| `Line(Msg<LogPacket>) from all` | any component sends that message, to anyone (any name) |
| `Imu(Msg<IimTlm>) from all` | telemetry of that type changes, in any component (any name) |
| `Recorded(Msg) from all` | any component sends anything (any name) |
| `Started(InstanceStarted)` | another instance starts (any name). Those from before are in `ctx.handles` |
| `Tick every 1 s` | that much time has passed, again and again (any name) |
| `Begin after 250 ms` | that much time has passed since it started, once (any name) |
| `Read(Vec<u8>)` or `Stopped`, which hold no message | the component's own sources and threads send it (any name) |

## Sending messages

Instances send each other messages by node ID with `send!(ctx, id, message)`. Sending to 0 (`ALL_NODES`) reaches every other node. List a message in `events!` to receive it: `Ping(Msg<PingMsg>)` arrives with its fields and who sent it, `ping.count` and `ping.src`. An ID is only an address: what a component hears is up to its `events!`. No component can have ID 0.

Commands are messages too: `send!(ctx, PINGER, PingerCmd::Send { count: 5 })` does the same as typing `pinger send 5`. Sent to `ALL_NODES`, a command reaches every component that has it. In `main`, which has no `ctx`, it's `system.send(PINGER, PingerCmd::Start)`. A component that gets a command that isn't one of its own logs a warning.

Everything a component sends is a `Msg`, also a line of the log and telemetry, which are messages to everyone: the ID of who sent it and when (`line.src` and `line.at` for a log line), where it's going, and its contents. `ctx.name(&line)` gives the sender's name. It travels packed, as proto3. A `Msg<PingMsg>` has been opened, so you can read its fields. A plain `Msg` can be of any type and is still packed: `message.decode::<PingMsg>()` reads the contents, or gives `None` if it's something else.

[`docs/sending.md`](docs/sending.md) has charts of how it all travels.

[`Link`](crates/components/link/src/link.rs) forwards messages between two computers, over UDP or the ESP32's LoRa radio. [`docs/links.md`](docs/links.md) has charts of that.

## Features that work on every component

A feature is an ordinary component. What it lists in `events!` decides what it can do:

| Event | Gives it | Example |
|---|---|---|
| `Recorded(Msg) from Recorder.record` | what `main` picks: `subscribe::<Msg>()` is everything any component sends | [recorder](crates/components/recorder/src/recorder.rs) |
| `Recorded(Msg) from all` | everything any component sends | [console](crates/components/console/src/console.rs), [web](examples/demo/src/web.rs) |
| `Changed(Msg<ParamChange>) from all` | every param change, in any component | [saver](crates/components/saver/src/saver.rs) |
| `Started(InstanceStarted)` | the ID of each instance that starts later | [saver](crates/components/saver/src/saver.rs) |

To reach the others, every component has `ctx.handles`: a `Handle` for each instance, such as `ctx.handles.find("pinger")`.

`handle.command(&ctx, &["send", "5"])` sends the instance a command, as if typed, and `handle.commands` lists them. `handle.set_param(&ctx, "interval_ms", Some("5"))` sets a param, or resets it with `None`. Both check what they're given first, and fail if it's wrong. What they send is an ordinary message to its ID, so if the instance has stopped, the log says so. `handle.params` has its params, and a `ParamChange` arrives when one is set. A component that starts later catches up with `send!(ctx, ALL_NODES, ParamAsk {})`. Everyone is sent an `InstanceStarted` for each new instance, and the hub sends `InstanceStuck`, `InstanceRecovered` and `InstanceStopped`. None of these wait, so a hung component can't hang the feature too. The components being reached need no code for any of this.

[`ctx.handles`](crates/keel-core/src/handles.rs) says how each instance started. A feature that needs to know how they are now lists `Recorded(Msg) from all`, and passes each one to `ctx.handles.update(&message)`. Then every handle has its instance's params, its latest telemetry in `handle.tlm`, and whether it's `running`.

## Timers and sequences

For something that happens as long as the component runs, list it in `events!` with how often: `Tick every 1 s`. The time can also be a `Duration`, a field of the component (`Tick every MyComponent.period`), or a param, as in the counter above. Then it changes when the param does. For something that happens once, shortly after it starts: `Begin after 250 ms`.

**Prefer this style.** Then `events!` shows everything that wakes the component, and no branch can forget to start a timer. Often a timer that seems to need different waits doesn't: [`Serial`](crates/components/stream/src/serial.rs) lists `Check every 1 s`, and each time looks whether there's something to do.

To stop such an event, say which one: `ctx.timers.stop(MyEvent::Tick)`. `ctx.timers.reset(MyEvent::Tick)` counts again from zero, also if it was stopped or has already arrived. The [pinger](examples/ping-pong/src/pinger.rs) does this to start and stop on command. To notice when something goes quiet, list `Silent after 5 s`, and `reset` it each time something arrives.

For several events in a row, play a `timetable!` with `ctx.timers.add_sequence()`:

```rust
let demo = ctx.timers.add_sequence();
ctx.timers.play(&demo, timetable! {
    0 ms => MyEvent::Open,
    500 ms => MyEvent::Measure,
    2 s => MyEvent::Close,
});
```

Each arrives at its time, and the component handles other events in between. After `ctx.timers.cancel(&demo)`, or `ctx.timers.play` with another timetable, nothing more arrives from before. The [IMU](examples/demo/src/iim.rs) sets itself up this way.

## Devices

For a device on a serial port, spawn a [`Serial`](crates/components/stream/src/serial.rs) for it, or a [`Udp`](crates/components/stream/src/udp.rs) or [`Tcp`](crates/components/stream/src/tcp.rs) if it's on the network: that opens the port, and trades bytes with your component as `StreamBytes`. For anything else, the component owns the device and turns its data into messages. How it reads depends on the device:

- **It answers when asked** (most I2C and SPI sensors): read it on an event listed with `every`.
- **It sends when it wants** (serial, UDP): `ctx.source(move || read(&mut port).map(MyEvent::Received), MyEvent::Stopped)`. The closure can wait, because it runs on its own thread. An error is logged, ends it, and sends `Stopped`. Dropping the `Source` it returns ends it too.

The demo's [GNSS receiver](examples/demo/src/septentrio.rs) and [IMU](examples/demo/src/iim.rs) each use a `Serial`, which is itself an example of the second kind.

## Threads

The [hub](crates/keel-core/src/hub.rs) holds every component that's waiting. When something arrives for one, or its timer is due, the hub sends the component to a free thread. It comes back once `ctx.next()` has nothing left for it. After a millisecond it comes back anyway, and gets in line again. [`docs/architecture.md`](docs/architecture.md) shows this in charts.

- **There are two threads for components,** or as many as you say: `System::new(Clock::os()).threads(4)`. The hub has one of its own, and so does each `Source`.
- **A component that blocks keeps its thread from the others.** If every thread has one that's blocking, all the others wait until one is done. So have more threads than components that block at the same time, or do the waiting in a `Source`.
- **What `run` keeps has to be `Send`,** because it can be on another thread after each event. An `Rc` doesn't compile.
- **`ctx.next()` is all it can await.** A component that awaits anything else is stopped, with a warning in the log.
- **There's no sleep that frees the thread.** `thread::sleep` keeps it from the others, and makes a simulation wait too. That's fine for a few milliseconds now and then, such as while a chip resets. For longer, use a timer, or a `timetable!` for several steps.

## Simulation

```rust
let mut system = System::simulated();
// Spawn the components as usual, then:
system.run_for(Duration::from_secs(3600));
system.shutdown();
```

The clock starts at 0 and skips to the next timer whenever no component has anything left to do. No timer is late, and everything happens in the same order each time. That's as long as components take the time from `ctx.now()`, and none uses a `Source` or a thread of its own: spawn one that acts like the device instead.

To drive it from outside, such as in a test, send commands and read what everyone sent:

```rust
let messages = system.tap();
system.send(PINGER, PingerCmd::Send { count: 5 });
system.run_for(Duration::from_secs(1));
let lines = messages.try_iter().filter_map(|message| message.decode::<LogPacket>());
```

Both work without a simulation too, but then nothing says when the command is done.

## Clock and timer limits

- **Lateness doesn't build up with `every`,** but it does if you `reset` an `after` each time. Periods missed entirely are skipped, not sent in a burst, and a warning in the log says how many. So measure time with `ctx.now()` rather than by counting events.
- **A timer event waits until the component is free.** Then it goes ahead of what's in the inbox, but never twice in a row while something else is waiting. Work that needs microsecond timing belongs in an interrupt handler or driver.
- **Timers are as late as the OS wakes the thread.** macOS wakes longer sleeps later: about 2 ms late for a 10 ms timer, up to 5 ms for a 50 ms sleep. Measure your own target with the demo's [performance test](examples/demo#build-and-test).

`System::new` takes a `Clock`, which is normally `Clock::os()`. With `Clock { speed: 1000, ..Clock::os() }`, everything that uses keel's time runs 1000 times faster. Components still take as long as ever to handle an event, so at too high a speed they miss periods. You can also give it your own `now_us`, which must follow real time and never go backwards.

## Layout

| Folder | Contents |
|---|---|
| [`crates/keel-core`](crates/keel-core) | the library |
| [`crates/components`](crates/components) | components ready to spawn, each a crate of its own, so that a program only builds what it uses: [`console`](crates/components/console) prints the log and runs typed lines, [`health`](crates/components/health) warns when a component hangs or stops, [`link`](crates/components/link) forwards messages to another computer that runs keel, [`recorder`](crates/components/recorder) records everything to files, [`saver`](crates/components/saver) keeps params across restarts, [`secure`](crates/components/secure) encrypts what goes between two programs that have the same key, [`stream`](crates/components/stream) connects devices and other programs over serial ports, UDP, and TCP |
| [`crates/support`](crates/support) | what several components use: [`history`](crates/support/src/history.rs) keeps the latest lines and messages, and [`mcap`](crates/support/src/mcap.rs) writes recordings |
| [`crates/testing`](crates/testing) | what the tests of several crates use |

In the library:

| File | Contents |
|---|---|
| `src/prelude.rs` | what a component normally needs |
| `src/context.rs` | `Context`: everything a component has |
| `src/address.rs` | `Address`: where to reach a component |
| `src/system.rs` | `Component`, `System`: instances, wiring, and shutdown |
| `src/hub.rs` | the hub: runs the components, and gets everything they send |
| `src/router.rs` | `send!`, and who hears which message |
| `src/wire.rs` | a `Msg` as bytes, for links |
| `src/params.rs`, `tlm.rs`, `commands.rs`, `events.rs`, `messages.rs` | the tables; `Msg` is in `messages.rs` |
| `src/handle.rs` | `Handle`: reaches another instance |
| `src/timer.rs`, `clock.rs` | timers, and where time comes from |
| `src/sequence.rs` | `Sequence` and `timetable!`: events at set times |
| `src/entry.rs` | log lines: `log!`, `Severity`, `LogPacket` |
| `src/schema.rs`, `proto_wire.rs` | field types, message descriptions, and the wire format |
| `src/error.rs` | `Malformed` (bad bytes) and `Rejected` (a refused command or param) |

[`docs/concepts.md`](docs/concepts.md) has every concept of keel-core and how they're connected. [`docs/architecture.md`](docs/architecture.md) has charts of how these work together. [`docs/ideas.md`](docs/ideas.md) has things it could do but doesn't yet.

## Test

```sh
cargo test                # the library and the small examples
cargo test --workspace    # and the demo
cargo doc --open
```

## License

[MIT + No Capture (MITNC-1.1)](LICENSE): MIT-style rights for everyone except AI labs that train on public work and then restrict public research or keep their best models to a chosen few. It is source-available, not OSI open source.
