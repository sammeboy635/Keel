//! When things happen: the words after an event's name in `events!`, and the times in `timetable!`.

use std::any::{Any, TypeId};
use std::time::Duration;

/// When an event listed with `every`, `after`, or `on` arrives.
pub enum When {
    /// Over and over.
    Every(Period),
    /// Once, this long after the component starts.
    After(Duration),
    /// When one of these params of this type is set.
    On(TypeId, &'static [&'static str]),
}

/// How often an event listed with `every` arrives: a `Duration`, or a closure that works it out
/// from the component's params, or from the component itself.
pub struct Period(Box<dyn Fn(&dyn Any) -> Option<Duration> + Send>);

impl Period {
    /// From whatever follows `every`.
    pub fn new<Kind>(period: impl IntoPeriod<Kind>) -> Self {
        period.into_period()
    }

    /// The period, given the params or the component; `None` for whichever it isn't in.
    pub fn get(&self, holder: &dyn Any) -> Option<Duration> {
        (self.0)(holder)
    }
}

/// What can follow `every`. `Kind` only keeps the two implementations apart.
pub trait IntoPeriod<Kind> {
    /// Makes the `Period`.
    fn into_period(self) -> Period;
}

impl IntoPeriod<()> for Duration {
    fn into_period(self) -> Period {
        Period(Box::new(move |_| Some(self)))
    }
}

impl<P: 'static, F: Fn(&P) -> Duration + Send + 'static> IntoPeriod<(P,)> for F {
    fn into_period(self) -> Period {
        Period(Box::new(move |params| params.downcast_ref().map(&self)))
    }
}

/// Makes a `When` from the words after an event's name in `events!`, which documents them. With
/// `@time`, makes just the time, such as `500 ms`.
#[doc(hidden)]
#[macro_export]
macro_rules! when {
    (every $( $time:tt )+) => {
        $crate::when::When::Every($crate::when::Period::new($crate::when!(@time $( $time )+)))
    };
    (after $( $time:tt )+) => {
        $crate::when::When::After($crate::when!(@time $( $time )+))
    };
    (on $params:ident . $param:ident) => {
        $crate::when!(on $params . { $param })
    };
    (on $params:ident . { $( $param:ident ),+ $(,)? }) => {
        $crate::when::When::On(::std::any::TypeId::of::<$params>(), &[$( $params::$param ),+])
    };
    (@time $time:literal ms) => { ::std::time::Duration::from_millis($time) };
    (@time $time:literal s) => { ::std::time::Duration::from_secs($time) };
    (@time $params:ident . $param:ident ms) => {
        |params: &$params| ::std::time::Duration::from_millis(params.$param.into())
    };
    (@time $params:ident . $param:ident s) => {
        |params: &$params| ::std::time::Duration::from_secs(params.$param.into())
    };
    (@time $component:ident . $field:ident) => { |component: &$component| component.$field };
    // Without the parentheses, or the compiler says to remove them.
    (@time ( $( $time:tt )+ )) => { $( $time )+ };
    (@time $time:expr) => { $time };
}
