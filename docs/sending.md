# How sending works

Everything a component sends is a `Message`. It goes through one of two threads, which check what each component listed in `events!` and wake only those that want it.

```mermaid
flowchart TD
    subgraph sends [A component sends]
        send["ctx.bus.send(…)"]
        line["log!(…)"]
        tlm["ctx.tlm.update(…)"]
        param[a param is set]
    end

    send --> bus{{"<b>Bus thread</b><br>Is it addressed to this<br>component, and a type<br>it listed <i>from bus</i>?"}}
    send -. a copy, to record it .-> log{{"<b>Log thread</b><br>Is it a type this<br>component listed<br><i>from log</i>?"}}
    line --> log
    tlm --> log
    param --> log

    bus -- yes --> inbox(["<b>The component's inbox</b>"])
    log -- yes --> inbox
    own["<b>Straight to it</b><br>its timers<br>its sources, such as serial<br>commands<br>its own param changes"] --> inbox
    %% Not drawn: keeps the box below the threads, clear of the other arrows.
    log ~~~ own
    inbox --> run["for event in rx"]
```

If the answer is no, the component stays asleep. `Msg(Message)` says yes to every type on the bus, and `Recorded(Message)` to everything in the log.

- **`ctx.bus.send`** uses both: the bus delivers the message, and the log records a copy.
- **Log lines, telemetry, and param changes** go only through the log.
- **What's meant for one component**, such as its timers and commands, goes straight to it.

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

`imu` listed `BaudChanged on IimParams.baud`, and `saver` listed `Changed(ParamChange) from log`.

```mermaid
sequenceDiagram
    actor you
    participant imu
    participant log as Log thread
    participant saver
    participant recorder

    you->>imu: set imu.baud
    Note over imu: Changes it between two events,<br>on its own thread
    imu->>log: ParamChange
    imu->>imu: BaudChanged, before its next event
    log->>saver: Changed(change)
    log->>recorder: Recorded(message)
```
