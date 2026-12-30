# How sending works

Everything a component sends is a `Msg`, and goes to the hub once. The hub checks what each component listed in `events!`, and wakes only those that want it.

```mermaid
flowchart TD
    subgraph sends [A component sends]
        send["send!(…)"]
        param[a param is set]
        line["log!(…)"]
        tlm["tlm!(…)"]
    end

    sends --> hub{{"<b>Hub</b><br>Is it for this component, and a type it listed <i>from bus</i>?<br>Or a type it listed <i>from log</i>, whoever it's for?"}}
    hub -- yes --> mail(["<b>The component's mail</b>"])
    own["<b>Straight to it</b><br>its sources, such as serial<br>commands<br>its own param changes"] --> mail
    mail --> run["ctx.next().await"]
```

If the answer is no, the component stays asleep. `Heard(Msg) from bus` says yes to every message sent to it on the bus, and `Recorded(Msg) from log` to everything.

- **The bus is for telling components things.** It delivers what `send!` sends to a component, or to all of them. It tells every component that listed `ParamChange` when a param is set.
- **A component can leave out what's sent to everyone.** With `Received(Msg<StreamBytes>) to self`, only messages sent to its own ID wake it.
- **A component can listen to just one node.** With `Position(Msg<GnssPosition>) from NavigatorParams.gnss`, the hub also checks who sent it. When that param changes, the component tells the hub the new ID. If it never changes, it can be a field of the component: `from Navigator.gnss`. See [`examples/follow`](../examples/follow).
- **The log is for recording.** It hears log lines, telemetry, and everything on the bus.
- **What's meant for one component**, such as its commands, goes straight to it. Its timers don't travel at all: it keeps them itself, and `ctx.next()` returns their events when they're due.

One hub passes on everything, in the order it arrives, so a lot of logging does hold up messages between components a little. On a Mac, 100,000 log lines a second make a message and its answer take about 0.2 ms longer.

## Example: a ping

`ponger` listed `Ping(Msg<PingMsg>) from bus`, and `recorder` listed `Recorded(Msg) from log`.

```mermaid
sequenceDiagram
    participant pinger
    participant hub as Hub
    participant ponger
    participant recorder

    pinger->>hub: PingMsg
    hub->>recorder: Recorded(message)
    hub->>ponger: Ping(ping)
    ponger->>hub: PongMsg, to ping.src
    hub->>recorder: Recorded(message)
    hub->>pinger: Pong(pong)
```

## Example: a param change

`imu` listed `SetupChanged on IimParams.{rate_div, pps_sync}`, `saver` listed `Changed(Msg<ParamChange>) from bus`, and `recorder` listed `Recorded(Msg) from log`.

```mermaid
sequenceDiagram
    actor you
    participant imu
    participant hub as Hub
    participant saver
    participant recorder

    you->>imu: set imu.rate_div
    Note over imu: Changes it between two events
    imu->>hub: ParamChange, for the others
    imu->>imu: SetupChanged, before its next event
    hub->>recorder: Recorded(message)
    hub->>saver: Changed(change)
```
