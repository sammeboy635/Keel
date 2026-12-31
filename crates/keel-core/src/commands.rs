//! Declarative operator commands with automatic parsing and help.
//!
//! Components declare commands with `commands!`, and list them in `events!`. Each is an ordinary message:
//! `Handle::command` turns words such as `send 5` into a `PingerCmd::Send { count: 5 }` and sends that.
//!
//! A program can declare its own arguments the same way: see `read_args`.

use std::str::FromStr;

use super::error::Rejected;
use super::messages::{Contents, Packed};
use super::proto_wire::Wire;
use super::schema::{Read, Schema};

/// Commands have the kinds from this one up: this plus their code.
pub const COMMANDS: u32 = 0xFFFF_FE00;

/// Describes one argument of a command.
#[derive(Debug, Clone, Copy)]
pub struct ArgMeta {
    /// Name as declared.
    pub name: &'static str,
    /// Rust type as declared, such as `u32`.
    pub ty: &'static str,
    /// Default as written in the declaration; empty if the argument is required.
    pub default: &'static str,
}

/// Describes one command, for help and for ground software.
#[derive(Debug, Clone, Copy)]
pub struct CommandMeta {
    /// cFS-style command (function) code, unique within the component type.
    pub code: u32,
    /// Variant name as declared; see `cli_name`.
    pub variant: &'static str,
    /// Arguments, in the order they're typed.
    pub args: &'static [ArgMeta],
    /// What the command does.
    pub doc: &'static str,
    /// The message that it's sent as, with a field for each argument.
    pub schema: Schema,
    /// Makes that message from the arguments as typed.
    pub parse: fn(&[&str]) -> Result<Packed, Rejected>,
}

impl CommandMeta {
    /// For example `pinger send [count: u32 = 0]`: `<..>` is required, `[..]` optional.
    pub fn usage(&self, module: &str) -> String {
        let mut out = format!("{module} {}", self.cli_name());
        for ArgMeta { name, ty, default } in self.args {
            out += &match *default {
                "" => format!(" <{name}: {ty}>"),
                default => format!(" [{name}: {ty} = {default}]"),
            };
        }
        out
    }

    /// `Start` is typed as `start`, `ResetCounters` as `reset_counters`.
    pub fn cli_name(&self) -> String {
        let mut out = String::new();
        for c in self.variant.chars() {
            if c.is_ascii_uppercase() && !out.is_empty() {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    }
}

/// Takes the next positional argument. Used by the code `commands!` generates.
pub fn next_arg<T: FromStr>(
    args: &mut &[&str],
    name: &str,
    ty: &str,
    default: Option<T>,
) -> Result<T, Rejected> {
    let Some((raw, rest)) = args.split_first() else {
        return default.ok_or_else(|| Rejected(format!("Missing argument: {name}")));
    };
    *args = rest;
    raw.parse()
        .map_err(|_| Rejected(format!("Invalid {ty} for {name}: {raw}")))
}

/// Refuses what's left after the last argument. Used by the code `commands!` generates.
pub fn no_more(args: &[&str]) -> Result<(), Rejected> {
    match args.first() {
        None => Ok(()),
        Some(raw) => Err(Rejected(format!("Unexpected argument: {raw}"))),
    }
}

/// The message for the command with this code. Used by the code `commands!` generates.
pub fn pack(commands: &[CommandMeta], code: u32, args: &[Wire]) -> Packed {
    let command = commands.iter().find(|command| command.code == code);
    let schema = command.expect("`commands!` lists every code").schema;
    Packed { schema, payload: schema.encode(args) }
}

/// The command's code and arguments, or `None` if it isn't one of these. Used by the code `commands!`
/// generates.
pub fn unpack<'a>(commands: &[CommandMeta], packed: &'a Packed) -> Option<(u32, Read<'a>)> {
    let command = commands.iter().find(|command| command.schema == packed.schema)?;
    Some((command.code, packed.schema.read(&packed.payload).ok()?))
}

/// Reads a program's own arguments, without its name, as one of the commands in `C`:
///
/// ```
/// use keel_core::commands::read_args;
/// use keel_core::prelude::*;
///
/// commands! {
///     pub enum ToolCmd {
///         1 Copy { file: String, times: u32 = 1 } => "Copy a file",
///         2 List => "Show the files",
///     }
/// }
///
/// let args = ["--copy", "notes.txt", "--times", "3"].map(String::from);
/// let command: ToolCmd = read_args(&args).unwrap();
/// assert_eq!(command, ToolCmd::Copy { file: "notes.txt".to_string(), times: 3 });
/// ```
///
/// The first is the command. The others are its arguments, in the order declared. Each can have its name
/// before it, as `--times` here. If that's not what they are, the error lists the commands.
pub fn read_args<C: Contents>(args: &[String]) -> Result<C, Rejected> {
    let command = find_command(C::COMMANDS, args)
        .and_then(|command| (command.parse)(&values(command, &args[1..])?))
        .map_err(|error| Rejected(format!("{error}\n\n{}", list_options(C::COMMANDS))))?;
    Ok(C::unpack(&command).expect("made by one of its own commands"))
}

fn find_command<'a>(
    commands: &'a [CommandMeta],
    args: &[String],
) -> Result<&'a CommandMeta, Rejected> {
    let first = args.first().ok_or(Rejected("Missing command".to_string()))?;
    let name = first.strip_prefix("--");
    let command = commands.iter().find(|command| Some(command.cli_name().as_str()) == name);
    command.ok_or(Rejected(format!("Unknown command: {first}")))
}

/// Only the values in `args`, without the names before them.
fn values<'a>(command: &CommandMeta, args: &'a [String]) -> Result<Vec<&'a str>, Rejected> {
    let mut values = Vec::new();
    let mut words = args.iter();
    while let Some(word) = words.next() {
        let Some(name) = word.strip_prefix("--") else {
            values.push(word.as_str());
            continue;
        };
        let expected = command.args.get(values.len()).map(|arg| arg.name);
        if expected != Some(name) {
            return Err(Rejected(format!("Unexpected argument: {word}")));
        }
        let value = words.next().ok_or(Rejected(format!("{word} needs a value")))?;
        values.push(value);
    }
    Ok(values)
}

/// For example `--copy <file> [--times <times>]`, and below it what that does, for each command.
fn list_options(commands: &[CommandMeta]) -> String {
    let mut lines = Vec::new();
    for command in commands {
        let mut usage = format!("--{}", command.cli_name());
        for ArgMeta { name, default, .. } in command.args {
            usage += &match *default {
                "" => format!(" <{name}>"),
                _ => format!(" [--{name} <{name}>]"),
            };
        }
        lines.push(format!("{usage}\n    {}", command.doc));
    }
    lines.join("\n")
}

/// Declare a component's operator commands in one place, one line per command:
///
/// ```
/// use keel_core::prelude::*;
///
/// commands! {
///     pub enum PingerCmd {
///         1 Start => "Start automatic pinging",
///         3 Send { count: u32 = 0 } => "Send one ping",
///     }
/// }
/// ```
///
/// The component lists `Cmd(PingerCmd) to self` in its `events!`. Then an operator can type them, and
/// other components can send them: `send!(ctx, PINGER, PingerCmd::Send { count: 5 })`.
///
/// Arguments are positional, and are required unless they have a default. Put required arguments first.
/// They can be any `schema::Field` that's also `FromStr`, such as `u32`, `f64`, `bool` or `String`. Codes
/// are part of the ground interface: keep them stable. Duplicates and codes above 127 are compile errors.
#[macro_export]
macro_rules! commands {
    ($vis:vis enum $name:ident { $(
        $code:literal $variant:ident
        $( { $( $arg:ident : $ty:ty $( = $default:expr )? ),* $(,)? } )? => $doc:literal
    ),* $(,)? }) => {
        const _: () = {
            $( assert!($code < 128, "cFS command codes are 7-bit (0..=127)"); )*
            $crate::schema::check_unique(&[$( $code ),*]);
        };

        #[derive(Debug, Clone, PartialEq)]
        $vis enum $name {
            $( #[doc = $doc] $variant $( { $( $arg: $ty ),* } )?, )*
        }

        impl $crate::messages::Contents for $name {
            const KIND: ::std::option::Option<u32> = Some($crate::commands::COMMANDS);
            const COMMANDS: &'static [$crate::commands::CommandMeta] = &[$(
                $crate::commands::CommandMeta {
                    code: $code,
                    variant: stringify!($variant),
                    args: &[$( $(
                        $crate::commands::ArgMeta {
                            name: stringify!($arg),
                            ty: stringify!($ty),
                            default: concat!($( stringify!($default) )?),
                        },
                    )* )?],
                    doc: $doc,
                    schema: $crate::schema::Schema {
                        kind: $crate::commands::COMMANDS + $code,
                        name: concat!(stringify!($name), "_", stringify!($variant)),
                        fields: &$crate::schema::number([$( $(
                            $crate::schema::FieldDef {
                                number: 0,
                                name: stringify!($arg),
                                ty: <$ty as $crate::schema::Field>::TYPE,
                                doc: "",
                                log: None,
                            },
                        )* )?]),
                    },
                    parse: |args| {
                        #[allow(unused_mut)]
                        let mut args = args;
                        let command = Self::$variant $( { $(
                            $arg: $crate::commands::next_arg::<$ty>(
                                &mut args,
                                stringify!($arg),
                                stringify!($ty),
                                None $( .or(Some($default)) )?,
                            )?,
                        )* } )?;
                        $crate::commands::no_more(args)?;
                        Ok($crate::messages::Contents::pack(&command))
                    },
                },
            )*];

            fn pack(&self) -> $crate::messages::Packed {
                match self {
                    $(
                        Self::$variant $( { $( $arg ),* } )? => $crate::commands::pack(
                            Self::COMMANDS,
                            $code,
                            &[$( $( $crate::schema::Field::to_wire($arg) ),* )?],
                        ),
                    )*
                }
            }

            #[allow(unused_mut, unused_variables)]
            fn unpack(packed: &$crate::messages::Packed) -> ::std::option::Option<Self> {
                let (code, mut args) = $crate::commands::unpack(Self::COMMANDS, packed)?;
                match code {
                    $( $code => Some(Self::$variant $( { $( $arg: args.next().ok()? ),* } )?), )*
                    _ => None,
                }
            }
        }
    };
}

pub use commands;
