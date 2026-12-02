//! Provides functionality for combining and transforming computations.
//!
//! This module contains:
//! - `Zip`: A structure to combine two `Signal` instances into one computation
//!   that produces a tuple of their results.
//! - `TupleZip` / `SignalTuple`: Combines 2 to 14 signal references into a
//!   flat tuple signal.
//! - `FlattenMap`: A trait for flattening and mapping nested tuple structures,
//!   which simplifies working with multiple zipped computations.
//!
//! These utilities enable composition of reactive computations, making it easier
//! to work with multiple interdependent values in a reactive context.

use alloc::rc::Rc;
use core::{cell::RefCell, panic::Location};

use crate::{
    Signal, SignalIdentity,
    map::Map,
    watcher::{Context, WatcherGuard},
};

/// A structure that combines two `Signal` instances into a single computation
/// that produces a tuple of their results.
#[derive(Debug, Clone)]
pub struct Zip<A, B> {
    /// The first computation to be zipped.
    a: A,
    /// The second computation to be zipped.
    b: B,
    discriminator: usize,
}

struct ZipWatchState<L, R, W> {
    latest_left: RefCell<L>,
    latest_right: RefCell<R>,
    watcher: W,
}

impl<A, B> Zip<A, B>
where
    A: Signal,
    B: Signal,
    A::Output: Clone,
    B::Output: Clone,
{
    /// Creates a new `Zip` instance by combining two computations.
    ///
    /// # Parameters
    /// - `a`: The first computation to be zipped.
    /// - `b`: The second computation to be zipped.
    ///
    /// # Returns
    /// A new `Zip` instance containing both computations.
    /// Creates a new `Zip` that combines two signals.
    #[track_caller]
    pub fn new(a: A, b: B) -> Self {
        Self {
            a,
            b,
            discriminator: SignalIdentity::call_site_discriminator::<(A, B)>(Location::caller()),
        }
    }
}

/// This trait provides a way to apply a function to the individual elements
/// of a nested tuple structure, flattening the structure in the process.
pub trait FlattenMap<F, T, Output>: Signal {
    /// Maps a function over the flattened elements of a nested tuple.
    ///
    /// # Parameters
    /// - `self`: The computation that produces a nested tuple.
    /// - `f`: The function to apply to the flattened elements.
    ///
    /// # Returns
    /// A new computation that produces the result of applying `f` to the flattened elements.
    #[track_caller]
    fn flatten_map(
        &self,
        f: F,
    ) -> Map<Self, impl use<Self, F, T, Output> + Clone + Fn(Self::Output) -> Output, Output>;
}

macro_rules! impl_flatten_map_step {
    ($nested_ty:ty, $nested_pat:pat, [$($all_ty:ident),+], [$($all_pat:ident),+]) => {
        impl<C, F, $($all_ty,)+ Output> FlattenMap<F, ($($all_ty,)+), Output> for C
        where
            C: Signal<Output = $nested_ty> + 'static,
            F: 'static + Clone + Fn($($all_ty),+) -> Output,
            $($all_ty: 'static,)+
            Output: 'static,
        {
            #[track_caller]
            fn flatten_map(
                &self,
                f: F,
            ) -> Map<
                C,
                impl use<C, F, $($all_ty,)+ Output> + Clone + Fn($nested_ty) -> Output,
                Output,
            > {
                Map::new(self.clone(), move |$nested_pat| f($($all_pat),+))
            }
        }
    };
}

macro_rules! impl_flatten_map {
    ($nested_ty:ty, $nested_pat:pat, [$($acc_ty:ident),+], [$($acc_pat:ident),+], ($next_ty:ident, $next_pat:ident) $(, ($rest_ty:ident, $rest_pat:ident))*) => {
        impl_flatten_map_step!(
            ($nested_ty, $next_ty),
            ($nested_pat, $next_pat),
            [$($acc_ty,)+ $next_ty],
            [$($acc_pat,)+ $next_pat]
        );
        impl_flatten_map!(
            ($nested_ty, $next_ty),
            ($nested_pat, $next_pat),
            [$($acc_ty,)+ $next_ty],
            [$($acc_pat,)+ $next_pat]
            $(, ($rest_ty, $rest_pat))*
        );
    };
    ($nested_ty:ty, $nested_pat:pat, [$($acc_ty:ident),+], [$($acc_pat:ident),+]) => {};
}

impl_flatten_map_step!((T1, T2), (t1, t2), [T1, T2], [t1, t2]);
impl_flatten_map!(
    (T1, T2),
    (t1, t2),
    [T1, T2],
    [t1, t2],
    (T3, t3),
    (T4, t4),
    (T5, t5),
    (T6, t6),
    (T7, t7),
    (T8, t8),
    (T9, t9),
    (T10, t10),
    (T11, t11),
    (T12, t12),
    (T13, t13),
    (T14, t14)
);

/// Creates a new `Zip` computation that combines two separate computations.
///
/// This function is a convenience wrapper around `Zip::new`.
///
/// # Parameters
/// - `a`: The first computation to zip.
/// - `b`: The second computation to zip.
///
/// # Returns
/// A new `Zip` instance that computes both values and returns them as a tuple.
#[track_caller]
pub fn zip<A, B>(a: A, b: B) -> Zip<A, B>
where
    A: Signal,
    B: Signal,
    A::Output: Clone,
    B::Output: Clone,
{
    Zip::new(a, b)
}

/// Implementation of the `Signal` trait for `Zip`.
impl<A, B> Signal for Zip<A, B>
where
    A: Signal,
    B: Signal,
    A::Output: Clone,
    B::Output: Clone,
{
    /// The output type of the zipped computation is a tuple of the outputs of the individual computations.
    type Output = (A::Output, B::Output);
    type Guard = (A::Guard, B::Guard);

    /// Computes both values and returns them as a tuple.
    ///
    /// # Returns
    /// A tuple containing the results of computing `a` and `b`.
    fn snapshot(&self) -> Self::Output {
        let Self { a, b, .. } = self;
        (a.snapshot(), b.snapshot())
    }

    fn identity(&self) -> Option<SignalIdentity> {
        Some(
            self.a
                .identity()?
                .combine(self.b.identity()?)
                .with_discriminator(self.discriminator),
        )
    }

    /// Adds a watcher to the zipped computation.
    ///
    /// This method sets up watchers for both `a` and `b` such that when either one
    /// changes, the watcher for the `Zip` is notified with the new tuple.
    ///
    /// # Parameters
    /// - `watcher`: The watcher to notify when either computation changes.
    ///
    /// # Returns
    /// A `WatcherGuard` that, when dropped, will remove the watchers from both computations.
    fn watch(&self, watcher: impl Fn(Context<Self::Output>) + 'static) -> Self::Guard {
        let Self { a, b, .. } = self;
        let state = Rc::new(ZipWatchState {
            latest_left: RefCell::new(a.snapshot()),
            latest_right: RefCell::new(b.snapshot()),
            watcher,
        });

        let guard_a = {
            let state = Rc::clone(&state);
            self.a.watch(move |ctx: Context<A::Output>| {
                let updated_a = ctx.value().clone();
                *state.latest_left.borrow_mut() = updated_a;
                let other = state.latest_right.borrow().clone();
                (state.watcher)(ctx.map(|value| (value, other)));
            })
        };

        let guard_b = self.b.watch(move |ctx: Context<B::Output>| {
            let updated_b = ctx.value().clone();
            *state.latest_right.borrow_mut() = updated_b;
            let other = state.latest_left.borrow().clone();
            (state.watcher)(ctx.map(|value| (other, value)));
        });

        (guard_a, guard_b)
    }
}

/// Combines a tuple of [`Signal`]s into a single signal producing a flat tuple
/// of their outputs.
///
/// Created via [`SignalTuple::zip`]. Tracks dependencies and propagates watcher
/// metadata identically to binary [`Zip`].
#[derive(Debug, Clone)]
pub struct TupleZip<T> {
    signals: T,
    discriminator: usize,
}

impl<T: 'static> TupleZip<T> {
    #[track_caller]
    fn new(signals: T) -> Self {
        Self {
            signals,
            discriminator: SignalIdentity::call_site_discriminator::<T>(Location::caller()),
        }
    }
}

/// Guard returned by [`TupleZip::watch`]; drops all inner watcher guards together.
#[derive(Debug)]
#[must_use = "the watcher stops when its guard is dropped"]
pub struct TupleZipGuard<T>(#[allow(dead_code)] T);

struct TupleZipState<T, W> {
    latest: RefCell<T>,
    watcher: W,
}

/// Combines a tuple of signal references into a single [`TupleZip`] signal
/// producing a flat tuple of their outputs.
///
/// Supports tuples of 2 to 14 signal references:
///
/// ```rust
/// use nami::{Signal, SignalExt, SignalTuple, binding};
///
/// let a: nami::Binding<i32> = binding(1);
/// let b: nami::Binding<i32> = binding(2);
/// let c: nami::Binding<i32> = binding(3);
/// let d: nami::Binding<i32> = binding(4);
///
/// let sum = (&a, &b, &c, &d).zip().map(|(a, b, c, d)| a + b + c + d);
/// assert_eq!(sum.snapshot(), 10);
/// ```
pub trait SignalTuple {
    /// The flat zipped signal produced by [`Self::zip`].
    type Output: Signal;

    /// Zips all signals in this tuple into a single signal yielding a flat tuple.
    fn zip(&self) -> Self::Output;
}

macro_rules! impl_tuple_zip {
    ($(($s:ident, $g:ident, $idx:tt)),+ $(,)?) => {
        impl<$($g: WatcherGuard,)+> WatcherGuard for TupleZipGuard<($($g,)+)> {}

        impl<$($s,)+> Signal for TupleZip<($($s,)+)>
        where
            $($s: Signal, $s::Output: Clone,)+
        {
            type Output = ($($s::Output,)+);
            type Guard = TupleZipGuard<($($s::Guard,)+)>;

            fn snapshot(&self) -> Self::Output {
                ($(self.signals.$idx.snapshot(),)+)
            }

            fn identity(&self) -> Option<SignalIdentity> {
                let mut iter = [$(self.signals.$idx.identity(),)+].into_iter();
                let mut combined = iter.next()??;
                for next in iter {
                    combined = combined.combine(next?);
                }
                Some(combined.with_discriminator(self.discriminator))
            }

            fn watch(&self, watcher: impl Fn(Context<Self::Output>) + 'static) -> Self::Guard {
                let state = Rc::new(TupleZipState {
                    latest: RefCell::new(self.snapshot()),
                    watcher,
                });

                TupleZipGuard((
                    $(
                        {
                            let state = Rc::clone(&state);
                            self.signals.$idx.watch(move |ctx: Context<$s::Output>| {
                                let tuple = {
                                    let mut latest = state.latest.borrow_mut();
                                    latest.$idx = ctx.value().clone();
                                    latest.clone()
                                };
                                (state.watcher)(ctx.map(|_| tuple));
                            })
                        },
                    )+
                ))
            }
        }

        impl<$($s,)+> SignalTuple for ($(&$s,)+)
        where
            $($s: Signal, $s::Output: Clone,)+
        {
            type Output = TupleZip<($($s,)+)>;

            #[track_caller]
            fn zip(&self) -> Self::Output {
                TupleZip::new(($(self.$idx.clone(),)+))
            }
        }
    };
}

impl_tuple_zip!((S0, G0, 0), (S1, G1, 1));
impl_tuple_zip!((S0, G0, 0), (S1, G1, 1), (S2, G2, 2));
impl_tuple_zip!((S0, G0, 0), (S1, G1, 1), (S2, G2, 2), (S3, G3, 3));
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7),
    (S8, G8, 8)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7),
    (S8, G8, 8),
    (S9, G9, 9)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7),
    (S8, G8, 8),
    (S9, G9, 9),
    (S10, G10, 10)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7),
    (S8, G8, 8),
    (S9, G9, 9),
    (S10, G10, 10),
    (S11, G11, 11)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7),
    (S8, G8, 8),
    (S9, G9, 9),
    (S10, G10, 10),
    (S11, G11, 11),
    (S12, G12, 12)
);
impl_tuple_zip!(
    (S0, G0, 0),
    (S1, G1, 1),
    (S2, G2, 2),
    (S3, G3, 3),
    (S4, G4, 4),
    (S5, G5, 5),
    (S6, G6, 6),
    (S7, G7, 7),
    (S8, G8, 8),
    (S9, G9, 9),
    (S10, G10, 10),
    (S11, G11, 11),
    (S12, G12, 12),
    (S13, G13, 13)
);

#[cfg(test)]
mod tests {
    use alloc::{rc::Rc, vec::Vec};
    use core::cell::RefCell;

    use crate::{Binding, Signal, SignalExt, binding, constant};

    use super::{FlattenMap, SignalTuple};

    #[test]
    fn tuple_zip_borrowed_and_owned_signals_produce_flat_tuple() {
        let a: Binding<i32> = binding(1);
        let b: Binding<i32> = binding(2);
        let c: Binding<i32> = binding(3);
        let d: Binding<i32> = binding(4);

        let zipped = (&a, &b, &c, &d).zip();
        let sum = zipped.map(|(a, b, c, d)| a + b + c + d);
        assert_eq!(zipped.snapshot(), (1, 2, 3, 4));
        assert_eq!(sum.snapshot(), 10);

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_clone = Rc::clone(&seen);
        let _guard = zipped.with("tag").watch(move |ctx| {
            seen_clone
                .borrow_mut()
                .push((*ctx.value(), ctx.metadata().get::<&str>()));
        });

        b.set(20);
        d.set(40);

        assert_eq!(sum.snapshot(), 64);
        assert_eq!(
            *seen.borrow(),
            [((1, 20, 3, 4), "tag"), ((1, 20, 3, 40), "tag")]
        );

        let mixed = (&a, &b.map(|v| v * 2), &constant(5_i32)).zip();
        assert_eq!(mixed.snapshot(), (1, 40, 5));
    }

    #[test]
    fn tuple_zip_identity_combines_inputs() {
        let a: Binding<i32> = binding(1);
        let b: Binding<i32> = binding(2);
        let c: Binding<i32> = binding(3);

        let id1 = (&a, &b, &c).zip().identity();
        let id2 = (&a, &b, &c).zip().identity();
        let id3 = (&a, &c, &b).zip().identity();

        assert!(id1.is_some());
        assert_ne!(id1, id2);
        assert_ne!(id1, id3);
        assert_eq!((&a, &b, &constant(3_i32)).zip().identity(), None);
    }

    #[test]
    fn flatten_map_works_up_to_fourteen_elements() {
        let s1: Binding<i32> = binding(1);
        let s2: Binding<i32> = binding(2);
        let s3: Binding<i32> = binding(3);
        let s4: Binding<i32> = binding(4);
        let s5: Binding<i32> = binding(5);
        let s6: Binding<i32> = binding(6);
        let s7: Binding<i32> = binding(7);
        let s8: Binding<i32> = binding(8);
        let s9: Binding<i32> = binding(9);
        let s10: Binding<i32> = binding(10);
        let s11: Binding<i32> = binding(11);
        let s12: Binding<i32> = binding(12);
        let s13: Binding<i32> = binding(13);
        let s14: Binding<i32> = binding(14);

        let chained = s1
            .zip(&s2)
            .zip(&s3)
            .zip(&s4)
            .zip(&s5)
            .zip(&s6)
            .zip(&s7)
            .zip(&s8)
            .zip(&s9)
            .zip(&s10)
            .zip(&s11)
            .zip(&s12)
            .zip(&s13)
            .zip(&s14)
            .flatten_map(|a, b, c, d, e, f, g, h, i, j, k, l, m, n| {
                a + b + c + d + e + f + g + h + i + j + k + l + m + n
            });

        assert_eq!(chained.snapshot(), 105);

        let flat_14 = (
            &s1, &s2, &s3, &s4, &s5, &s6, &s7, &s8, &s9, &s10, &s11, &s12, &s13, &s14,
        )
            .zip()
            .map(|(a, b, c, d, e, f, g, h, i, j, k, l, m, n)| {
                a + b + c + d + e + f + g + h + i + j + k + l + m + n
            });
        assert_eq!(flat_14.snapshot(), 105);

        s14.set(100);
        assert_eq!(chained.snapshot(), 191);
        assert_eq!(flat_14.snapshot(), 191);
    }
}
