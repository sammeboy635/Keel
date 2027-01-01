# The concepts of keel-core

Every concept, what it does in a sentence, and what it's connected to. For how they work over time, see [How keel works](architecture.md) and [How sending works](sending.md).

## While it runs

One instance from the inside, and everything it touches. Thick arrows are the way a message goes.

```mermaid
flowchart TB
    main["main()"] -- spawns --> system["<b>System</b><br>starts and stops all instances"]
    system -- "starts" --> hub
    system -- "makes one for each instance" --> ctx

    clock["<b>Clock</b><br>real or simulated time"] -- "says when timers are due" --> hub

    subgraph instance ["One instance"]
        component["<b>Component</b><br>your code: run()"]
        subgraph ctx ["<b>Context</b>: ctx"]
            next["<b>next()</b><br>gives one event at a time"]
            params["<b>Params</b><br>its settings"]
            timers["<b>Timers</b><br>every, after, sequences"]
            tlm["<b>Tlm</b><br>its state"]
            handles["<b>Handles</b><br>a Handle for each instance"]
        end
        mail(["<b>Mail</b><br>its inbox"])
    end

    source["<b>Source</b><br>a thread that waits<br>for a device"]
    hub{{"<b>Hub</b><br>passes on messages,<br>lends components a thread"}}

    next == event ==> component
    component == "send! and log!" ==> hub
    component -- "tlm!" --> tlm
    component -- "command, set_param" --> handles
    tlm == "when it changes" ==> hub
    params == "ParamChange" ==> hub
    handles == "commands, ParamSet" ==> hub
    hub == "if a Subscription wants it" ==> mail
    source -- "through its Address" --> mail
    mail ==> next
    timers -- "when due" --> next
    next -- "ParamSet" --> params
    params -- "new period" --> timers
```

| Concept | What it does | Connected to |
|---|---|---|
| **`System`** | Spawns the instances, waits, and shuts them down. `main` owns it | Makes the `Hub`, and a `Context` and `Handle` for each instance |
| **`Component`** | Your code: a type with a `run` that handles events. An *instance* is one that runs, with a name and a node ID | Gets everything through its `Context` |
| **`Context`** | All that one instance owns. Nobody else can touch it, so it needs no locks. `send!` and `log!` go through it, and it fills in the time and who sent it | Sends to the `Hub`. Holds the `Tlm`, `Params`, `Timers`, `Handles` and `Mail` |
| **`Hub`** | One thread that everything goes through. It passes on messages, and lends each component a worker thread when there's something for it | Gets each `Msg` that an instance sends, and puts it in the `Mail` of those that want it |
| **`Msg`** | One message: when, from whom, to whom, and its contents as proto3 bytes. Also log lines, telemetry, and commands | Its `Schema` says how to read it |
| **`Subscription`** | One kind of message that a component wants: its type, who it's from, and who it's for | Made by `events!` or `subscribe`, and checked by the `Hub` |
| **`Mail`** | The inbox of one instance: its events, and what keel handles for it, such as a `ParamSet` | Filled by the `Hub` and by sources, and emptied by `ctx.next()` |
| **`Params`** | Settings that can change while it runs. Each new value is checked | Set by a `ParamSet`. Sends everyone a `ParamChange`, and updates timers and subscriptions that depend on it |
| **`Tlm`** | Its current state, for others to see. Sent when it changes | Sends a `Msg` to the `Hub` |
| **`Timers`** | The events listed with `every` and `after`, and sequences played from a `timetable!` | Give their events to `ctx.next()`. The `Hub` wakes the component when one is due |
| **`Handle`** | One instance from the outside: its name, commands, params, latest telemetry, and whether it's running | Sends it commands and a `ParamSet`, from the `ctx` you give it |
| **`Handles`** | `ctx.handles`: a `Handle` for each instance | `update` keeps it up to date from each `Msg` |
| **`Address`** | Gives one instance its own events directly, without the `Hub` | From `spawn` or `ctx.address()`, for threads that the component starts |
| **`Source`** | A thread that waits for a device, so that the component doesn't have to | Puts events in the `Mail` |
| **`Clock`** | Where time comes from. In a simulation, the `Hub` skips ahead to the next timer | Used by the `Hub`, `Timers`, and for the time in each `Msg` |

## What you declare

A component says what it can do in tables. Tools such as the console work from what the tables make, without knowing the component.

```mermaid
flowchart LR
    events["<b>events!</b><br>what it reacts to"] --> subscription["<b>Subscription</b>"] --> hub{{Hub}}
    events --> timers["<b>Timers</b>"]
    commands["<b>commands!</b><br>what it can be told"] --> schema
    messages["<b>messages!</b><br>what it sends others"] --> schema
    telemetry["<b>telemetry!</b><br>what it shows"] --> schema["<b>Schema</b><br>name, number, and fields"]
    commands --> handle["<b>Handle</b>"]
    params["<b>params!</b><br>what can be set"] --> handle
    schema --> tools["consoles, recorders,<br>web pages, links"]
    handle --> tools
```

| Table | Declares |
|---|---|
| **`events!`** | Everything that wakes the component: messages, timers, its params, and its own sources |
| **`commands!`** | What it can be told to do, with arguments and help |
| **`messages!`** | What components send each other |
| **`telemetry!`** | The state it shows. A value can also write a log line when it changes |
| **`params!`** | Its settings, each with a default and a range or choices |
| **`nodes!`** | The program's node IDs |
| **`settings!`** | What the program must be told before it starts, such as a Wi-Fi password. Used by `main`, not by keel |

A **`Schema`** describes one type of message: its name, number, and fields. With it, anyone can read a message of a type they've never heard of.

## Messages that keel itself sends

| Message | Says |
|---|---|
| `LogPacket` | A line of the log |
| `ParamSet` | Set this param |
| `ParamChange` | This param was set |
| `ParamAsk` | Tell me which of your params were changed |
| `InstanceStarted`, `InstanceStopped` | An instance was spawned, or its `run` ended |
| `InstanceStuck`, `InstanceRecovered` | An instance has taken a second for one event, or is done with it |
