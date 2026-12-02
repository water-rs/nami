//! This module provides a framework for reactive computations that can track dependencies
//! and automatically update when their inputs change.
//!
//! The core abstractions include:
//! - `Signal` - A trait for values that can be computed and watched for changes
//! - `IntoSignal` - Conversion trait for working with signals
//! - `IntoComputed` - Conversion trait for creating computed values
//!
//! This system enables building reactive data flows where computations automatically
//! re-execute when their dependencies change, similar to reactive programming models
//! found in front-end frameworks.

use core::panic::Location;

mod computed;
pub use computed::*;

use crate::{
    Binding,
    map::{Map, map},
    watcher::Context,
};

pub use nami_core::{Signal, SignalIdentity};

/// A trait for converting a value into a computation.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be converted into a signal producing `{Output}`",
    label = "expected a `{Output}` value, `Binding<{Output}>`, `&Binding<{Output}>`, `Computed<{Output}>`, `&Computed<{Output}>`, or `Signal<Output = {Output}>`",
    note = "a plain `{Output}` value, `Binding<{Output}>`, `&Binding<{Output}>`, `Computed<{Output}>`, `&Computed<{Output}>`, or any `Signal<Output = {Output}>` satisfies this bound"
)]
pub trait IntoSignal<Output> {
    /// The specific computation type that will be produced.
    type Signal: Signal<Output = Output>;

    /// Convert this value into a computation.
    fn into_signal(self) -> Self::Signal;
}

/// A trait for converting a value directly into a `Computed<Output>`.
///
/// This is a convenience trait that builds on `IntoSignal`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be converted into `Computed<{Output}>`",
    label = "expected a `{Output}` value, `Binding<{Output}>`, `Computed<{Output}>`, or `Signal<Output = {Output}>`",
    note = "a plain `{Output}` value, `Binding<{Output}>`, `Computed<{Output}>`, or any `Signal<Output = {Output}>` satisfies this bound; if you hold a `&Binding<{Output}>`, pass `binding.clone()` instead"
)]
pub trait IntoComputed<Output>: IntoSignal<Output> + 'static {
    /// Convert this value into a `Computed<Output>`.
    fn into_computed(self) -> Computed<Output>;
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

/// Implementation of `IntoSignal` for a borrowed [`Binding`], cloning the handle into an owned signal.
impl<T, Output> IntoSignal<Output> for &Binding<T>
where
    T: 'static + Clone,
    Output: From<T> + 'static,
{
    type Signal = Map<Binding<T>, fn(T) -> Output, Output>;

    fn into_signal(self) -> Self::Signal {
        map(self.clone(), core::convert::Into::into)
    }
}

/// Implementation of `IntoSignal` for a borrowed [`Computed`], cloning the handle into an owned signal.
impl<T, Output> IntoSignal<Output> for &Computed<T>
where
    T: 'static + Clone,
    Output: From<T> + 'static,
{
    type Signal = Map<Computed<T>, fn(T) -> Output, Output>;

    fn into_signal(self) -> Self::Signal {
        map(self.clone(), core::convert::Into::into)
    }
}

/// Blanket implementation of `IntoComputed` for any type that implements `IntoSignal`.
impl<C, Output: 'static> IntoComputed<Output> for C
where
    C: IntoSignal<Output> + 'static,
    C::Signal: Clone + 'static,
{
    /// Convert this value into a `Computed<Output>`.
    fn into_computed(self) -> Computed<Output> {
        Computed::new(self.into_signal())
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

    use super::{IntoComputed, IntoSignal};

    fn accept_into_signal<Output>(input: impl IntoSignal<Output>) -> impl Signal<Output = Output> {
        input.into_signal()
    }

    fn accept_into_computed<Output: 'static>(input: impl IntoComputed<Output>) -> Computed<Output> {
        input.into_computed()
    }

    #[test]
    fn binding_ref_implements_into_signal_with_owned_static_output() {
        let source: Binding<i32> = binding(10);
        let signal = {
            let borrowed = &source;
            accept_into_signal::<i64>(borrowed)
        };

        assert_eq!(signal.snapshot(), 10i64);

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_clone = Rc::clone(&seen);
        let _guard = signal.watch(move |ctx| {
            seen_clone.borrow_mut().push(ctx.into_value());
        });

        source.set(42);
        assert_eq!(signal.snapshot(), 42i64);
        assert_eq!(*seen.borrow(), [42i64]);
    }

    #[test]
    fn computed_ref_implements_into_signal_with_owned_static_output() {
        let source: Binding<i32> = binding(3);
        let computed = source.map(|n| n * 2).computed();
        let signal = {
            let borrowed: &Computed<i32> = &computed;
            accept_into_signal::<i64>(borrowed)
        };

        assert_eq!(signal.snapshot(), 6i64);

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_clone = Rc::clone(&seen);
        let _guard = signal.watch(move |ctx| {
            seen_clone.borrow_mut().push(ctx.into_value());
        });

        source.set(7);
        assert_eq!(signal.snapshot(), 14i64);
        assert_eq!(*seen.borrow(), [14i64]);
    }

    #[test]
    fn into_computed_still_accepts_owned_values_and_signals() {
        let source: Binding<i32> = binding(5);
        let from_binding = accept_into_computed::<i64>(source.clone());
        let from_computed = accept_into_computed::<i32>(source.computed());
        let from_plain = accept_into_computed::<i64>(9i32);

        assert_eq!(from_binding.snapshot(), 5i64);
        assert_eq!(from_computed.snapshot(), 5i32);
        assert_eq!(from_plain.snapshot(), 9i64);
    }
}
