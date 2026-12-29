//! Declarative operator commands with automatic parsing and help.
//!
//! Components declare commands with `commands!`; `Handle::command` turns words such as
//! `send 5` into a typed `PingerCmd::Send { count: 5 }` on that instance's channel.

use std::convert::Infallible;
use std::str::FromStr;

use super::error::Rejected;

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

/// A component type's typed commands. Implemented by `commands!`.
pub trait CommandTable: Sized + 'static {
    /// Every command, in the order declared.
    const CATALOG: &'static [CommandMeta];

    /// Builds the command declared as `variant` from its positional arguments.
    fn parse(variant: &str, args: &[&str]) -> Result<Self, Rejected>;
}

/// For components without commands.
impl CommandTable for Infallible {
    const CATALOG: &'static [CommandMeta] = &[];

    fn parse(variant: &str, _: &[&str]) -> Result<Self, Rejected> {
        Err(Rejected(format!("Unknown command: {variant}")))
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
/// Arguments are positional, take any `FromStr` type, and are required unless they
/// have a default. Put required arguments first. Codes are part of the ground
/// interface: keep them stable. Duplicates and codes above 127 are compile errors.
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

        impl $crate::commands::CommandTable for $name {
            const CATALOG: &'static [$crate::commands::CommandMeta] = &[$(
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
                },
            )*];

            #[allow(unused_mut)]
            fn parse(variant: &str, mut args: &[&str]) -> Result<Self, $crate::error::Rejected> {
                let cmd = match variant {
                    $(
                        stringify!($variant) => Self::$variant $( { $(
                            $arg: $crate::commands::next_arg::<$ty>(
                                &mut args,
                                stringify!($arg),
                                stringify!($ty),
                                None $( .or(Some($default)) )?,
                            )?,
                        )* } )?,
                    )*
                    _ => unreachable!("dispatch only passes variants from CATALOG"),
                };
                match args.first() {
                    None => Ok(cmd),
                    Some(raw) => Err($crate::error::Rejected(format!("Unexpected argument: {raw}"))),
                }
            }
        }
    };
}

pub use commands;
