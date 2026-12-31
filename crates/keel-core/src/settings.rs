//! What a program must be told before it starts, such as the network to join.
//!
//! Unlike a param, a setting has no default, can't change while the program runs, and is never shown. So
//! it can be a secret.

use std::fmt::Display;
use std::ops::{Bound, RangeBounds};

use super::error::Rejected;
use super::params::ParamType;

/// A type that a setting can have.
pub trait SettingType: Sized {
    /// What a range limits: the number itself, or how many characters a text has.
    type Size: PartialOrd + Display;
    /// What follows a `Size` in an error, such as ` characters`.
    const UNIT: &'static str = "";

    /// `None` if it isn't a value of this type.
    fn parse(raw: &str) -> Option<Self>;
    /// Compared with the range.
    fn size(&self) -> Self::Size;
}

impl SettingType for String {
    type Size = usize;
    const UNIT: &'static str = " characters";

    fn parse(raw: &str) -> Option<Self> {
        Some(raw.to_string())
    }

    fn size(&self) -> usize {
        self.chars().count()
    }
}

/// The same words as for a param, such as `on`.
impl SettingType for bool {
    type Size = bool;

    fn parse(raw: &str) -> Option<Self> {
        ParamType::parse(raw)
    }

    fn size(&self) -> bool {
        *self
    }
}

macro_rules! number_settings {
    ($( $ty:ty ),*) => { $(
        impl SettingType for $ty {
            type Size = $ty;

            fn parse(raw: &str) -> Option<Self> {
                raw.parse().ok()
            }

            fn size(&self) -> $ty {
                *self
            }
        }
    )* };
}

number_settings!(u8, u16, u32, u64, i32, i64, f32, f64);

/// Finds one setting in `text`, or adds what's wrong with it to `problems`. Used by the code `settings!`
/// generates.
pub fn find<T: SettingType>(
    text: &str,
    field: &str,
    doc: &str,
    range: impl RangeBounds<T::Size>,
    problems: &mut Vec<String>,
) -> Option<T> {
    let name = field.to_ascii_uppercase();
    let mut lines = text.lines().filter_map(|line| line.split_once('='));
    let raw = lines.find(|(key, _)| key.trim() == name).map(|(_, value)| value.trim());

    // Never says what the value is, because it can be a secret.
    let problem = match raw.map(T::parse) {
        Some(Some(value)) if range.contains(&value.size()) => return Some(value),
        Some(Some(_)) => format!("must be {}", describe::<T>(&range)),
        Some(None) => "isn't valid".to_string(),
        None => "is missing".to_string(),
    };
    problems.push(format!("{name} {problem}: {doc}"));
    None
}

/// For example `at least 1 and at most 32 characters`.
fn describe<T: SettingType>(range: &impl RangeBounds<T::Size>) -> String {
    let start = match range.start_bound() {
        Bound::Included(size) => Some(format!("at least {size}")),
        Bound::Excluded(size) => Some(format!("more than {size}")),
        Bound::Unbounded => None,
    };
    let end = match range.end_bound() {
        Bound::Included(size) => Some(format!("at most {size}")),
        Bound::Excluded(size) => Some(format!("less than {size}")),
        Bound::Unbounded => None,
    };
    let limits: Vec<_> = start.into_iter().chain(end).collect();
    limits.join(" and ") + T::UNIT
}

/// Declare what a program must be told before it starts, one line per setting:
///
/// ```
/// use keel_core::prelude::*;
///
/// settings! {
///     pub struct Secrets {
///         wifi_name: String, 1..=32 => "The network to join",
///         wifi_password: String => "Its password, or nothing",
///         server_port: u16, 1024.. => "Where the server listens",
///     }
/// }
///
/// let text = "
///     # Lines like this one are skipped.
///     WIFI_NAME=home
///     WIFI_PASSWORD=
///     SERVER_PORT=8080
/// ";
/// let secrets = Secrets::read(text).unwrap();
/// assert_eq!(secrets.server_port, 8080);
///
/// let error = Secrets::read("WIFI_NAME=\nSERVER_PORT=80").err().unwrap();
/// assert_eq!(error.to_string(), "\
/// WIFI_NAME must be at least 1 and at most 32 characters: The network to join
/// WIFI_PASSWORD is missing: Its password, or nothing
/// SERVER_PORT must be at least 1024: Where the server listens");
/// ```
///
/// Each is a line `NAME=value` in the text, with the field's name in capitals, and must be there. After
/// the type can be a range: for the number, or for how many characters a `String` has. An error has
/// everything that's wrong, but not the values.
///
/// The text can be a file that's read when the program starts, or part of the program, with
/// `include_str!`.
#[macro_export]
macro_rules! settings {
    (@range) => { .. };
    (@range $range:expr) => { $range };
    ($vis:vis struct $name:ident { $(
        $field:ident : $ty:ty $( , $range:expr )? => $doc:literal
    ),* $(,)? }) => {
        // Without `Debug`, so that secrets aren't printed by accident.
        #[derive(Clone)]
        $vis struct $name {
            $( #[doc = $doc] pub $field: $ty, )*
        }

        impl $name {
            /// Reads lines like `NAME=value`. An error says everything that's wrong.
            pub fn read(text: &str) -> ::std::result::Result<Self, $crate::error::Rejected> {
                let mut problems = ::std::vec::Vec::new();
                $( let $field = $crate::settings::find::<$ty>(
                    text,
                    stringify!($field),
                    $doc,
                    $crate::settings!(@range $( $range )?),
                    &mut problems,
                ); )*
                match ($( $field, )*) {
                    ($( Some($field), )*) => Ok(Self { $( $field ),* }),
                    _ => Err($crate::settings::rejected(&problems)),
                }
            }
        }
    };
}

pub use settings;

/// One line for each problem. Used by the code `settings!` generates.
pub fn rejected(problems: &[String]) -> Rejected {
    Rejected(problems.join("\n"))
}
