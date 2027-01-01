# Plan: one idea, one way

A search of the whole framework for things that are doubled, special, or named two ways. Rows marked *Done* are in the code, unstaged. The rest hasn't been changed.

**How to use this:** write `yes`, `no`, or a question in the last column. I then do the `yes` rows one at a time, unstaged, in the order at the bottom.

**What was searched:** the code of `keel-core`, `support`, `crates/components`, the examples, and `esp32` apart from the drivers for the radio and the screen, and the docs. Not the tests, or the web page's JavaScript. *Tested* means I ran it in a throwaway program. The others come from reading the code. "Size" is a guess at the work, not at lines saved.

## The questions I asked of every type, macro, and message

1. Does something else already do this?
2. Is it a special case of something ordinary?
3. Is the same fact stored twice?
4. Does a component do by hand what `events!` or the hub does?
5. Can you tell what it is from its name?

## A. Behaves differently from place to place

These come first, because someone using keel can run into them.

| # | What's wrong | Fix | What we lose | Size | You |
|---|---|---|---|---|---|
| A1 | `on` works for a `bool` param or setting, but a `bool` command argument only takes `true` or `false`. *Tested* | One trait that reads typed text, in place of `ParamType::parse`, `SettingType::parse`, and `FromStr` | Nothing | Medium | |
| A2 | Each macro takes different types. A number param can only be `u32`. Enums only work in params. Settings take `i32` and `f32`, which messages don't | The same trait as A1, so a type that works in one table works in all | Nothing, but the list of types has to be agreed first | Medium | |
| A3 | After a param is set, a kept `Handle` has its value as text: `Text("5")`, while its default is `Uint(5)`. So they're never equal, even when it's back at its default. *Tested.* The saver avoids this by comparing text | Read the new value with the check that `Handle` already has | Nothing | Small | Done |
| A4 | The console, web page, saver, and `follow` each keep handles their own way. The web page never hears that one stopped. The console and web page also add themselves by hand | `Instances` becomes `Handles`, with one `update(&Msg)` that everyone calls | Nothing | Small | Done |
| A5 | If a port's component stops, `Link` notices, but `Septentrio` and `Iim` go on thinking that the port is open | See B2: then all three can list `Stopped(InstanceStopped) from X.port` | Nothing | Small, after B2 | |
| A6 | The same severity shows as `WARN` in a param, but as `severity=4` in a message. *Tested* | Show the name everywhere; the schema already has it | Nothing | Small | Done |
| A7 | A message type can be declared with a number that belongs to commands. It arrives, but also logs "Not one of my commands". *Tested* | Each type has a `Group`: `Message`, `Command`, `Telemetry`, or `Keel`. Numbers in different groups can't clash, so you can use any | Nothing | Small | Done |
| A8 | Sending to a closed port: `Lora` logs a warning each time. `Serial`, `Udp`, and `SecureTcp` only count it | All only count it | A warning in the log when the radio is off | Small | Done |
| A9 | An instance can be called `restart`, though `quit` and `exit` are refused. *Tested.* `console show` also only works under the name `console`, whatever the console is called | Reserve every word that the console uses, from one list | Those names | Small | `restart` done. `console show` needs your answer: call it `log show`? |
| A10 | `enabled` acts at once for `Lora` and `Display`, but for `Recorder` only at startup | Rename the recorder's to `record_at_start`, or have it act at once | A saved `recorder.enabled` has to be set again if renamed | Small | |

## B. Two ways to do one thing

| # | What's doubled | Fix | What we lose | Size | You |
|---|---|---|---|---|---|
| B1 | `Msg` has the sender's name (`source`) and its ID (`src`) | Your idea: only the ID, with names looked up from a list. A link sends its list, so the other side's instances get a `Handle` here too, and `tlm list` and the web page show their telemetry | A receiver needs the list to show a name. Links have to send theirs, and say which program an ID is from | Large | Done |
| B2 | A `ParamChange` says who it's about in the `Msg` itself, but `InstanceStopped`, `Stuck`, and `Recovered` come from node 0 and have an `id` field | Send them from that instance's ID, and drop the field | The hub speaks for a component, which could look odd in the log. Easier after B1, because the hub doesn't know names | Small | |
| B3 | Wiring is written twice: `Serial { to: GNSS }` and `Septentrio { port: GNSS_PORT }`. If they don't match, nothing says so | Drop `to`. A port sends to everyone, and whoever wants it lists `from X.port`, as they already do | A plain `Msg from bus` would also hear raw bytes. No component lists that today | Medium | |
| B4 | `Connection` does opening, closing, and counting for `Serial` and `Udp`. `SecureTcp` and `Lora` do it again themselves | Have `SecureTcp` use it. Leave `Lora`, whose queue is really different | Maybe a more general `Connection`. If it doesn't get simpler, I stop | Medium | |
| B5 | Every component's keel part is called for every log line and telemetry update, only to ignore it. The hub already filters for events | Give it two `Subscription`s: what's sent to it, and `ParamAsk` | Nothing. Should make logging cheaper with many components; I'd measure it | Small | |
| B6 | `Display` wakes for every message and throws away all but telemetry | A `Vec<Subscription>` field, as in `Recorder` | `display show` could only pick from the types listed in `main` | Small | |
| B7 | In a `Link`, `send` is `subscribe::<PingMsg>()`, but `receive` is `PingMsg::SCHEMA` | `subscribe` in both | `.from(…)` means nothing in `receive`, so it would have to be refused | Small | |
| B8 | The console, web page, display, and `Schema::format` each match values to their field names | One method that gives each field with its value | Nothing | Small | Done |
| B9 | The console's own commands are a help table, a separate `match`, and the word lists from A9. Instances have `commands!` | Declare them with `commands!`, as the `keel-esp32` tool does | `param set` has two words, which `commands!` can't do yet. I'd sketch it first | Medium | |
| B10 | `ping-pong` and `latency` on the board have the same block for Wi-Fi, the updater, and the console link | One function that spawns all of them | `main` no longer shows every spawn, which you've said you like | Small | |
| B11 | `ping-pong` on the board measures free memory itself, waits 5 seconds, and prints it. `board` already has it as telemetry | Remove it from `main` | The number from before keel starts | Small | Done |
| B12 | Bytes are turned into hex in both `schema.rs` and `connection.rs` | Use the one in `schema.rs` | Nothing | Tiny | Done |
| B13 | A message's number is both `PingMsg::KIND` and `PingMsg::SCHEMA.kind` | Only `SCHEMA.kind` | Nothing | Tiny | Done |
| B14 | `upload.rs` proves the key, encrypts, and checks for damage itself. `SecureTcp` already does all three with `Proved` and `Sealed` | Use those two in `upload.rs` | An older board can't take an update from the new tool, so each needs USB once. It's also security code that works | Medium | |

## C. Names

| # | Now | Problem | Better | You |
|---|---|---|---|---|
| C1 | `Instances` | It's a list of `Handle` | `Handles`, part of A4. Since then, `Handles` is the list in `ctx.handles`, which replaced `Names` and `Instance(Handle)`. Each component can keep its own up to date with `update` | Done |
| C2 | `Subscription`, `Subscriptions`, `Nodes`, `NodesGetter`, `NodeParam` | `Subscriptions` also has timers and commands. `Nodes` gives subscriptions, not nodes | `Subscription` stays. `Subscriptions` → `Listed`. The rest say `Hears` | |
| C3 | `Packed`, `Packet`, `LogPacket`, and the radio's `Packet` | Four things that sound alike | `LogPacket` → `LogLine`. Core's `Packet` → `WireMsg` | |
| C4 | `wire.rs`, `proto_wire.rs`, `Wire` | A file for links, and a file for proto3 | `wire.rs` → `link_format.rs`. `proto_wire.rs` → `proto3.rs` | |
| C5 | `source` | The sender's name, and also a thread that reads: `ctx.source` | Goes away with B1 | Done |
| C6 | `decode`, `open`, `unpack`, `read`, and `pack`, `encode`, `to_bytes` | `decode` alone does three different things | `pack`/`unpack` for contents, `encode`/`decode` for bytes, `open` for a `Msg` | |
| C7 | instance, component, node, module | "Module is not running" is the only place that says module to a user | Component is the type, instance is one that runs, node is its address. No module | |
| C8 | `from bus` and `from all` | Both are the bus. Only the docs say that `from bus` means "sent to me or to everyone" | Your call: leave it, or something like `to me`. It would change every component | Done: `from bus` is gone. An event that holds a message arrives by itself |

## D. Comments that are no longer true

All done.

| Where | It says | But |
|---|---|---|
| `entry.rs`, at the top | A log line isn't addressed to anyone | It's sent to everyone |
| `hub.rs`, `HubMsg::Message` | Some messages are only to be recorded | There are none like that now |
| `schema.rs` and `messages.rs`, about `KIND` | 0 means it isn't sent on the bus | 0 is telemetry, which is sent |
| `messages.rs`, about `KIND` | Numbers from `0xFFFF_FE00` are keel's own | Nothing checks it: A7 |
| `saver.rs`, on `Saver` | A restart always brings the console back | `console.print = false` was saved, so it stayed off. **Done:** you said a console shouldn't be turned off, so `console.print` is gone, and the comment too |

## E. Unused

| What | Used by | Suggestion | You |
|---|---|---|---|
| `field_type!` | Only its own example and the README | Remove | Done |
| `ctx.start_once`, `ctx.reset` | Only tests, outside keel itself | `start_once` is gone. `ctx.timers.reset` takes an event from `events!`, and the pinger uses it | Done |

## F. Looks doubled, but I'd keep it

| What | Why |
|---|---|
| `every` and `after` in `events!`, and sequences | The IMU plays its setup as a sequence, with events that carry what to send |
| Params that aren't one message, as telemetry is | We worked this out before: more code, and we'd lose what changed |
| `Handle` and `Address` | `Handle` reaches any component from outside. `Address` gives one its own events, from its own threads |
| The updater listening by itself, not through a `Link` | It has to work even if everything else on the board is broken. What it does on that connection is B14 |
| A `Printer` in each small example | Each example can be read by itself |
| `Lora` and `Display` both start, stop, and retry | Only two, and they do different things in between |

## Order

Each step is one change, left unstaged, for you to look at before the next. After each: both workspaces compile, and I report the measured change in lines. Steps marked ⏱ also get the speed test, before and after.

1. ~~**A3, A4, C1**: `Handles`~~ Done
2. ~~**A6, A7, A8, A9, B8, B11, B12, B13, D, E**: small and separate~~ Done, except `console show` in A9
3. **A1, A2**: one way to read typed values. I show you the trait and the list of types first
4. **B5** ⏱, **B6**: no more waking or calling for nothing
5. ~~**B1, C5**: only the ID~~ Done. `Msg` has `src`, and an `origin` if it came through a link
6. **B2, A5**: stopped, stuck, and recovered come from the instance itself
7. **B3, B4, B7**: ports and links. This changes how `main` looks, so I show you `main` first
8. **C2, C3, C4, C6, C7**: names, last, so that nothing is renamed twice

**A10, B9, B10, B14,** and **C8** wait for your answer.

B1 changes what goes between programs, so both boards and the `keel-esp32` tool must then be updated together.

At the end, the full `cargo test`, if you want it. It hasn't been run since these changes began, and some tests may need updating.
