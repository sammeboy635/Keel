# How keel works

A program is a set of components, one hub, and a few threads. The hub holds the components that are waiting, and lends each one a thread when there's something for it to do.

| Chart | Answers |
|---|---|
| [The parts](#the-parts) | What is there, and which thread is it on? |
| [A component's life](#a-components-life) | Where is a component when it isn't running? |
| [One event, step by step](#one-event-step-by-step) | What happens between sending something and handling it? |
| [What `ctx.next()` gives first](#what-ctxnext-gives-first) | If several things are waiting, which goes first? |
| [Blocking](#blocking) | What if a component is slow? |
| [Sources](#sources) | How does it wait for a device or a network? |
| [Simulation](#simulation) | How does an hour pass in a second? |
| [Start and shutdown](#start-and-shutdown) | In what order does it all start and stop? |
| [A whole program](#a-whole-program) | How does this look on a real chip? |

Who gets which message has a page of its own: [How sending works](sending.md).

## The parts

```mermaid
flowchart LR
    subgraph mainthread ["The main thread"]
        main["<b>main()</b><br>spawns the components,<br>then sleeps in wait()"]
    end

    subgraph hubthread ["The hub's thread"]
        hub{{"<b>Hub</b><br>passes on every message<br>knows when each timer is due"}}
        waiting["<b>Waiting components</b><br>each with its params, telemetry,<br>timers and mail"]
        hub --- waiting
    end

    subgraph workers ["Worker threads: 2, or as many as you say"]
        w0["keel-0<br>runs one component"]
        w1["keel-1<br>runs one component"]
    end

    subgraph sources ["One thread for each source"]
        source["waits for a device<br>or a connection"]
    end

    hub <-- "a component, there and back" --> w0
    hub <-- "a component, there and back" --> w1
    source -- "its component<br>has mail" --> hub
    main -- "spawn, shutdown" --> hub
```

**The component itself moves between threads,** with everything it owns. It's only ever in one place, so nothing needs a lock.

That works because `run` is an `async fn`. Each time it waits in `ctx.next().await`, Rust can put it aside as a value, and any thread can continue it later.

**The main thread runs no components.** They start as soon as they're spawned, so `main` can do other things while they run, before it calls `wait()`. In a simulation, they start with `run_for` or `wait`.

## A component's life

```mermaid
stateDiagram-v2
    state "Waiting in the hub, without a thread" as Waiting
    state "Ready, in line for a free thread" as Ready
    state "Running on a worker thread" as Running

    [*] --> Ready: spawn
    Ready --> Running: a thread is free
    Running --> Waiting: nothing left to handle
    Running --> Ready: there's more for it
    Waiting --> Ready: something arrives, or a timer is due
    Running --> [*]: run returns or panics
```

- **Waiting costs no thread.** Ten components can share two threads because most of them are waiting.
- **The line is first come, first served.** After a millisecond, a component with more to handle goes to the back of the line, so a busy one can't keep a thread to itself. An event is never cut short.
- **A panic only ends that component.** The thread goes on to run the others.
- **The hub notices what's stuck.** If a component isn't back after a second or two, the hub sends everyone an `InstanceStuck`, then an `InstanceRecovered` once it is. When one ends, that's an `InstanceStopped`.

## One event, step by step

`pinger` sends a ping to `ponger`, which is waiting.

```mermaid
sequenceDiagram
    participant w0 as keel-0
    participant hub as Hub
    participant mail as ponger's mail
    participant w1 as keel-1

    Note over w0: runs pinger
    w0->>hub: send!(ctx, PONGER, ping)
    Note over hub: ponger listed<br>Ping from bus
    hub->>mail: Ping(ping)
    Note over hub: ponger is ready
    hub->>w1: ponger itself
    Note over w1: continues its run
    w1->>mail: ctx.next() takes the ping
    Note over w1: handles it
    w1->>hub: waiting, next timer due at 2.5 s
    w1->>hub: ponger itself
    Note over hub: holds it until 2.5 s,<br>or more arrives
```

`pinger` doesn't wait for any of this: `send!` returns right away.

## What `ctx.next()` gives first

```mermaid
flowchart TD
    next(["ctx.next().await"]) --> param{"Was one of its own<br>params just set?"}
    param -- yes --> on["Its event for that param,<br>such as PortChanged"]
    param -- no --> timer{"Is a timer due?"}
    timer -- yes --> tick["The timer's event"]
    timer -- no --> mail{"What's the oldest<br>in its mail?"}
    mail -- "an event" --> event["That event"]
    mail -- "someone sets a param,<br>or asks which were set" --> runs["Does it, then<br>looks again"]
    runs --> param
    mail -- "shutdown" --> none["None, so the loop ends"]
    mail -- "nothing" --> wait["Goes back to the hub<br>until something arrives"]
    wait --> param
```

- **Timers go ahead of mail, but never twice in a row while mail is waiting.** After a timer's event, the last two questions swap places. So a lot of mail can't hold up a timer for long, and a fast timer can't hold up the mail.
- **Params only change here,** so they never change while an event is being handled.

## Blocking

A component that blocks, by sleeping or writing to a slow connection, keeps its thread. This is what two threads do, with made-up times:

```mermaid
gantt
    title One component blocks: the others share the other thread
    dateFormat x
    axisFormat %L ms
    section keel-0
    log_sender blocks   :crit, 0, 300
    section keel-1
    imu    :0, 60
    gnss   :60, 120
    health :120, 180
    imu    :180, 240
    gnss   :240, 300
```

```mermaid
gantt
    title Two components block: everything else waits
    dateFormat x
    axisFormat %L ms
    section keel-0
    log_sender blocks   :crit, 0, 200
    imu    :200, 250
    health :250, 300
    section keel-1
    recorder blocks     :crit, 0, 220
    gnss   :220, 300
```

So have more threads than components that can block at the same time, with `System::new(Clock::os()).threads(3)`, or do the waiting in a source.

## Sources

Some waiting has no end, such as for the next bytes from a serial port. A source does it on a thread of its own, and the component only gets the result.

```mermaid
sequenceDiagram
    participant device as Device
    participant source as Source's thread
    participant hub as Hub
    participant worker as A worker thread

    Note over worker: ctx.source(…)<br>starts it
    loop until the component drops the Source
        source->>device: read
        Note over source: waits
        device-->>source: bytes
        source->>hub: Received(bytes) is in its mail
        hub->>worker: the component
        Note over worker: handles Received
    end
    Note over source: If read fails, it logs why,<br>sends Stopped,<br>and ends
```

| It waits | Use | Because |
|---|---|---|
| for a set time | a timer | it costs no thread |
| for a device that answers right away | nothing special | a worker is only busy for a moment |
| for as long as it takes | a source | it would keep a worker from everyone else |

## Simulation

With `System::simulated()`, the hub also owns the clock. It sees everything, so it knows when nobody has anything left to do. Then nothing can happen before the next timer, and it can skip straight to that.

```mermaid
flowchart TD
    start(["run_for(1 hour)"]) --> busy{"Is a component<br>running or ready?"}
    busy -- yes --> run["Let it finish.<br>The clock stands still"]
    run --> busy
    busy -- no --> next{"Is a timer due<br>within the hour?"}
    next -- yes --> skip["Set the clock to<br>when it's due"]
    skip --> busy
    next -- no --> done["Set the clock to the end<br>of the hour, and return"]
```

There's only one worker thread in a simulation, so everything happens in the same order each time.

## Start and shutdown

```mermaid
sequenceDiagram
    participant main
    participant hub as Hub
    participant most as Most components
    participant last as Those that list<br>something from all

    main->>hub: System::new starts its thread
    main->>hub: spawn, for each component
    Note over hub: The first spawn also<br>starts the worker threads
    hub->>most: run
    hub->>last: run
    main->>main: wait()
    most->>main: ctx.quit()

    Note over main,last: shutdown()
    main->>hub: From now on, only from all hears messages
    main->>most: Quit
    Note over most: ctx.next() gives None.<br>Then it cleans up
    most->>last: final log lines, through the hub
    most-->>main: finished
    main->>last: Quit, one at a time
    last-->>main: finished
    main->>hub: Stop
```

**Those that list something `from all` stop last,** and among them the last one spawned stops first. So spawn the component that prints or records the log first, and it hears the final lines of all the others.

## A whole program

[`esp32/ping-pong`](../esp32/ping-pong/src/main.rs) has fourteen components on three worker threads. Four of them each have a source. Three wait for connections, and `lora_port` waits for its radio.

```mermaid
flowchart LR
    subgraph sources ["Sources, a thread each"]
        uploads["uploads<br>receives a new program"]
        readers["log_readers<br>waits for someone to read the log"]
        consoles["console_port's<br>waits for lines from a computer"]
        radio["lora_radio<br>waits for the radio's pin"]
    end

    subgraph components ["Fourteen components"]
        updater
        log_sender
        console_port
        lora_port
        others["saver<br>console<br>wifi<br>board<br>radio_link<br>console_link<br>display<br>ponger<br>nav_pinger<br>radio_pinger"]
    end

    hub{{"<b>Hub</b><br>a thread: keel-hub"}}
    workers["<b>3 threads</b><br>keel-worker"]

    uploads --> updater
    readers --> log_sender
    consoles --> console_port
    radio --> lora_port
    components <-- "wait here, and send<br>through here" --> hub
    hub <-- "run here, up to<br>three at a time" --> workers
```

That's eight threads for keel, each with an 8 KB stack, besides the ones that ESP-IDF starts. `board threads` in the console lists them all, with how much of its stack each has used. The one of `console_port` is called `pthread` there, because only code for the chip can name its threads.

## In the code

| Part | File |
|---|---|
| The hub and the worker threads | [`hub.rs`](../crates/keel-core/src/hub.rs) |
| Who hears which message | `Router` in [`bus.rs`](../crates/keel-core/src/bus.rs) |
| `ctx.next()`, sources, and all that a component owns | [`context.rs`](../crates/keel-core/src/context.rs) |
| Timers and their schedule | [`timer.rs`](../crates/keel-core/src/timer.rs) |
| `spawn`, `wait`, and `shutdown` | [`system.rs`](../crates/keel-core/src/system.rs) |
| Real and simulated time | [`clock.rs`](../crates/keel-core/src/clock.rs) |
