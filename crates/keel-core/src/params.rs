//! Declarative parameters.
//!
//! Each component owns its plain `params!` struct, so nothing is shared. Others set one with
//! `Handle::set_param`, which sends the component a `ParamSet`.

use std::any::type_name;
use std::fmt::Debug;
use std::ops::RangeInclusive;

use super::entry::Severity;
use super::error::Rejected;
use super::schema::Value;

crate::messages! {
    /// Asks a component, or all of them, which params aren't as they started. It answers with a
    /// `ParamChange` for each, to only whoever asked.
    ///
    /// For a component that needs to know everyone's params: a `Handle` has what they started as, and each
    /// change after this arrives by itself.
    0xFFFF_FEFF ParamAsk {}

    /// Sent to everyone by a component when one of its params is set, and to whoever sent it a `ParamAsk`.
    /// To know about its own, a component lists an event with `on` instead.
    0xFFFF_FF00 ParamChange {
        1 name: String,
        2 value: String,
    }

    /// Sent to a component to set one of its params. The value was already checked.
    0xFFFF_FF01 ParamSet {
        1 name: String,
        2 value: String,
    }
}

/// A type that a param can have.
pub trait ParamType: Clone + PartialOrd + Debug + Into<Value> + 'static {
    /// Range used when a parameter doesn't declare one. `None` allows everything.
    const FULL: Option<RangeInclusive<Self>>;

    /// Reads what an operator typed; `None` if it isn't a value of this type.
    fn parse(raw: &str) -> Option<Self>;
}

impl ParamType for u32 {
    const FULL: Option<RangeInclusive<Self>> = Some(u32::MIN..=u32::MAX);

    fn parse(raw: &str) -> Option<Self> {
        raw.parse().ok()
    }
}

impl ParamType for bool {
    const FULL: Option<RangeInclusive<Self>> = Some(false..=true);

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "true" | "1" | "on" | "yes" => Some(true),
            "false" | "0" | "off" | "no" => Some(false),
            _ => None,
        }
    }
}

impl ParamType for Severity {
    const FULL: Option<RangeInclusive<Self>> = Some(Severity::DIAG..=Severity::FATAL);

    fn parse(raw: &str) -> Option<Self> {
        Severity::parse(raw)
    }
}

/// One word, or nothing, because that's what can be typed in the console.
impl ParamType for String {
    const FULL: Option<RangeInclusive<Self>> = None;

    fn parse(raw: &str) -> Option<Self> {
        (!raw.contains(char::is_whitespace)).then(|| raw.to_string())
    }
}

/// Describes a range for the operator.
pub fn range_text<T: ParamType>(range: Option<RangeInclusive<T>>) -> String {
    range.map_or("any word".to_string(), |range| format!("{range:?}"))
}

/// Reads a param's new value: `raw` checked against `range`, or `default` without one.
pub fn new_value<T: ParamType>(
    raw: Option<&str>,
    default: T,
    range: Option<RangeInclusive<T>>,
) -> Result<T, Rejected> {
    let Some(raw) = raw else { return Ok(default) };
    let Some(value) = T::parse(raw) else {
        return Err(Rejected(format!(
            "Invalid {} value: {raw}",
            type_name::<T>().rsplit("::").next().unwrap_or_default()
        )));
    };
    match range {
        Some(range) if !range.contains(&value) => {
            Err(Rejected(format!("Value out of range [{range:?}]")))
        }
        _ => Ok(value),
    }
}

/// Describes for the operator which names a param can be.
pub fn choices_text<T>(choices: &[(&str, T)]) -> String {
    let names: Vec<_> = choices.iter().map(|(name, _)| *name).collect();
    names.join(", ")
}

/// Reads the new value of a param that lists its choices: the one named `raw`, in capitals or not,
/// or `default` without a name.
pub fn new_choice<T: Clone>(
    raw: Option<&str>,
    default: T,
    choices: &[(&str, T)],
) -> Result<T, Rejected> {
    let Some(raw) = raw else { return Ok(default) };
    match choices.iter().find(|(name, _)| raw.eq_ignore_ascii_case(name)) {
        Some((_, choice)) => Ok(choice.clone()),
        None => Err(Rejected(format!("{raw} isn't one of: {}", choices_text(choices)))),
    }
}

/// The error for a param that doesn't exist.
pub fn unknown(name: &str) -> Rejected {
    Rejected(format!("Unknown parameter: {name}"))
}

/// One param as it is now.
#[derive(Debug, Clone)]
pub struct ParamInfo {
    /// Name as declared.
    pub name: &'static str,
    /// What it's set to.
    pub value: Value,
    /// What it starts as, and what a reset gives.
    pub default: Value,
    /// What it can be, such as `1..=100`.
    pub range: String,
    /// What it does.
    pub doc: &'static str,
}

/// A component's params. Implemented by `params!`.
pub trait ParamTable {
    /// Every param, in the order declared.
    fn list(&self) -> Vec<ParamInfo>;
    /// Sets `name` to `raw`, or to its default if that is `None`. `Ok(false)` if there's no
    /// such param.
    fn set(&mut self, name: &str, raw: Option<&str>) -> Result<bool, Rejected>;
}

impl ParamTable for () {
    fn list(&self) -> Vec<ParamInfo> {
        Vec::new()
    }

    fn set(&mut self, _: &str, _: Option<&str>) -> Result<bool, Rejected> {
        Ok(false)
    }
}

/// An instance's params, and what they started as, which is what a reset gives.
#[derive(Clone)]
pub(crate) struct Params<T> {
    pub now: T,
    start: T,
}

impl<T: ParamTable + Clone> Params<T> {
    /// Says what's wrong if one of them starts as something that it couldn't be set to.
    pub fn new(start: T) -> Result<Self, Rejected> {
        let mut params = Self { now: start.clone(), start };
        for param in params.start.list() {
            // The defaults in `params!` were already checked while compiling.
            if param.value != param.default {
                let set = params.now.set(param.name, Some(&param.value.to_string()));
                set.map_err(|Rejected(problem)| Rejected(format!("{}: {problem}", param.name)))?;
            }
        }
        Ok(params)
    }

    /// Sets one, or resets it if `raw` is `None`. Gives what it's like after that.
    pub fn change(&mut self, name: &str, raw: Option<&str>) -> Result<ParamInfo, Rejected> {
        self.set(name, raw)?;
        let changed = self.list().into_iter().find(|param| param.name == name);
        changed.ok_or_else(|| unknown(name))
    }
}

impl<T: ParamTable> ParamTable for Params<T> {
    fn list(&self) -> Vec<ParamInfo> {
        let started = self.start.list().into_iter().map(|param| param.value);
        let now = self.now.list().into_iter();
        now.zip(started).map(|(param, default)| ParamInfo { default, ..param }).collect()
    }

    fn set(&mut self, name: &str, raw: Option<&str>) -> Result<bool, Rejected> {
        if raw.is_none() {
            let started = self.start.list().into_iter().find(|param| param.name == name);
            if let Some(param) = started.filter(|param| param.value != param.default) {
                return self.now.set(name, Some(&param.value.to_string()));
            }
        }
        self.now.set(name, raw)
    }
}

/// Declare a component's parameters in one place, one line per parameter:
///
/// ```
/// use keel_core::prelude::*;
///
/// params! {
///     pub struct PingerParams {
///         interval_ms: u32 = 1000, 0..=60_000 => "Milliseconds between pings",
///         log_wire: bool = false => "Dump raw proto3 bytes",
///     }
/// }
/// ```
///
/// Each line is a struct field with its default, then an optional inclusive range (the
/// type's full range if omitted). Field names are part of the ground interface, as
/// `<instance>.<field>`: keep them stable. A default outside its range is a compile error.
///
/// To start one instance with other values, use [`Component::with`](crate::system::Component::with).
///
/// Each name is also a constant, such as `PingerParams::interval_ms`. `events!` uses them for `on`.
///
/// Types can be `u32`, `bool`, `Severity`, or `String`, which holds one word and has no range.
///
/// It can also be any enum with `Debug` and `Clone`, your own or a library's. Then list the variants
/// that it can be set to, instead of a range:
///
/// ```
/// use keel_core::prelude::*;
///
/// #[derive(Debug, Clone)]
/// pub enum Bandwidth {
///     Khz125,
///     Khz250,
///     Khz500,
/// }
///
/// params! {
///     pub struct RadioParams {
///         bandwidth: Bandwidth [Khz125, Khz250, Khz500] = Bandwidth::Khz125 => "How wide the signal is",
///     }
/// }
/// ```
///
/// An operator types the variant's name, in capitals or not: `param set radio.bandwidth khz250`. So
/// the names are part of the ground interface too. A default that isn't listed is a compile error.
#[macro_export]
macro_rules! params {
    (@range $ty:ty) => { <$ty as $crate::params::ParamType>::FULL };
    (@range $ty:ty, $range:expr) => { Some($range) };
    // Each of these is for a param that lists its choices, or for one that doesn't.
    (@choices $ty:ty [$( $choice:ident ),+]) => {
        &[$( (stringify!($choice), <$ty>::$choice) ),+]
    };
    (@value [$( $choice:ident ),+] $value:expr) => {
        $crate::schema::Value::Text(format!("{:?}", $value))
    };
    (@value $value:expr) => { $value.into() };
    (@allowed [$( $choice:ident ),+] $ty:ty) => {
        $crate::params::choices_text($crate::params!(@choices $ty [$( $choice ),+]))
    };
    (@allowed $ty:ty $( , $range:expr )?) => {
        $crate::params::range_text::<$ty>($crate::params!(@range $ty $(, $range)?))
    };
    (@new [$( $choice:ident ),+] $raw:ident, $default:expr, $ty:ty) => {
        $crate::params::new_choice::<$ty>(
            $raw,
            $default,
            $crate::params!(@choices $ty [$( $choice ),+]),
        )
    };
    (@new $raw:ident, $default:expr, $ty:ty $( , $range:expr )?) => {
        $crate::params::new_value::<$ty>(
            $raw,
            $default,
            $crate::params!(@range $ty $(, $range)?),
        )
    };
    ($vis:vis struct $name:ident { $(
        $field:ident : $ty:ty $( [ $( $choice:ident ),+ $(,)? ] )?
            = $default:expr $( , $range:expr )? => $doc:literal
    ),* $(,)? }) => {
        #[derive(Debug, Clone)]
        $vis struct $name {
            $( #[doc = $doc] pub $field: $ty, )*
        }

        /// Each param's name, for `on` in `events!`.
        #[allow(non_upper_case_globals, dead_code)]
        impl $name {
            $( pub const $field: &'static str = stringify!($field); )*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $( $field: $default, )* }
            }
        }

        $( $(
            const _: () = {
                let default: $ty = $default;
                let range: ::std::ops::RangeInclusive<$ty> = $range;
                // As numbers, because only those can be compared while compiling.
                let [start, default, end] = [*range.start() as u64, default as u64, *range.end() as u64];
                assert!(
                    start <= default && default <= end,
                    concat!("default of ", stringify!($field), " is outside its range"),
                );
            };
        )? )*

        $( $(
            const _: () = assert!(
                matches!($default, $( <$ty>::$choice )|+),
                concat!("default of ", stringify!($field), " isn't one of its choices"),
            );
        )? )*

        impl $crate::params::ParamTable for $name {
            fn list(&self) -> Vec<$crate::params::ParamInfo> {
                let default = Self::default();
                vec![$(
                    $crate::params::ParamInfo {
                        name: stringify!($field),
                        value: $crate::params!(@value $( [$( $choice ),+] )? self.$field.clone()),
                        default: $crate::params!(@value $( [$( $choice ),+] )? default.$field),
                        range: $crate::params!(@allowed $( [$( $choice ),+] )? $ty $(, $range)?),
                        doc: $doc,
                    },
                )*]
            }

            fn set(&mut self, name: &str, raw: Option<&str>) -> Result<bool, $crate::error::Rejected> {
                match name {
                    $(
                        stringify!($field) => {
                            self.$field = $crate::params!(
                                @new $( [$( $choice ),+] )? raw, $default, $ty $(, $range)?
                            )?;
                        }
                    )*
                    _ => return Ok(false),
                }
                Ok(true)
            }
        }
    };
}

pub use params;
