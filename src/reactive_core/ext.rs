use crate::{
    Computed, Signal, cache::Cached, distinct::Distinct, map::Map, scan::Scan,
    signal::WithMetadata, zip::Zip,
};
use alloc::string::String;
use num_traits::{Signed, Zero};

#[cfg(feature = "timer")]
use crate::debounce::Debounce;
#[cfg(feature = "timer")]
use core::time::Duration;

type BoolZipMap<A, B> = Map<Zip<A, B>, fn((bool, bool)) -> bool, bool>;

/// Extension trait providing convenient methods for all Signal types.
///
/// This trait adds utility methods to any type implementing Signal,
/// allowing for easy chaining of operations like mapping, zipping, and caching.
/// All methods take `&self` and clone internally, as cloning is assumed cheap for reactive objects.
pub trait SignalExt: Signal {
    /// Transforms the output of this signal using the provided function.
    #[track_caller]
    fn map<F, Output>(&self, f: F) -> Map<Self, F, Output>
    where
        F: 'static + Clone + Fn(Self::Output) -> Output,
        Output: 'static,
        Self: 'static,
    {
        Map::new(self.clone(), f)
    }

    /// Folds this signal's changes through a stateful step.
    ///
    /// `f` runs once on the current value, then exactly once per change, in
    /// order, with `state` threaded through; its result is cached and shared
    /// by every reader and clone of the returned signal. `snapshot` returns
    /// the cached result and never runs `f`.
    fn scan<S, F, Output>(&self, state: S, f: F) -> Scan<Output>
    where
        S: 'static,
        F: FnMut(&mut S, Self::Output) -> Output + 'static,
        Output: Clone + 'static,
    {
        Scan::new(self, state, f)
    }

    /// Combines this signal with another signal into a tuple.
    ///
    /// To combine 2 to 14 signals into a flat tuple without nesting, call
    /// [`SignalTuple::zip`](crate::SignalTuple::zip) on a tuple of signals or
    /// signal references, e.g. `(&a, &b, &c, &d).zip().map(|(a, b, c, d)| ...)`.
    #[track_caller]
    fn zip<B>(&self, b: &B) -> Zip<Self, B>
    where
        B: Signal,
        Self::Output: Clone,
        B::Output: Clone,
    {
        Zip::new(self.clone(), b.clone())
    }

    /// Wraps this signal with caching to avoid redundant computations.
    fn cached(&self) -> Cached<Self>
    where
        Self::Output: Clone,
    {
        Cached::new(self.clone())
    }

    /// Converts this signal into a type-erased `Computed` container.
    #[track_caller]
    fn computed(&self) -> Computed<Self::Output>
    where
        Self: 'static,
    {
        Computed::new(self.clone())
    }

    /// Attaches metadata to this signal's watcher notifications.
    #[track_caller]
    fn with<T: 'static>(&self, metadata: T) -> WithMetadata<Self, T> {
        WithMetadata::new(metadata, self.clone())
    }

    // ==================== Map Variants ====================

    /// Transforms the output using `Into::into`.
    #[track_caller]
    fn map_into<U>(&self) -> Map<Self, fn(Self::Output) -> U, U>
    where
        Self: 'static,
        Self::Output: Into<U>,
        U: 'static,
    {
        self.map(Into::into)
    }

    /// Applies a side-effect function and returns the original value.
    #[track_caller]
    fn inspect<F>(
        &self,
        f: F,
    ) -> Map<
        Self,
        impl use<Self, F> + 'static + Clone + Fn(Self::Output) -> Self::Output,
        Self::Output,
    >
    where
        Self: 'static,
        Self::Output: Clone + 'static,
        F: 'static + Clone + Fn(&Self::Output),
    {
        Map::new(self.clone(), move |value| {
            f(&value);
            value
        })
    }

    /// Creates a distinct signal that only notifies on value changes.
    fn distinct(&self) -> Distinct<Self>
    where
        Self::Output: PartialEq + Clone,
    {
        Distinct::new(self.clone())
    }

    // ==================== Comparison Methods ====================

    /// Returns `true` if the value equals the given value.
    ///
    /// For inequality checks, use `signal.equal_to(value).not()`.
    #[track_caller]
    fn equal_to(
        &self,
        other: Self::Output,
    ) -> Map<Self, impl use<Self> + 'static + Clone + Fn(Self::Output) -> bool, bool>
    where
        Self: 'static,
        Self::Output: Clone + PartialEq + 'static,
    {
        Map::new(self.clone(), move |value| value == other)
    }

    /// Returns `true` if the predicate returns `true` for the value.
    #[track_caller]
    fn condition<F>(
        &self,
        predicate: F,
    ) -> Map<Self, impl use<Self, F> + 'static + Clone + Fn(Self::Output) -> bool, bool>
    where
        Self: 'static,
        F: 'static + Clone + Fn(&Self::Output) -> bool,
    {
        Map::new(self.clone(), move |value| predicate(&value))
    }

    /// Returns `true` if the value is greater than the given value.
    #[track_caller]
    fn gt(
        &self,
        other: Self::Output,
    ) -> Map<Self, impl use<Self> + 'static + Clone + Fn(Self::Output) -> bool, bool>
    where
        Self: 'static,
        Self::Output: Clone + PartialOrd + 'static,
    {
        Map::new(self.clone(), move |value| value > other)
    }

    /// Returns `true` if the value is less than the given value.
    #[track_caller]
    fn lt(
        &self,
        other: Self::Output,
    ) -> Map<Self, impl use<Self> + 'static + Clone + Fn(Self::Output) -> bool, bool>
    where
        Self: 'static,
        Self::Output: Clone + PartialOrd + 'static,
    {
        Map::new(self.clone(), move |value| value < other)
    }

    /// Returns `true` if the value is greater than or equal to the given value.
    #[track_caller]
    fn ge(
        &self,
        other: Self::Output,
    ) -> Map<Self, impl use<Self> + 'static + Clone + Fn(Self::Output) -> bool, bool>
    where
        Self: 'static,
        Self::Output: Clone + PartialOrd + 'static,
    {
        Map::new(self.clone(), move |value| value >= other)
    }

    /// Returns `true` if the value is less than or equal to the given value.
    #[track_caller]
    fn le(
        &self,
        other: Self::Output,
    ) -> Map<Self, impl use<Self> + 'static + Clone + Fn(Self::Output) -> bool, bool>
    where
        Self: 'static,
        Self::Output: Clone + PartialOrd + 'static,
    {
        Map::new(self.clone(), move |value| value <= other)
    }

    // ==================== Option Methods ====================

    /// Returns `true` if the `Option` is `Some`.
    #[allow(clippy::wrong_self_convention)]
    #[track_caller]
    fn is_some<T>(&self) -> Map<Self, fn(Option<T>) -> bool, bool>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: 'static,
    {
        self.map(|opt| opt.is_some())
    }

    /// Returns `true` if the `Option` is `None`.
    #[allow(clippy::wrong_self_convention)]
    #[track_caller]
    fn is_none<T>(&self) -> Map<Self, fn(Option<T>) -> bool, bool>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: 'static,
    {
        self.map(|opt| opt.is_none())
    }

    /// Returns the contained value or a default.
    #[track_caller]
    fn unwrap_or<T>(
        &self,
        default: T,
    ) -> Map<Self, impl use<Self, T> + 'static + Clone + Fn(Option<T>) -> T, T>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: Clone + 'static,
    {
        Map::new(self.clone(), move |opt| {
            opt.unwrap_or_else(|| default.clone())
        })
    }

    /// Returns the contained value or computes it from a closure.
    #[track_caller]
    fn unwrap_or_else<T, F>(
        &self,
        default: F,
    ) -> Map<Self, impl use<Self, T, F> + 'static + Clone + Fn(Option<T>) -> T, T>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: 'static,
        F: 'static + Clone + Fn() -> T,
    {
        Map::new(self.clone(), move |opt| opt.unwrap_or_else(&default))
    }

    /// Returns the contained value or the default value for that type.
    #[track_caller]
    fn unwrap_or_default<T>(&self) -> Map<Self, fn(Option<T>) -> T, T>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: Default + 'static,
    {
        self.map(Option::unwrap_or_default)
    }

    /// Returns `true` if the `Option` is `Some` and the value equals the given value.
    #[track_caller]
    fn some_equal_to<T>(
        &self,
        value: T,
    ) -> Map<Self, impl use<Self, T> + 'static + Clone + Fn(Option<T>) -> bool, bool>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: Clone + PartialEq + 'static,
    {
        Map::new(self.clone(), move |opt| {
            opt.as_ref().is_some_and(|v| v == &value)
        })
    }

    /// Flattens a nested `Option<Option<T>>` into `Option<T>`.
    #[allow(clippy::type_complexity)]
    #[track_caller]
    fn flatten<T>(&self) -> Map<Self, fn(Option<Option<T>>) -> Option<T>, Option<T>>
    where
        Self: Signal<Output = Option<Option<T>>> + 'static,
        T: 'static,
    {
        self.map(Option::flatten)
    }

    /// Maps an `Option<T>` to `Option<U>` using the provided function.
    #[track_caller]
    fn map_some<T, U, F>(
        &self,
        f: F,
    ) -> Map<Self, impl use<Self, T, U, F> + 'static + Clone + Fn(Option<T>) -> Option<U>, Option<U>>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: 'static,
        U: 'static,
        F: 'static + Clone + Fn(T) -> U,
    {
        Map::new(self.clone(), move |opt| opt.map(&f))
    }

    /// Returns `None` if the option is `None`, otherwise calls `f` with the wrapped value and returns the result.
    #[track_caller]
    fn and_then_some<T, U, F>(
        &self,
        f: F,
    ) -> Map<Self, impl use<Self, T, U, F> + 'static + Clone + Fn(Option<T>) -> Option<U>, Option<U>>
    where
        Self: Signal<Output = Option<T>> + 'static,
        T: 'static,
        U: 'static,
        F: 'static + Clone + Fn(T) -> Option<U>,
    {
        Map::new(self.clone(), move |opt| opt.and_then(&f))
    }

    // ==================== Bool Methods ====================

    /// Returns the logical negation of the boolean value.
    #[track_caller]
    fn not(&self) -> Map<Self, fn(bool) -> bool, bool>
    where
        Self: Signal<Output = bool> + 'static,
    {
        self.map(core::ops::Not::not)
    }

    /// Returns the logical AND of this signal with another boolean signal.
    #[track_caller]
    fn and<B>(&self, other: &B) -> BoolZipMap<Self, B>
    where
        Self: Signal<Output = bool> + 'static,
        B: Signal<Output = bool> + 'static,
    {
        Zip::new(self.clone(), other.clone()).map(|(a, b)| a && b)
    }

    /// Returns the logical OR of this signal with another boolean signal.
    #[track_caller]
    fn or<B>(&self, other: &B) -> BoolZipMap<Self, B>
    where
        Self: Signal<Output = bool> + 'static,
        B: Signal<Output = bool> + 'static,
    {
        Zip::new(self.clone(), other.clone()).map(|(a, b)| a || b)
    }

    /// Returns `Some(value)` if `true`, otherwise `None`.
    #[track_caller]
    fn then_some<T>(
        &self,
        value: T,
    ) -> Map<Self, impl use<Self, T> + 'static + Clone + Fn(bool) -> Option<T>, Option<T>>
    where
        Self: Signal<Output = bool> + 'static,
        T: Clone + 'static,
    {
        Map::new(self.clone(), move |b| b.then_some(value.clone()))
    }

    /// Returns `if_true` if `true`, otherwise `if_false`.
    #[track_caller]
    fn select<T>(
        &self,
        if_true: T,
        if_false: T,
    ) -> Map<Self, impl use<Self, T> + 'static + Clone + Fn(bool) -> T, T>
    where
        Self: Signal<Output = bool> + 'static,
        T: Clone + 'static,
    {
        Map::new(self.clone(), move |b| {
            if b { if_true.clone() } else { if_false.clone() }
        })
    }

    // ==================== Numeric Methods ====================

    /// Returns the negation of the value.
    #[track_caller]
    fn negate<T>(&self) -> Map<Self, fn(T) -> T, T>
    where
        Self: Signal<Output = T> + 'static,
        T: Signed + 'static,
    {
        self.map(core::ops::Neg::neg)
    }

    /// Returns the absolute value.
    #[track_caller]
    fn abs<T>(&self) -> Map<Self, fn(T) -> T, T>
    where
        Self: Signal<Output = T> + 'static,
        T: Signed + 'static,
    {
        self.map(|v| v.abs())
    }

    /// Returns `true` if the value is not negative (i.e., positive or zero).
    #[track_caller]
    fn sign<T>(&self) -> Map<Self, fn(T) -> bool, bool>
    where
        Self: Signal<Output = T> + 'static,
        T: Signed + 'static,
    {
        self.map(|v| !v.is_negative())
    }

    /// Returns `true` if the value is positive.
    #[allow(clippy::wrong_self_convention)]
    #[track_caller]
    fn is_positive<T>(&self) -> Map<Self, fn(T) -> bool, bool>
    where
        Self: Signal<Output = T> + 'static,
        T: Signed + 'static,
    {
        self.map(|v| v.is_positive())
    }

    /// Returns `true` if the value is negative.
    #[allow(clippy::wrong_self_convention)]
    #[track_caller]
    fn is_negative<T>(&self) -> Map<Self, fn(T) -> bool, bool>
    where
        Self: Signal<Output = T> + 'static,
        T: Signed + 'static,
    {
        self.map(|v| v.is_negative())
    }

    /// Returns `true` if the value is zero.
    #[allow(clippy::wrong_self_convention)]
    #[track_caller]
    fn is_zero<T>(&self) -> Map<Self, fn(T) -> bool, bool>
    where
        Self: Signal<Output = T> + 'static,
        T: Zero + 'static,
    {
        self.map(|v| v.is_zero())
    }

    // ==================== Result Methods ====================

    /// Returns `true` if the `Result` is `Ok`.
    #[allow(clippy::wrong_self_convention, clippy::type_complexity)]
    #[track_caller]
    fn is_ok<T, E>(&self) -> Map<Self, fn(Result<T, E>) -> bool, bool>
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
    {
        self.map(|r| r.is_ok())
    }

    /// Returns `true` if the `Result` is `Err`.
    #[allow(clippy::wrong_self_convention, clippy::type_complexity)]
    #[track_caller]
    fn is_err<T, E>(&self) -> Map<Self, fn(Result<T, E>) -> bool, bool>
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
    {
        self.map(|r| r.is_err())
    }

    /// Converts from `Result<T, E>` to `Option<T>`.
    #[allow(clippy::type_complexity)]
    #[track_caller]
    fn ok<T, E>(&self) -> Map<Self, fn(Result<T, E>) -> Option<T>, Option<T>>
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
    {
        self.map(Result::ok)
    }

    /// Converts from `Result<T, E>` to `Option<E>`.
    #[allow(clippy::type_complexity)]
    #[track_caller]
    fn err<T, E>(&self) -> Map<Self, fn(Result<T, E>) -> Option<E>, Option<E>>
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
    {
        self.map(Result::err)
    }

    /// Returns the contained `Ok` value or a default.
    #[track_caller]
    fn unwrap_or_result<T, E>(
        &self,
        default: T,
    ) -> Map<Self, impl use<Self, T, E> + 'static + Clone + Fn(Result<T, E>) -> T, T>
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: Clone + 'static,
        E: 'static,
    {
        Map::new(self.clone(), move |r| r.unwrap_or_else(|_| default.clone()))
    }

    /// Returns the contained `Ok` value or computes it from the error.
    #[track_caller]
    fn unwrap_or_else_result<T, E, F>(
        &self,
        f: F,
    ) -> Map<Self, impl use<Self, T, E, F> + 'static + Clone + Fn(Result<T, E>) -> T, T>
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
        F: 'static + Clone + Fn(E) -> T,
    {
        Map::new(self.clone(), move |r| r.unwrap_or_else(&f))
    }

    /// Maps a `Result<T, E>` to `Result<U, E>` using the provided function.
    #[allow(clippy::type_complexity)]
    #[track_caller]
    fn map_ok<T, E, U, F>(
        &self,
        f: F,
    ) -> Map<
        Self,
        impl use<Self, T, E, U, F> + 'static + Clone + Fn(Result<T, E>) -> Result<U, E>,
        Result<U, E>,
    >
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
        U: 'static,
        F: 'static + Clone + Fn(T) -> U,
    {
        Map::new(self.clone(), move |r| r.map(&f))
    }

    /// Maps a `Result<T, E>` to `Result<T, F>` using the provided function.
    #[allow(clippy::type_complexity)]
    #[track_caller]
    fn map_err<T, E, F, U>(
        &self,
        f: F,
    ) -> Map<
        Self,
        impl use<Self, T, E, F, U> + 'static + Clone + Fn(Result<T, E>) -> Result<T, U>,
        Result<T, U>,
    >
    where
        Self: Signal<Output = Result<T, E>> + 'static,
        T: 'static,
        E: 'static,
        U: 'static,
        F: 'static + Clone + Fn(E) -> U,
    {
        Map::new(self.clone(), move |r| r.map_err(&f))
    }

    // ==================== Timer Methods ====================

    #[cfg(feature = "timer")]
    /// Creates a debounced version of this signal.
    ///
    /// The debounced signal will only emit values after the specified duration
    /// has passed without receiving new values.
    fn debounce(&self, duration: Duration) -> Debounce<Self, executor_core::DefaultExecutor>
    where
        Self::Output: Clone,
    {
        Debounce::new(self.clone(), duration)
    }
    #[cfg(feature = "timer")]
    /// Creates a throttled version of this signal.
    ///
    /// The throttled signal will emit values at most once every specified duration,
    /// ignoring any additional values received during that period.
    fn throttle(
        &self,
        duration: Duration,
    ) -> crate::throttle::Throttle<Self, executor_core::DefaultExecutor>
    where
        Self::Output: Clone,
    {
        crate::throttle::Throttle::new(self.clone(), duration)
    }

    // ==================== String Methods ====================

    /// Returns `true` if the string is empty.
    ///
    /// Named `str_`, like [`SignalExt::str_len`] and
    /// [`SignalExt::str_contains`], because every type that can be a constant
    /// signal gains these methods — including `Vec<T>`, whose own `is_empty`
    /// would otherwise be shadowed by this one at the call site.
    #[track_caller]
    fn str_is_empty<T>(&self) -> Map<Self, fn(T) -> bool, bool>
    where
        Self: Signal<Output = T> + 'static,
        T: AsRef<str> + 'static,
    {
        self.map(|s| s.as_ref().is_empty())
    }

    /// Returns the length of the string in bytes.
    #[track_caller]
    fn str_len<T>(&self) -> Map<Self, fn(T) -> usize, usize>
    where
        Self: Signal<Output = T> + 'static,
        T: AsRef<str> + 'static,
    {
        self.map(|s| s.as_ref().len())
    }

    /// Returns `true` if the string contains the given pattern.
    ///
    /// Named `str_` for the reason given on [`SignalExt::str_is_empty`]: a bare
    /// `contains` here shadows `<[T]>::contains` on any `Vec<T>` in scope.
    #[track_caller]
    fn str_contains<T>(
        &self,
        pattern: &str,
    ) -> Map<Self, impl use<Self, T> + 'static + Clone + Fn(T) -> bool, bool>
    where
        Self: Signal<Output = T> + 'static,
        T: AsRef<str> + 'static,
    {
        let pattern = String::from(pattern);
        Map::new(self.clone(), move |s| s.as_ref().contains(&pattern))
    }
}

impl<C: Signal> SignalExt for C {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binding, binding};
    use alloc::rc::Rc;
    use alloc::string::ToString;
    use alloc::vec;
    use alloc::vec::Vec;

    // ==================== Map Variants ====================

    #[test]
    fn derived_signal_identity_is_stable_across_reconstruction() {
        fn mapped_signal(signal: &Binding<i32>) -> Map<Binding<i32>, fn(i32) -> i64, i64> {
            signal.map(i64::from)
        }

        fn metadata_signal(signal: &Binding<i32>) -> WithMetadata<Binding<i32>, &'static str> {
            signal.with("animation")
        }

        fn zipped_signal(
            signal: &Binding<i32>,
            other: &Binding<i32>,
        ) -> Zip<Binding<i32>, Binding<i32>> {
            signal.zip(other)
        }

        let signal: Binding<i32> = binding(42);

        let metadata_a = metadata_signal(&signal);
        let metadata_b = metadata_signal(&signal);
        assert_eq!(metadata_a.identity(), metadata_b.identity());
        assert_ne!(metadata_a.identity(), signal.identity());

        let mapped_a = mapped_signal(&signal);
        let mapped_b = mapped_signal(&signal);
        assert_eq!(mapped_a.identity(), mapped_b.identity());
        assert_ne!(mapped_a.identity(), signal.identity());

        let different_map = signal.map(|value| i64::from(value) + 1);
        assert_ne!(mapped_a.identity(), different_map.identity());

        let other: Binding<i32> = binding(7);
        let zipped_a = zipped_signal(&signal, &other);
        let zipped_b = zipped_signal(&signal, &other);
        assert_eq!(zipped_a.identity(), zipped_b.identity());
        assert_ne!(zipped_a.identity(), signal.identity());
        assert_ne!(zipped_a.identity(), other.identity());
    }

    #[test]
    fn test_map_into() {
        let signal: Binding<i32> = binding(42i32);
        let mapped: Map<_, _, i64> = signal.map_into();
        assert_eq!(mapped.snapshot(), 42i64);
    }

    #[test]
    fn test_distinct() {
        let signal: Binding<i32> = binding(42);
        let distinct = signal.distinct();
        assert_eq!(distinct.snapshot(), 42);
    }

    #[test]
    fn test_distinct_watch_notifies_only_on_change() {
        use core::cell::RefCell;

        let signal: Binding<i32> = binding(0);
        let distinct = signal.distinct();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_in_watch = seen.clone();
        let _guard = distinct.watch(move |ctx| {
            seen_in_watch.borrow_mut().push(*ctx.value());
        });

        signal.set(1);
        signal.set(1);
        signal.set(2);
        assert_eq!(*seen.borrow(), vec![1, 2]);
    }

    // ==================== Comparison Methods ====================

    #[test]
    fn test_equal_to() {
        let signal: Binding<i32> = binding(42);
        let is_42 = signal.equal_to(42);
        assert!(is_42.snapshot());

        signal.set(10);
        assert!(!is_42.snapshot());
    }

    #[test]
    fn test_not_equal_to() {
        let signal: Binding<i32> = binding(42);
        // Use equal_to().not() - direct not_equal_to has RPIT lifetime issues
        let not_42 = signal.equal_to(42).not();
        assert!(!not_42.snapshot());

        signal.set(10);
        assert!(not_42.snapshot());
    }

    #[test]
    fn test_condition() {
        let signal: Binding<i32> = binding(42);
        let is_even = signal.condition(|x| x % 2 == 0);
        assert!(is_even.snapshot());

        signal.set(43);
        assert!(!is_even.snapshot());
    }

    #[test]
    fn test_gt() {
        let signal: Binding<i32> = binding(42);
        let is_gt_40 = signal.gt(40);
        assert!(is_gt_40.snapshot());

        signal.set(40);
        assert!(!is_gt_40.snapshot());

        signal.set(30);
        assert!(!is_gt_40.snapshot());
    }

    #[test]
    fn test_lt() {
        let signal: Binding<i32> = binding(30);
        let is_lt_40 = signal.lt(40);
        assert!(is_lt_40.snapshot());

        signal.set(40);
        assert!(!is_lt_40.snapshot());

        signal.set(50);
        assert!(!is_lt_40.snapshot());
    }

    #[test]
    fn test_ge() {
        let signal: Binding<i32> = binding(42);
        let is_ge_40 = signal.ge(40);
        assert!(is_ge_40.snapshot());

        signal.set(40);
        assert!(is_ge_40.snapshot());

        signal.set(30);
        assert!(!is_ge_40.snapshot());
    }

    #[test]
    fn test_le() {
        let signal: Binding<i32> = binding(30);
        let is_le_40 = signal.le(40);
        assert!(is_le_40.snapshot());

        signal.set(40);
        assert!(is_le_40.snapshot());

        signal.set(50);
        assert!(!is_le_40.snapshot());
    }

    // ==================== Option Methods ====================

    #[test]
    fn test_is_some() {
        let signal: Binding<Option<i32>> = binding(Some(42));
        assert!(signal.is_some().snapshot());

        signal.set(None);
        assert!(!signal.is_some().snapshot());
    }

    #[test]
    fn test_is_none() {
        let signal: Binding<Option<i32>> = binding(None);
        assert!(signal.is_none().snapshot());

        signal.set(Some(42));
        assert!(!signal.is_none().snapshot());
    }

    #[test]
    fn test_unwrap_or() {
        let signal: Binding<Option<i32>> = binding(Some(42));
        let unwrapped = signal.unwrap_or(0);
        assert_eq!(unwrapped.snapshot(), 42);

        signal.set(None);
        assert_eq!(unwrapped.snapshot(), 0);
    }

    #[test]
    fn test_unwrap_or_else() {
        let signal: Binding<Option<i32>> = binding(Some(42));
        let unwrapped = signal.unwrap_or_else(|| 100);
        assert_eq!(unwrapped.snapshot(), 42);

        signal.set(None);
        assert_eq!(unwrapped.snapshot(), 100);
    }

    #[test]
    fn test_unwrap_or_default() {
        let signal: Binding<Option<i32>> = binding(Some(42));
        assert_eq!(signal.unwrap_or_default().snapshot(), 42);

        signal.set(None);
        assert_eq!(signal.unwrap_or_default().snapshot(), 0);
    }

    #[test]
    fn test_some_equal_to() {
        let signal: Binding<Option<i32>> = binding(Some(42));
        let eq_42 = signal.some_equal_to(42);
        let eq_0 = signal.some_equal_to(0);
        assert!(eq_42.snapshot());
        assert!(!eq_0.snapshot());

        signal.set(None);
        assert!(!eq_42.snapshot());
    }

    #[test]
    fn test_flatten() {
        let signal: Binding<Option<Option<i32>>> = binding(Some(Some(42)));
        assert_eq!(signal.flatten().snapshot(), Some(42));

        signal.set(Some(None));
        assert_eq!(signal.flatten().snapshot(), None);

        signal.set(None);
        assert_eq!(signal.flatten().snapshot(), None);
    }

    // ==================== Bool Methods ====================

    #[test]
    fn test_not() {
        let signal: Binding<bool> = binding(true);
        assert!(!signal.not().snapshot());

        signal.set(false);
        assert!(signal.not().snapshot());
    }

    #[test]
    fn test_and() {
        let a: Binding<bool> = binding(true);
        let b: Binding<bool> = binding(true);
        let result = a.and(&b);
        assert!(result.snapshot());

        a.set(false);
        assert!(!result.snapshot());

        a.set(true);
        b.set(false);
        assert!(!result.snapshot());

        a.set(false);
        assert!(!result.snapshot());
    }

    #[test]
    fn test_or() {
        let a: Binding<bool> = binding(false);
        let b: Binding<bool> = binding(false);
        let result = a.or(&b);
        assert!(!result.snapshot());

        a.set(true);
        assert!(result.snapshot());

        a.set(false);
        b.set(true);
        assert!(result.snapshot());

        a.set(true);
        assert!(result.snapshot());
    }

    #[test]
    fn test_then_some() {
        let signal: Binding<bool> = binding(true);
        let maybe = signal.then_some(42);
        assert_eq!(maybe.snapshot(), Some(42));

        signal.set(false);
        assert_eq!(maybe.snapshot(), None);
    }

    #[test]
    fn test_select() {
        let signal: Binding<bool> = binding(true);
        let selected = signal.select("yes", "no");
        assert_eq!(selected.snapshot(), "yes");

        signal.set(false);
        assert_eq!(selected.snapshot(), "no");
    }

    // ==================== Numeric Methods ====================

    #[test]
    fn test_negate() {
        let signal: Binding<i32> = binding(42);
        assert_eq!(signal.negate().snapshot(), -42);

        signal.set(-10);
        assert_eq!(signal.negate().snapshot(), 10);
    }

    #[test]
    fn test_abs() {
        let signal: Binding<i32> = binding(-42);
        assert_eq!(signal.abs().snapshot(), 42);

        signal.set(10);
        assert_eq!(signal.abs().snapshot(), 10);
    }

    #[test]
    fn test_sign() {
        let signal: Binding<i32> = binding(42);
        assert!(signal.sign().snapshot()); // positive

        signal.set(-10);
        assert!(!signal.sign().snapshot()); // negative

        signal.set(0);
        assert!(signal.sign().snapshot()); // zero is not negative
    }

    #[test]
    fn test_is_positive() {
        let signal: Binding<i32> = binding(42);
        assert!(signal.is_positive().snapshot());

        signal.set(-10);
        assert!(!signal.is_positive().snapshot());

        signal.set(0);
        assert!(!signal.is_positive().snapshot());
    }

    #[test]
    fn test_is_negative() {
        let signal: Binding<i32> = binding(-42);
        assert!(signal.is_negative().snapshot());

        signal.set(10);
        assert!(!signal.is_negative().snapshot());

        signal.set(0);
        assert!(!signal.is_negative().snapshot());
    }

    #[test]
    fn test_is_zero() {
        let signal: Binding<i32> = binding(0);
        assert!(signal.is_zero().snapshot());

        signal.set(42);
        assert!(!signal.is_zero().snapshot());
    }

    // ==================== Result Methods ====================

    #[test]
    fn test_is_ok() {
        let signal: Binding<Result<i32, &str>> = binding(Ok(42));
        assert!(signal.is_ok().snapshot());

        signal.set(Err("error"));
        assert!(!signal.is_ok().snapshot());
    }

    #[test]
    fn test_is_err() {
        let signal: Binding<Result<i32, &str>> = binding(Err("error"));
        assert!(signal.is_err().snapshot());

        signal.set(Ok(42));
        assert!(!signal.is_err().snapshot());
    }

    #[test]
    fn test_ok() {
        let signal: Binding<Result<i32, &str>> = binding(Ok(42));
        assert_eq!(signal.ok().snapshot(), Some(42));

        signal.set(Err("error"));
        assert_eq!(signal.ok().snapshot(), None);
    }

    #[test]
    fn test_err() {
        let signal: Binding<Result<i32, &str>> = binding(Err("error"));
        assert_eq!(signal.err().snapshot(), Some("error"));

        signal.set(Ok(42));
        assert_eq!(signal.err().snapshot(), None);
    }

    // ==================== String Methods ====================

    #[test]
    fn test_is_empty_string() {
        let signal: Binding<String> = binding(String::new());
        assert!(signal.str_is_empty().snapshot());

        signal.set("hello".to_string());
        assert!(!signal.str_is_empty().snapshot());
    }

    #[test]
    fn test_is_empty_str() {
        let signal: Binding<&str> = binding("");
        assert!(signal.str_is_empty().snapshot());

        signal.set("hello");
        assert!(!signal.str_is_empty().snapshot());
    }

    #[test]
    fn test_str_len() {
        let signal: Binding<String> = binding("hello".to_string());
        assert_eq!(signal.str_len().snapshot(), 5);

        signal.set(String::new());
        assert_eq!(signal.str_len().snapshot(), 0);
    }

    #[test]
    fn test_contains() {
        let signal: Binding<&str> = binding("hello world");
        let has_world = signal.str_contains("world");
        assert!(has_world.snapshot());

        signal.set("hello");
        assert!(!has_world.snapshot());
    }

    #[test]
    fn test_contains_str() {
        let signal: Binding<&str> = binding("hello world");
        let has_world = signal.str_contains("world");
        assert!(has_world.snapshot());

        signal.set("hello");
        assert!(!has_world.snapshot());
    }
}
