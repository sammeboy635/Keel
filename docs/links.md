# How links work

A `Link` forwards messages to another computer that runs keel. Components on one side hear what those on the other side send, and don't need to know that there's a link in between.

Each side has two components for it. The `Link` knows which messages to forward. Its port, such as `Lora` or `Udp`, knows how to move bytes. This is [`esp32/ping-pong`](../esp32/ping-pong/src/main.rs) on two boards:

```mermaid
flowchart LR
    subgraph a [One board]
        pinger[radio_pinger]
        link_a["<b>radio_link</b><br>messages ⇄ packets"]
        port_a["<b>lora_port</b><br>packets ⇄ radio"]
        pinger -- PingMsg --> link_a
        link_a -- PongMsg --> pinger
        link_a <-- StreamBytes --> port_a
    end

    subgraph b [The other board]
        port_b["<b>lora_port</b><br>packets ⇄ radio"]
        link_b["<b>radio_link</b><br>messages ⇄ packets"]
        ponger
        port_b <-- StreamBytes --> link_b
        link_b -- PingMsg --> ponger
        ponger -- PongMsg --> link_b
    end

    port_a <-. "over the air" .-> port_b
```

Everything inside a board goes through its hub as usual, which is left out here. See [how sending works](sending.md).

## In `main`

What one side has in `send`, the other has in `receive`. Here either board can start the game, so both have both:

```rust
let radio_link = Link {
    port: LORA_PORT,
    send: vec![
        subscribe::<PingMsg>().from(RADIO_PINGER),
        subscribe::<PongMsg>().from(PONGER),
    ],
    receive: vec![PingMsg::SCHEMA, PongMsg::SCHEMA],
};
system.spawn("radio_link", RADIO_LINK, radio_link);
system.spawn("lora_port", LORA_PORT, Lora { board: radio, to: RADIO_LINK });
system.spawn("radio_pinger", RADIO_PINGER, Pinger { ponger: RADIO_LINK });
```

`send` is a list of subscriptions, as any component can have: see [how sending works](sending.md). `receive` says which types to take, and how to read them.

To use the network instead, spawn a `Udp { to: RADIO_LINK }` as the port. Nothing else changes.

`Serial` and `Tcp` don't keep packets whole: one can arrive in parts, or together with the next. So turn on their `packets` param, on both sides. The port then marks where each packet ends, and drops those that were damaged on the way:

```rust
system.spawn("port", PORT, Tcp { to: LINK, layers: vec![] }.with(|params| params.packets = true));
```

To send less, `Tcp` can have the `Compress` layer, on both sides: `layers: vec![Box::new(Compress::new())]`. The log and telemetry get about 3 times smaller. With `Secure` too, `Compress` comes first. The port's telemetry `compress_before` and `compress_after` says how much it helps.

## Example: a ping over the radio

The pinger was given the link's ID as its ponger. On the other board the ping comes from the link there, so that's who the ponger answers.

```mermaid
sequenceDiagram
    box One board
        participant pinger as radio_pinger
        participant link_a as radio_link
        participant port_a as lora_port
    end
    box The other board
        participant port_b as lora_port
        participant link_b as radio_link
        participant ponger
    end

    pinger->>link_a: PingMsg
    Note over link_a: In its send list? Packs it
    link_a->>port_a: StreamBytes
    port_a-->>port_b: over the air
    port_b->>link_b: StreamBytes
    Note over link_b: In its receive list? Unpacks it
    link_b->>ponger: PingMsg, to everyone here
    ponger->>link_b: PongMsg, to ping.src
    link_b->>port_b: StreamBytes
    port_b-->>port_a: over the air
    port_a->>link_a: StreamBytes
    link_a->>pinger: PongMsg, to everyone here
```

## What's in a packet

One `StreamBytes` is one packet, and holds one `Msg`, made with `message.to_bytes()`:

| Part | What it is |
|---|---|
| `group` | who declared the type: `messages!`, `commands!`, `telemetry!`, or keel itself |
| `kind` | its number in that group: 1 for a `PingMsg` |
| `payload` | the message itself, as proto3 |
| `at`, `origin` | only for the log and telemetry: when it was, and the ID of whose it is |
| `name` | only for telemetry: its type, such as `PingerTlm`, because all of it has number 0 |

The other side looks for the type in its `receive` list. If it's there, the link knows how to read the message. If not, it drops the packet.

## Good to know

- **It forwards what's sent to everyone, or to the link itself,** by the nodes in its `send` list. What one component sends to another stays on its own side.
- **What arrives comes from the link's ID.** So a component can hear the other side's with `There(Position) from Map.link`, and its own side's with `Here(Position) from Map.gnss`.
- **Nothing goes around in circles.** A link never hears what it sent itself, so it doesn't forward what just arrived.
- **Messages can get lost,** and all of them are while the port is closed or the radio is off. Neither side is told.
- **It can't send every `Msg`.** That would include its own packets to the port. List the types instead.
- **Telemetry goes by type.** With `subscribe::<PingerTlm>()` in `send` and `PingerTlm::SCHEMA` in `receive`, the other side has it too. It's sent each time it changes, which can be a lot for a radio, and the latest again when the port opens. A component there hears it with `There(Msg<PingerTlm>) from Map.link`, and the recorder keeps it. The console's `tlm list` and the web page only list their own program's instances.
- **IDs of the two sides don't get mixed up.** Both can have a node 3. A log line or telemetry from the other side has the link's ID as `src`, and `origin` is `Some(3)`. One from this program has no `origin`. Names stay in their own program, so the log shows such a line as from `node 3`.
- **The log and telemetry only go one link far.** What came from another program isn't forwarded to a third.
- **Nothing that the link's own port sends is forwarded.** Otherwise a port that logs "Can't send" would be sent that line, and log it again.
- **Spawn the link before its port,** or it misses that the port opened.
- **Commands can't be received.** Nothing is signed, so whoever can reach the port could send them.
- **Not over `Serial` yet.** Each `StreamBytes` must be one whole packet. A serial port's can hold part of one, or several.

## The board's log and console, from a computer

`cargo run -p keel-esp32 -- --console 192.168.1.50` is a small keel program on your computer, linked to the board like two boards are to each other. Only the messages and the port are different. `--log` is the same without the `terminal`:

```mermaid
flowchart LR
    subgraph computer ["Your computer"]
        terminal
        link_c["link"]
        board_port["board_port<br>Tcp with Compress<br>and Secure"]
        terminal -- ConsoleLine --> link_c
        link_c -- ConsoleAnswer --> terminal
        link_c -- LogPacket --> console_c["console"]
        link_c <-- StreamBytes --> board_port
    end

    subgraph board ["The board"]
        console_port["console_port<br>Tcp with Compress<br>and Secure"]
        console_link
        console
        console_port <-- StreamBytes --> console_link
        console_link -- ConsoleLine --> console
        console -- ConsoleAnswer --> console_link
        log["everyone's log lines"] -- LogPacket --> console_link
    end

    board_port <-- "TCP over Wi-Fi,<br>encrypted" --> console_port
```

The `Terminal` only knows the ID that it sends lines to. With `console: LINK` that's the board's console, and with `console: CONSOLE` it would be its own program's.

The log is sent like anything else: the board has `subscribe::<LogPacket>()` in `send`, and the computer has `LogPacket::SCHEMA` in `receive`. It arrives as part of that program's own log, still with when it was, and the `Console` prints it with the ID of who logged it on the board: `node 3`. Lines from before the computer connected aren't sent.

One computer at a time: while `--console` is open, a second one waits.

**Only receive `ConsoleLine` over a port with the `Secure` layer.** Whoever can send one can change every param and restart the program, and without `Secure`, a port takes packets from anyone. Only `Tcp` can have layers so far:

```rust
let console_port = Tcp { to: CONSOLE_LINK, layers: vec![Box::new(Compress::new()), Box::new(Secure::new(key))] }
    .with(|params| params.listen = 3234);
```

## In the code

| Part | File |
|---|---|
| `Link` | [`link.rs`](../crates/components/link/src/link.rs) |
| A `Msg` as bytes | [`wire.rs`](../crates/keel-core/src/wire.rs) |
| `StreamBytes` and `StreamStatus` | [`bytes.rs`](../crates/components/stream/src/bytes.rs) |
| The ports | [`lora.rs`](../esp32/lora/src/lora.rs), [`udp.rs`](../crates/components/stream/src/udp.rs), [`tcp.rs`](../crates/components/stream/src/tcp.rs) |
| Layers, and those that compress and encrypt | [`layer.rs`](../crates/components/stream/src/layer.rs), [`compress.rs`](../crates/components/stream/src/compress.rs), [`secure.rs`](../crates/components/secure/src/secure.rs) |
