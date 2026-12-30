# How sending works

Everything a component sends is a `Message`. It goes through one of two threads, which check what each component listed in `events!` and wake only those that want it.

```mermaid
flowchart TD
    subgraph sends [A component sends]
        send["send!(…)"]
        line["log!(…)"]
        tlm["tlm!(…)"]
        param[a param is set]
    end

    send --> bus{{"<b>Bus thread</b><br>Is it for this component,<br>and a type it listed<br><i>from bus</i>?"}}
    send -. a copy, to record it .-> log{{"<b>Log thread</b><br>Is it a type this<br>component listed<br><i>from log</i>?"}}
    param --> bus
    param -. a copy .-> log
    line --> log
    tlm --> log

    bus -- yes --> inbox(["<b>The component's inbox</b>"])
    log -- yes --> inbox
    own["<b>Straight to it</b><br>its sources, such as serial<br>commands<br>its own param changes"] --> inbox
    %% Not drawn: keeps the box below the threads, clear of the other arrows.
    log ~~~ own
    inbox --> run["rx.next().await"]
```

If the answer is no, the component stays asleep. `Msg(Message)` says yes to every message sent to it on the bus, and `Recorded(Message)` to everything in the log.

- **The bus is for telling components things.** It delivers what `send!` sends to a component, or to all of them. It tells every component that listed `ParamChange` when a param is set.
- **A component can listen to just one node.** With `Position(GnssPosition) from NavigatorParams.gnss`, the bus thread also checks who sent it. When that param changes, the component tells the bus the new ID. If it never changes, it can be a field of the component: `from Navigator.gnss`. See [`examples/follow`](../examples/follow).
- **The log is for recording.** It gets log lines, telemetry, and a copy of everything on the bus.
- **What's meant for one component**, such as its commands, goes straight to it. Its timers don't travel at all: it keeps them itself, and `rx.next()` returns their events when they're due.

The two threads don't wait for each other. However much is being logged, messages between components aren't held up by it. It also means a recorder can hear about a message before or after the component it was sent to.

## Example: a ping

`ponger` listed `Ping(PingMsg) from bus`, and `recorder` listed `Recorded(Message)`.

```mermaid
sequenceDiagram
    participant pinger
    participant bus as Bus thread
    participant ponger
    participant log as Log thread
    participant recorder

    pinger->>bus: PingMsg
    pinger-->>log: a copy
    bus->>ponger: Ping(ping)
    log->>recorder: Recorded(message)
    ponger->>bus: PongMsg, to ping.src
    ponger-->>log: a copy
    bus->>pinger: Pong(pong)
    log->>recorder: Recorded(message)
```

## Example: a param change

`imu` listed `BaudChanged on IimParams.baud`, `saver` listed `Changed(ParamChange) from bus`, and `recorder` listed `Recorded(Message)`.

```mermaid
sequenceDiagram
    actor you
    participant imu
    participant bus as Bus thread
    participant saver
    participant log as Log thread
    participant recorder

    you->>imu: set imu.baud
    Note over imu: Changes it between two events,<br>on its own thread
    imu->>bus: ParamChange, for the others
    imu-->>log: a copy
    imu->>imu: BaudChanged, before its next event
    bus->>saver: Changed(change)
    log->>recorder: Recorded(message)
```
