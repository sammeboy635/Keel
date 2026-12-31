# How sending works

Everything a component sends is a `Msg`, and goes to the hub once. The hub checks what each component listed in `events!`, and wakes only those that want it.

```mermaid
flowchart TD
    subgraph sends [A component sends]
        send["send!(…), also for commands"]
        param[a param is set]
        line["log!(…)"]
        tlm["tlm!(…)"]
    end

    sends --> hub{{"<b>Hub</b><br>Is it for this component, and a type it listed <i>from bus</i>?<br>Or a type it listed <i>from all</i>, whoever it's for?"}}
    hub -- yes --> mail(["<b>The component's mail</b>"])
    own["<b>Straight to it</b><br>its sources, such as serial<br>its own param changes"] --> mail
    mail --> run["ctx.next().await"]
```

If the answer is no, the component stays asleep. `Heard(Msg) from bus` says yes to every message sent to it or to everyone, and `Recorded(Msg) from all` to everything.

- **There's one bus, and everything is on it.** `from bus` hears what's for that component: what `send!` sends to it, or to all of them. When a param is set, its component sends a `ParamChange` to all of them.
- **A component can leave out what's sent to everyone.** With `Received(Msg<StreamBytes>) to self`, only messages sent to its own ID wake it.
- **A component can listen to just one node.** With `Position(Msg<GnssPosition>) from NavigatorParams.gnss`, the hub also checks who sent it. When that param changes, the component tells the hub the new ID. If it never changes, it can be a field of the component: `from Navigator.gnss`. A field can also be a list of nodes. See [`examples/follow`](../examples/follow).
- **`from all` hears everything,** whoever it's for: messages between others, log lines, telemetry, and even its own. It's for recording and showing.
- **Setting a param is a message.** Typing `param set imu.rate_div 4` checks the value, then sends a `ParamSet` to `imu`. keel handles that one itself, so the component only hears of it if it lists the param with `on`.
- **Commands are messages.** Typing `pinger start` sends a `PingerCmd::Start` to it from the console, and any component can send the same with `send!`.
- **What comes from its own sources** goes straight to a component. Its timers don't travel at all: it keeps them itself, and `ctx.next()` returns their events when they're due.

One hub passes on everything, in the order it arrives, so a lot of logging does hold up messages between components a little. On a Mac, 100,000 log lines a second make a message and its answer take about 0.2 ms longer.

## Example: a ping

`ponger` listed `Ping(Msg<PingMsg>) from bus`, and `recorder` listed `Recorded(Msg) from all`.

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

`imu` listed `SetupChanged on IimParams.{rate_div, pps_sync}`, `saver` listed `Changed(Msg<ParamChange>) from all`, and `recorder` listed `Recorded(Msg) from all`.

```mermaid
sequenceDiagram
    actor console
    participant imu
    participant hub as Hub
    participant saver
    participant recorder

    Note over console: Checks the new value
    console->>hub: ParamSet, to imu
    hub->>recorder: Recorded(message)
    hub->>imu: ParamSet
    Note over imu: Changes it between two events
    imu->>hub: ParamChange, to everyone
    imu->>imu: SetupChanged, before its next event
    hub->>recorder: Recorded(message)
    hub->>saver: Changed(change)
```
