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

Both sides list the same messages:

```rust
let radio_link = Link {
    port: LORA_PORT,
    forward: vec![
        forward::<PingMsg>().from(RADIO_PINGER),
        forward::<PongMsg>().from(PONGER),
    ],
};
system.spawn("radio_link", RADIO_LINK, radio_link);
system.spawn("lora_port", LORA_PORT, Lora { board: radio, to: RADIO_LINK });
system.spawn("radio_pinger", RADIO_PINGER, Pinger { ponger: RADIO_LINK });
```

To use the network instead, spawn a `Udp { to: RADIO_LINK }` as the port. Nothing else changes.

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
    Note over link_a: On its list? Packs it
    link_a->>port_a: StreamBytes
    port_a-->>port_b: over the air
    port_b->>link_b: StreamBytes
    Note over link_b: On its list? Unpacks it
    link_b->>ponger: PingMsg, to everyone here
    ponger->>link_b: PongMsg, to ping.src
    link_b->>port_b: StreamBytes
    port_b-->>port_a: over the air
    port_a->>link_a: StreamBytes
    link_a->>pinger: PongMsg, to everyone here
```

## What's in a packet

One `StreamBytes` is one packet, and holds one `Frame`:

| Part | What it is |
|---|---|
| `dst`, `src` | who the message was for, and who sent it, on the side that it's from |
| `kind` | which type it is: 1 for a `PingMsg` |
| `payload` | the message itself, as proto3 |

The other side looks for the kind on its own list. If it's there, the link knows how to read the message. If not, it drops the packet.

## Good to know

- **It forwards what's sent to everyone, or to the link itself,** by the nodes on its list. What one component sends to another stays on its own side.
- **What arrives comes from the link's ID.** So a component can hear the other side's with `There(Position) from Map.link`, and its own side's with `Here(Position) from Map.gnss`.
- **Nothing goes around in circles.** A link never hears what it sent itself, so it doesn't forward what just arrived.
- **`every` is for slow ports.** With `forward::<Position>().every(Duration::from_secs(1))`, at most one a second goes out: the newest.
- **Messages can get lost,** and all of them are while the port is closed or the radio is off. Neither side is told.
- **Spawn the link before its port,** or it misses that the port opened.
- **Commands can't be forwarded.** Nothing is signed, so whoever can reach the port could send them.
- **Not over `Serial` yet.** Each `StreamBytes` must be one whole packet. A serial port's can hold part of one, or several.

## The board's console, from a computer

`cargo run -p keel-esp32 -- --console 192.168.1.50` is a small keel program on your computer, linked to the board like two boards are to each other. Only the messages and the port are different:

```mermaid
flowchart LR
    subgraph computer ["Your computer"]
        terminal
        link_c["link"]
        board_port["board_port<br>SecureTcp"]
        terminal -- ConsoleLine --> link_c
        link_c -- ConsoleAnswer --> terminal
        link_c <-- StreamBytes --> board_port
    end

    subgraph board ["The board"]
        console_port["console_port<br>SecureTcp"]
        console_link
        console
        console_port <-- StreamBytes --> console_link
        console_link -- ConsoleLine --> console
        console -- ConsoleAnswer --> console_link
    end

    board_port <-- "TCP over Wi-Fi,<br>encrypted" --> console_port
```

The `Terminal` only knows the ID that it sends lines to. With `console: LINK` that's the board's console, and with `console: CONSOLE` it would be its own program's.

**Only forward `ConsoleLine` over a `SecureTcp`.** Whoever can send one can change every param and restart the program, and `Udp` and `Lora` take packets from anyone.

## In the code

| Part | File |
|---|---|
| `Link` and `forward` | [`link.rs`](../crates/components/link/src/link.rs) |
| `Frame` | [`bus.rs`](../crates/keel-core/src/bus.rs) |
| `StreamBytes` and `StreamStatus` | [`bytes.rs`](../crates/components/stream/src/bytes.rs) |
| The ports | [`lora.rs`](../esp32/lora/src/lora.rs), [`udp.rs`](../crates/components/stream/src/udp.rs), [`tcp.rs`](../crates/components/secure/src/tcp.rs) |
