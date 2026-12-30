# Ideas

Things keel could do but doesn't. Nothing here is planned, and the names and syntax are only sketches.

## A dropdown for params with choices

A param can be an enum that lists its choices:

```rust
params! {
    pub struct ReceiverParams {
        mode: Mode [Rover, Base, Off] = Mode::Rover => "How the receiver is used",
    }
}
```

**Now:** the console shows the choices and refuses anything else, but the web page shows a text box, because it only gets them as text for people to read.

`Severity` does get a dropdown, but only because the [web page](../examples/demo/web/index.html) checks whether the param's default is the name of a level. A `String` param with the default `LO` would get that dropdown too.

**What it takes:**

- `ParamInfo` lists the choices, if there are any.
- `Severity` lists its choices in the same way, so the web page no longer has to guess.
- The web page shows a dropdown for any param with choices.

**When:** once a program with the web page has a param like this. So far only the ESP32's `lora` does.
