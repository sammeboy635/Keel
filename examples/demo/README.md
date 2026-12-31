# Keel demo

A whole app built with [keel](../..): a console, a web page, recordings, saved params, health checks, a Septentrio GNSS receiver, and an InvenSense IMU. The devices do nothing until you set their ports, so it runs without any hardware. For simpler components to start with, see [ping-pong](../ping-pong).

```sh
cargo run -p keel-demo
```

Useful commands inside the console:
- `recorder start|stop` — start or stop recording now; `recorder new_file` continues in a new file
- `param set recorder.enabled on|off` — whether to record from the next startup on
- `web address` — where to open the web page
- `param list`, `param get <INSTANCE.PARAM>`, `param set <INSTANCE.PARAM> <VAL>`, `param reset <INSTANCE.PARAM>`
- `gnss send <TEXT>` and `imu restart` — see [Devices](#devices)
- `saver clear` — forget saved params
- `health status` — which instances are answering
- `tlm list`; `param set console.tlm_ms <MS>` prints it regularly (0 = off)
- `console show [INSTANCE] [N]` shows recent history, including what wasn't printed
- `console mute <INSTANCE>` and `unmute` silence one instance until restart; `param set console.print off` silences everything. Both keep recording.
- `param set console.level DIAG|LO|HI|WARN|FATAL`, `param set console.messages on|off`, `param set console.wire on|off`
- `help`, `quit`

## Layout

- `src/main.rs` — which components run, and how they're wired
- `src/web.rs` — shows and controls every component from a browser; its page is `web/index.html`
- `src/septentrio.rs` — publishes position and attitude from a Septentrio GNSS receiver
- `src/iim.rs` — publishes acceleration and rotation from an IIM-46234 or IIM-46230 IMU
- `src/messages.rs` — what the components send each other
- `src/http.rs` — helper for the web page
- `tests/` — the components working together; `tests/perf.rs` measures timer lateness and message speed

The two devices are decoded by crates from [Sensors](https://github.com/sammeboy635/Sensors). Everything else needs only keel.

The console, the recorder, the saver, the health checks, and the serial ports are in [`crates/components`](../../crates/components), for any program to use.

## Console

The console is an ordinary component, in [`crates/components/console`](../../crates/components/console). It prints what the others send and runs typed lines. Without one, nothing is printed.

- `Console { keep: 1000 }` prints the log and runs lines. `Terminal { prompt: "keel", console: CONSOLE }` reads what's typed and sends it there; the end of the input counts as `quit`.
- `keep` is how many lines and messages `console show` can go back. It can be 0.
- Any component can run a line by sending the console a `ConsoleLine`: `send!(ctx, CONSOLE, ConsoleLine { number: 1, line: "recorder start".to_string() })`. The answer comes back as a `ConsoleAnswer` with the same number. If its threads type the lines, as the web page's do, a `Typist` remembers which of them waits for which answer.
- It never waits for an instance, so one that hangs can't hang it. Only the line that needs its answer waits, for up to 5 seconds.
- Only whoever typed a line gets its answer. What was done is logged for everyone, wherever it was typed: `Ran recorder stop` for commands, and the new value for params.
- `console.print` off hides the log but not answers, for a terminal with only what you type.
- Spawn it first. At shutdown, components that list something `from all` stop last, in reverse order, so it also prints the others' last lines.

## Web page

While the program runs, open <http://127.0.0.1:8080> to see every component's telemetry, commands, and params, and the log, live. New components show up by themselves.

- It does the same as typing the command or `param set` in the console, with the same checks. Param changes are saved.
- Only this computer can open it, and other websites can't use it. There's no login, so anyone using this computer can send commands: don't expose the port to a network.
- The prompt under the log does everything the terminal does, including `quit`. Tab completes, and the up arrow brings back earlier lines.
- The log has everything in one list: log lines, bus messages (hidden until you pick **Messages and up**), and what you type there with its answers. Pick `console` to see only what was typed and which commands ran, or another component for only its lines. Reloading the page clears your answers.
- These filters are separate from the console's params, such as `console.level`, which are for the terminal.
- Updates arrive up to 20 times a second, with the latest value of each field and up to 1,000 log lines and messages.
- If the port is taken, the program runs without the page and logs a warning. Change `port` in `src/main.rs`.
- Pages are built into the program, so rebuild after editing one. Add more to `PAGES` in `src/main.rs`.

## Recordings

Recording is off by default. Turn it on with `recorder start`, or with `param set recorder.enabled on` for every run from the next startup on. Each recording goes to `recordings/<start time in Unix ms>.mcap`, relative to where you start the program. Open the files in Foxglove or any MCAP tool; they include their own message definitions.

| Topic | Contents |
|---|---|
| `/<instance>/<message>` | bus messages that instance sent, such as `/imu/ImuSample` |
| `/<instance>/tlm` | its telemetry, one field per value, whenever one changes |
| `/<instance>/ParamChange` | the name and new value, each time one of its params is set |
| `/<instance>/log` | its log lines, including those the console hides |

- Data is written out every second, so a crash or power loss can lose about the last second and leaves the file without its ending. The rest is still readable.
- Files have no index or compression, and old ones are never deleted.
- With `recorder.enabled` on, the file appears about 0.25 s after startup, once the saved value has arrived. It includes everything from before that.
- A message's destination isn't recorded, only its sender.

## Saved params

Every `param set` is saved to `params.txt`, relative to where you start the program, and restored on the next start. You can edit the file while the program isn't running.

- A component starts with its defaults and gets its saved values a moment later, as ordinary param changes.
- A saved value that is no longer allowed is skipped with a warning.
- A text param holds one word, without spaces.
- `param reset` saves the default as the value. `saver clear` forgets everything saved.
- That includes the console's own params: with `console.print` off, the next start is silent too. The prompt still works, so `param set console.print on` brings it back.
- If the file can't be read, saving is off for that run, so that the file isn't replaced.

## Health

`health` warns when an instance stops, or takes longer than a second for one event. It covers components, not the hub.

## Devices

Each device's port is a component of its own, `gnss_port` and `imu_port`: a [`Serial`](../../crates/components/stream/src/serial.rs). It opens the port, opens it again after unplugging, and trades bytes with the device's component as `StreamBytes`. It also says when it opens or closes, as `StreamStatus`.

Serial ports are set up with the `stty` program, so the target needs that.

### Septentrio

Tell the `gnss_port` component where the receiver is. It's a param, so it can change at any time, and it's saved:

```
param set gnss_port.path /dev/cu.usbmodem1
```

- On macOS use the `/dev/cu.*` name. Opening `/dev/tty.*` can wait forever, and hangs the component.
- `param reset gnss_port.path` disconnects, and `gnss_port reopen` connects again.
- If the port isn't there, or is unplugged, it's tried again every second.
- `gnss_port.baud` is 115200 unless you change it. That only changes this side, not the receiver.

The `gnss` component decodes the receiver's SBF blocks and broadcasts `GnssPosition` and `GnssAttitude`, in degrees and meters. Each is only sent while the receiver has it; other missing values are NaN. Roll needs three antennas, so it's NaN with two. `GnssAttitude.quality` says whether the heading is fixed (2) or the less accurate float (1). The component's telemetry shows the kind of position fix.

If the receiver isn't set up yet, tell it what to send, with the receiver's own name for the port you're on (`USB1`, `COM1`):

```
gnss send setSBFOutput,Stream1,USB1,PVTGeodetic+AttEuler,msec100
```

To see its reply, turn on `param set gnss_port.print on`, which logs everything that arrives, in hex if it isn't text.

`gnss_port.status` says whether the port is open, or why not. `gnss.receiving` says whether blocks are arriving, and turns off after 5 to 10 seconds without one. If the port is open but nothing is received, check the baud rate and what the receiver is set to send. Each change is logged. Sending a command while the port isn't open only gives a warning.

### IMU

The `imu` component runs an IIM-46234 or IIM-46230. Tell its port where it is:

```
param set imu_port.path /dev/cu.usbserial-10
```

- It sets the IMU up by itself when the port opens, and again every second while no samples arrive, for example after a power cut. `imu restart` does it by hand. `imu.streaming` says whether they do.
- The IMU keeps sending samples after the program quits. The next start sets it up again.
- Each sample is broadcast as an `ImuSample`, in m/s² and rad/s, in the IMU's own axes. `reliable` is off when the IMU says not to trust it.
- `imu_port.baud` is 921600, for an IMU that wasn't set to something else.
- `imu.rate_div` sets the rate: 1000 divided by it, so 5 is 200 samples a second. The datasheet recommends 1, 2, 4, 5, 8, 10, 20, 40, 50, or 100.
- Telemetry shows the latest values once a second. `imu.rate_hz` is the measured rate, and `imu.missed` counts samples that didn't arrive.

## Build and test

```sh
cargo test -p keel-demo

# Performance: skipped by a plain `cargo test`, because results depend on the machine
cargo test -p keel-demo --release --test perf -- --ignored --nocapture
```
