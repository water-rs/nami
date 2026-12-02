//! This module provides a framework for reactive computations that can track dependencies
//! and automatically update when their inputs change.
//!
//! The core abstractions include:
//! - `Signal` - A trait for values that can be computed and watched for changes
//! - `IntoSignal` - Conversion trait for working with signals and creating computed values
//!
//! This system enables building reactive data flows where computations automatically
//! re-execute when their dependencies change, similar to reactive programming models
//! found in front-end frameworks.

use core::panic::Location;

mod computed;
pub use computed::*;

use crate::{
    map::{Map, map},
    watcher::Context,
};

pub use nami_core::{Signal, SignalIdentity};

/// A trait for converting a value into a computation.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be converted into a signal producing `{Output}`",
    label = "expected a `{Output}` value, `Binding<{Output}>`, `Computed<{Output}>`, or `Signal<Output = {Output}>`",
    note = "a plain `{Output}` value, `Binding<{Output}>`, `Computed<{Output}>`, or any `Signal<Output = {Output}>` satisfies this bound; if you hold a `&Binding<{Output}>`, pass `binding.clone()` instead"
)]
pub trait IntoSignal<Output: 'static>: Sized + 'static {
    /// The specific computation type that will be produced.
    type Signal: Signal<Output = Output>;

    /// Convert this value into a computation.
    fn into_signal(self) -> Self::Signal;

    /// Convert this value into a [`Computed<Output>`].
    fn into_computed(self) -> Computed<Output> {
        Computed::new(self.into_signal())
    }
}

/// Blanket implementation of `IntoSignal` for any type that implements `Signal`.
///
/// This allows for automatic conversion between compatible computation types.
impl<C, Output> IntoSignal<Output> for C
where
    C: Signal,
    C::Output: 'static + Clone,
    Output: From<C::Output> + 'static,
{
    type Signal = Map<C, fn(C::Output) -> Output, Output>;

    /// Convert this computation into one that produces the desired output type.
    fn into_signal(self) -> Self::Signal {
        map(self, core::convert::Into::into)
    }
}

/// A wrapper for a computation that attaches additional metadata.
///
/// This can be used to carry extra information alongside a computation.
#[derive(Debug, Clone)]
pub struct WithMetadata<C, T> {
    /// The metadata to be associated with the computation.
    metadata: T,

    /// The underlying computation.
    signal: C,
    discriminator: usize,
}

impl<C, T: 'static> WithMetadata<C, T> {
    /// Create a new computation with associated metadata.
    #[track_caller]
    pub fn new(metadata: T, signal: C) -> Self {
        Self {
            metadata,
            signal,
            discriminator: SignalIdentity::call_site_discriminator::<T>(Location::caller()),
        }
    }
}

/// Implementation of `signal` for `WithMetadata`.
///
/// This delegates the computation to the wrapped value but enriches
/// the watcher notifications with the metadata.
impl<C: Signal, T: Clone + 'static> Signal for WithMetadata<C, T> {
    type Output = C::Output;
    type Guard = C::Guard;

    /// Execute the underlying computation.
    fn snapshot(&self) -> Self::Output {
        self.signal.snapshot()
    }

    fn with_ref<R>(&self, f: impl FnOnce(&Self::Output) -> R) -> R {
        self.signal.with_ref(f)
    }

    fn identity(&self) -> Option<SignalIdentity> {
        self.signal
            .identity()
            .map(|identity| identity.with_discriminator(self.discriminator))
    }

    /// Register a watcher, enriching notifications with the metadata.
    fn watch(&self, watcher: impl Fn(Context<Self::Output>) + 'static) -> Self::Guard {
        let with = self.metadata.clone();
        self.signal
            .watch(move |context: Context<<C as Signal>::Output>| {
                watcher(context.with(with.clone()));
            })
    }
}

impl_signal_wrapper_ops!(WithMetadata<C, T>, [C, T], C);

#[cfg(test)]
mod tests {
    use alloc::{rc::Rc, vec::Vec};
    use core::cell::RefCell;

    use crate::{Binding, Computed, Signal, SignalExt, binding};

    use super::IntoSignal;

    #[test]
    fn into_signal_provides_into_computed_and_static_bound() {
        fn build_static_closure<Output: 'static>(
            input: impl IntoSignal<Output> + Clone,
        ) -> impl FnOnce() -> Computed<Output> + 'static {
            move || input.into_computed()
        }

        let source: Binding<i32> = binding(7);
        let computed = source.map(|n| n * 3).computed();

        let from_binding: Computed<i32> = source.clone().into_computed();
        let from_computed: Computed<i32> = computed.into_computed();
        let from_plain: Computed<i64> = 11i32.into_computed();
        let from_closure = build_static_closure::<i64>(source.clone())();

        assert_eq!(from_binding.snapshot(), 7);
        assert_eq!(from_computed.snapshot(), 21);
        assert_eq!(from_plain.snapshot(), 11i64);
        assert_eq!(from_closure.snapshot(), 7i64);

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_clone = Rc::clone(&seen);
        let _guard = from_closure.watch(move |ctx| {
            seen_clone.borrow_mut().push(ctx.into_value());
        });

        source.set(9);
        assert_eq!(from_closure.snapshot(), 9i64);
        assert_eq!(*seen.borrow(), [9i64]);
    }
}
