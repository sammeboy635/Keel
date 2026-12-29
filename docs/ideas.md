# Ideas

Things keel could do but doesn't. Nothing here is planned, and the names and syntax are only sketches.

## Params with a list of choices

A param could be one of your own enums, and everything that shows params would know what it can be:

```rust
choices! {
    pub enum Mode { Rover, Base, Off }
}

params! {
    pub struct ReceiverParams {
        mode: Mode = Mode::Rover => "How the receiver is used",
    }
}
```

**Now:** a param can only be a `u32`, `bool`, `Severity`, or `String`, unless you implement `ParamType` for your own type by hand. Even then the web page shows a text box, because it's never told the choices.

`Severity` does get a dropdown, but only because the [web page](../examples/demo/web/index.html) checks whether the param's default is the name of a level. A `String` param with the default `LO` would get that dropdown too.

**What it takes:**

- `ParamInfo` lists the choices, if there are any.
- `choices!` writes the `ParamType` implementation: parsing, names, and that list.
- `Severity` lists its choices in the same way, so the web page no longer has to guess.
- The web page shows a dropdown for any param with choices, and `param list` in the console shows them as the range.

**When:** once a component has a param like this. None does yet.
