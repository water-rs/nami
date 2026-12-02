//! Type-erased heap storage shared by [`Binding`](crate::Binding) and
//! [`Computed`](crate::Computed).
//!
//! Each erased wrapper is a single [`NonNull`] pointing to either a boxed
//! [`Node`] (a vtable-pointer header followed by the erased value) or an
//! `Rc<ContainerNode<T>>` (whose first field is the same header). Every
//! operation, cloning and dropping included, dispatches through the vtable.
//!
//! The vtable type is a parameter of the erased pointer. A
//! [`Computed`](crate::Computed) is driven by a [`SignalVtable`]; a
//! [`Binding`](crate::Binding) by a [`BindingVtable`], whose `signal` entry is
//! always first. A `BindingVtable` starts with its `SignalVtable`, so a
//! binding becomes a computed by reading the same header as its prefix,
//! without touching the block.
//!
//! `&mut` access never escapes the erased interface: every vtable operation
//! takes a shared pointer, and only shared borrows of the erased value are
//! produced, so no `&mut` can alias one.

use alloc::{boxed::Box, rc::Rc};
#[cfg(debug_assertions)]
use core::cell::Cell;
use core::{
    any::Any, cell::RefCell, fmt::Debug, marker::PhantomData, mem::MaybeUninit, ptr::NonNull,
};

use nami_core::observe::Origin;

use crate::{
    CustomBinding, Signal, SignalIdentity,
    watcher::{BoxWatcherGuard, Context, Metadata, Watcher, WatcherRegistry},
};

/// The first word of either erased layout: the address of the block's
/// vtable, whose type the owning [`Erased`] knows.
type Header = *const ();

/// A pointer to an erased block: it addresses the block's [`Header`].
type Block = *const Header;

/// The callback an erased `with` runs exactly once.
type Lend<'a, T> = &'a mut (dyn FnMut(&T) + 'a);

/// The callback an erased in-place mutation runs exactly once.
pub type Mutate<'a, T> = &'a mut (dyn FnMut(&mut T) + 'a);

/// A watcher that borrows `&T` instead of taking an owned clone.
pub type RefWatcher<T> = Rc<dyn Fn(&T, Metadata) + 'static>;

/// Identifies a field path inside a binding's value.
///
/// Depth 0 (`&[]`) represents the whole value. Up to four nesting levels live
/// inline so single-field and shallow nested projections do not allocate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldPath {
    Inline { len: u8, fields: [usize; 4] },
    Heap(Box<[usize]>),
}

impl FieldPath {
    /// The empty path addressing the whole value.
    pub(crate) const ROOT: Self = Self::Inline {
        len: 0,
        fields: [0; 4],
    };

    /// A path addressing one direct field.
    pub(crate) const fn single(field: usize) -> Self {
        Self::Inline {
            len: 1,
            fields: [field, 0, 0, 0],
        }
    }

    /// Returns the field indices from outermost to innermost.
    pub(crate) fn as_slice(&self) -> &[usize] {
        match self {
            Self::Inline { len, fields } => &fields[..usize::from(*len)],
            Self::Heap(fields) => fields,
        }
    }

    /// Returns `true` when this path addresses the whole value.
    pub(crate) fn is_root(&self) -> bool {
        self.as_slice().is_empty()
    }

    /// Prepends an outer field index onto this path.
    pub(crate) fn prepend(&self, field: usize) -> Self {
        match self {
            Self::Inline { len, fields } if usize::from(*len) < 4 => {
                let n = usize::from(*len);
                let mut next = [0; 4];
                next[0] = field;
                next[1..=n].copy_from_slice(&fields[..n]);
                Self::Inline {
                    len: *len + 1,
                    fields: next,
                }
            }
            _ => {
                let tail = self.as_slice();
                let mut next = alloc::vec::Vec::with_capacity(tail.len() + 1);
                next.push(field);
                next.extend_from_slice(tail);
                Self::Heap(next.into_boxed_slice())
            }
        }
    }

    /// Returns `true` when `self` and `other` overlap: either is a prefix of
    /// the other (so writing one affects watching the other).
    pub(crate) fn overlaps(&self, other: &[usize]) -> bool {
        let a = self.as_slice();
        a.starts_with(other) || other.starts_with(a)
    }
}

/// Which field paths of a container were modified by a write or batch.
#[derive(Clone, Debug)]
pub enum ChangedFields {
    /// Whole value changed (or untagged write).
    All,
    /// A single field path changed.
    Path(FieldPath),
    /// Multiple disjoint field paths changed inside a batch.
    #[cfg(feature = "batch")]
    Many(alloc::vec::Vec<FieldPath>),
}

impl ChangedFields {
    pub fn from_path(path: FieldPath) -> Self {
        if path.is_root() {
            Self::All
        } else {
            Self::Path(path)
        }
    }

    pub fn overlaps(&self, watched: &[usize]) -> bool {
        match self {
            Self::All => true,
            Self::Path(path) => path.overlaps(watched),
            #[cfg(feature = "batch")]
            Self::Many(paths) => paths.iter().any(|path| path.overlaps(watched)),
        }
    }

    #[cfg(feature = "batch")]
    pub fn merge(&mut self, incoming: FieldPath) {
        if matches!(self, Self::All) {
            return;
        }
        if incoming.is_root() {
            *self = Self::All;
            return;
        }
        match self {
            Self::All => {}
            Self::Path(existing) => {
                if existing.as_slice().starts_with(incoming.as_slice()) {
                    *existing = incoming;
                } else if !incoming.as_slice().starts_with(existing.as_slice()) {
                    let prev = core::mem::replace(existing, FieldPath::ROOT);
                    *self = Self::Many(alloc::vec![prev, incoming]);
                }
            }
            Self::Many(paths) => {
                if paths
                    .iter()
                    .any(|p| incoming.as_slice().starts_with(p.as_slice()))
                {
                    return;
                }
                paths.retain(|p| !p.as_slice().starts_with(incoming.as_slice()));
                paths.push(incoming);
            }
        }
    }
}

/// Internal extension of [`CustomBinding`] for field-aware lenses that forward
/// in-place tagged mutations and borrowed per-field watchers without cloning
/// sibling fields.
pub trait FieldBinding: CustomBinding + Clone + 'static {
    fn with_mut_field(&self, path: FieldPath, f: Mutate<'_, Self::Output>);
    fn watch_ref_field(
        &self,
        path: FieldPath,
        watcher: RefWatcher<Self::Output>,
    ) -> BoxWatcherGuard;
}

/// A function table that drives an erased block.
pub trait Vtable<T> {
    /// The read-only operations every erased block supports.
    fn signal(&self) -> &SignalVtable<T>;
}

/// The operations of any erased signal: reads, watching, and the ownership
/// operations of its block.
pub struct SignalVtable<T> {
    /// [`Signal::snapshot`].
    snapshot: unsafe fn(Block) -> T,
    /// [`Signal::with_ref`] through a callback the signal runs exactly once.
    with: unsafe fn(Block, Lend<'_, T>),
    /// [`Signal::watch`] taking a shared watcher.
    watch: unsafe fn(Block, Watcher<T>) -> BoxWatcherGuard,
    /// [`Signal::identity`].
    identity: unsafe fn(Block) -> Option<SignalIdentity>,
    /// Clones the block, returning an owned block headed by the same vtable.
    clone: unsafe fn(Block) -> NonNull<Header>,
    /// Releases the block's ownership: drops the value and frees the node,
    /// or releases one strong count of the container.
    drop: unsafe fn(Block),
}

impl<T> Vtable<T> for SignalVtable<T> {
    fn signal(&self) -> &Self {
        self
    }
}

/// The operations of an erased binding: a [`SignalVtable`] prefix, then
/// [`CustomBinding::set`] and the field-aware mutation/watch hooks.
///
/// `#[repr(C)]` places `signal` at offset zero, so a pointer to a
/// `BindingVtable<T>` is also a valid pointer to a `SignalVtable<T>`.
#[repr(C)]
pub struct BindingVtable<T> {
    /// The read-only prefix.
    signal: SignalVtable<T>,
    /// [`CustomBinding::set`].
    set: unsafe fn(Block, T),
    /// In-place (or snapshot-and-set fallback) mutation tagged with `FieldPath`.
    with_mut_field: unsafe fn(Block, FieldPath, Mutate<'_, T>),
    /// Borrowed-value watcher filtered to changes overlapping `FieldPath`.
    watch_ref_field: unsafe fn(Block, FieldPath, RefWatcher<T>) -> BoxWatcherGuard,
}

impl<T> Vtable<T> for BindingVtable<T> {
    fn signal(&self) -> &SignalVtable<T> {
        &self.signal
    }
}

/// The erased storage behind [`Binding`](crate::Binding) and
/// [`Computed`](crate::Computed): one pointer to a block driven by a `V`.
///
/// `!Send` and `!Sync` follow from `NonNull`, matching the boxed trait
/// objects this replaces.
pub struct Erased<T, V: Vtable<T>> {
    /// A [`Node`] header pointer or the value pointer of an
    /// `Rc<ContainerNode<T>>`. Either way the block's header addresses a `V`,
    /// or a `#[repr(C)]` vtable whose first field is a `V`.
    ptr: NonNull<Header>,
    /// Ownership, auto-trait and variance marker; see [`Marker`].
    _marker: Marker<T, V>,
}

/// The marker of an [`Erased`]: `Box<T>` claims ownership of `T` for
/// drop-check — a container node stores `T` values behind its `Rc` — while
/// staying `Unpin` for every `T`, and `Box<dyn Any>` reproduces the
/// `!Send`, `!Sync` and unwind-unsafe auto traits of the boxed trait
/// objects this replaces. `fn() -> V` ties the vtable type in, which makes
/// `Erased` invariant in `T` like those trait objects, without affecting
/// auto traits.
type Marker<T, V> = PhantomData<(Box<T>, Box<dyn Any>, fn() -> V)>;

/// Storage of a [`Computed`](crate::Computed).
pub type ErasedSignal<T> = Erased<T, SignalVtable<T>>;

/// Storage of a [`Binding`](crate::Binding).
pub type ErasedBinding<T> = Erased<T, BindingVtable<T>>;

impl<T, V: Vtable<T>> Erased<T, V> {
    /// Adopts an owned erased block.
    ///
    /// # Safety
    /// `ptr` must own one erased block — a [`Node`] or one strong count of an
    /// `Rc<ContainerNode<T>>` — whose header addresses a `'static` `V`, or a
    /// `'static` `#[repr(C)]` vtable whose first field is a `V`, with entries
    /// written for that block.
    const unsafe fn from_raw(ptr: NonNull<Header>) -> Self {
        Self {
            ptr,
            _marker: PhantomData,
        }
    }

    /// The block address.
    const fn raw(&self) -> Block {
        self.ptr.as_ptr().cast_const()
    }

    /// The vtable heading the block.
    const fn vtable(&self) -> &V {
        // SAFETY: the block is live while `self` is, its first word is its
        // header, and the header addresses a `'static` `V` or a `#[repr(C)]`
        // vtable starting with a `V` (the invariant of `from_raw`).
        unsafe { &*self.raw().read().cast::<V>() }
    }

    /// The read-only operations of the block.
    fn ops(&self) -> &SignalVtable<T> {
        self.vtable().signal()
    }

    /// Computes the current value.
    pub fn snapshot(&self) -> T {
        // SAFETY: `raw()` addresses the live block this vtable was written
        // for, for as long as `self` is alive.
        unsafe { (self.ops().snapshot)(self.raw()) }
    }

    /// Lends the current value to `f`, called exactly once.
    pub fn with_ref<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let mut f = Some(f);
        let mut result = None;
        // SAFETY: same liveness invariant as `snapshot`.
        unsafe {
            (self.ops().with)(self.raw(), &mut |value| {
                if let Some(f) = f.take() {
                    result = Some(f(value));
                }
            });
        }
        result.expect("`with` must call its callback")
    }

    /// Registers `watcher`, returning a guard that unregisters it.
    pub fn watch(&self, watcher: Watcher<T>) -> BoxWatcherGuard {
        // SAFETY: same liveness invariant as `snapshot`.
        unsafe { (self.ops().watch)(self.raw(), watcher) }
    }

    /// The block's stable identity, when it owns observable state.
    pub fn identity(&self) -> Option<SignalIdentity> {
        // SAFETY: same liveness invariant as `snapshot`.
        unsafe { (self.ops().identity)(self.raw()) }
    }
}

impl<T: 'static, V: Vtable<T> + 'static> Erased<T, V> {
    /// Boxes `value` into a node headed by `vtable`.
    ///
    /// # Safety
    /// Every entry of `vtable` must treat its block as a `Node<B>`.
    unsafe fn node<B>(value: B, vtable: &'static V) -> Self {
        let ptr = Node::alloc(core::ptr::from_ref(vtable).cast(), value);
        // SAFETY: `ptr` owns a fresh `Node<B>` headed by `vtable`, whose
        // entries the caller guarantees are written for it.
        unsafe { Self::from_raw(ptr) }
    }
}

impl<T: 'static> ErasedSignal<T> {
    /// Erases a plain `Signal`.
    pub fn signal<B>(value: B) -> Self
    where
        B: Signal<Output = T> + Clone + 'static,
    {
        // SAFETY: `Node::<B>::SIGNAL_VTABLE` is monomorphized for `Node<B>`.
        unsafe { Self::node(value, &Node::<B>::SIGNAL_VTABLE) }
    }
}

impl<T: 'static> ErasedBinding<T> {
    /// Erases a `CustomBinding`.
    pub fn binding<B>(value: B) -> Self
    where
        B: CustomBinding<Output = T> + Clone + 'static,
    {
        // SAFETY: `Node::<B>::BINDING_VTABLE` is monomorphized for `Node<B>`.
        unsafe { Self::node(value, &Node::<B>::BINDING_VTABLE) }
    }

    /// Erases a field-aware [`FieldBinding`].
    pub(crate) fn field_binding<B>(value: B) -> Self
    where
        B: FieldBinding<Output = T>,
    {
        // SAFETY: `Node::<B>::FIELD_BINDING_VTABLE` is monomorphized for `Node<B>`.
        unsafe { Self::node(value, &Node::<B>::FIELD_BINDING_VTABLE) }
    }

    /// Adopts `inner`, the `Rc` payload of a [`Container`].
    pub fn container(inner: Rc<ContainerNode<T>>) -> Self {
        let ptr = Rc::into_raw(inner).cast::<Header>().cast_mut();
        // SAFETY: `Rc::into_raw` returns a non-null pointer owning one strong
        // count of `ContainerNode<T>`, whose first field is `ContainerNode::<T>::VTABLE`.
        unsafe { Self::from_raw(NonNull::new_unchecked(ptr)) }
    }

    /// Sets a new value.
    pub fn set(&self, value: T) {
        // SAFETY: same liveness invariant as `snapshot`.
        unsafe { (self.vtable().set)(self.raw(), value) }
    }

    /// Mutates the value in place (or via snapshot+set fallback), tagging the
    /// notification with `path`.
    pub(crate) fn with_mut_field<R>(&self, path: FieldPath, f: impl FnOnce(&mut T) -> R) -> R {
        let mut f = Some(f);
        let mut result = None;
        // SAFETY: same liveness invariant as `snapshot`.
        unsafe {
            (self.vtable().with_mut_field)(self.raw(), path, &mut |value| {
                if let Some(f) = f.take() {
                    result = Some(f(value));
                }
            });
        }
        result.expect("`with_mut_field` must call its callback")
    }

    /// Registers a borrowed-value watcher filtered to changes overlapping `path`.
    pub(crate) fn watch_ref_field(
        &self,
        path: FieldPath,
        watcher: RefWatcher<T>,
    ) -> BoxWatcherGuard {
        // SAFETY: same liveness invariant as `snapshot`.
        unsafe { (self.vtable().watch_ref_field)(self.raw(), path, watcher) }
    }

    /// Reinterprets the binding as read-only storage, without touching the
    /// block.
    pub const fn into_signal(self) -> ErasedSignal<T> {
        let ptr = self.ptr;
        core::mem::forget(self);
        // SAFETY: the ownership `self` held moves to the result. The block's
        // header addresses a `BindingVtable<T>`, which is `#[repr(C)]` with
        // its `SignalVtable<T>` as the first field, so the header is also a
        // valid pointer to that `SignalVtable<T>`, whose entries were
        // written for this very block. Its `clone` entry copies the header,
        // so clones of the result stay headed by the same `BindingVtable<T>`
        // and keep satisfying this.
        unsafe { ErasedSignal::from_raw(ptr) }
    }
}

impl<T, V: Vtable<T>> Clone for Erased<T, V> {
    fn clone(&self) -> Self {
        // SAFETY: `raw()` addresses the live block this vtable drives. The
        // `clone` entry returns an owned block, tag included, headed by the
        // same vtable, which satisfies `from_raw` for the same `V`.
        unsafe { Self::from_raw((self.ops().clone)(self.raw())) }
    }
}

impl<T, V: Vtable<T>> Drop for Erased<T, V> {
    fn drop(&mut self) {
        // SAFETY: `self` owns the block, and is never used after `drop`.
        unsafe { (self.ops().drop)(self.raw()) }
    }
}

impl<T, V: Vtable<T>> Debug for Erased<T, V> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(core::any::type_name::<Self>())
    }
}

/// A boxed erased value: the vtable header, then the value itself.
#[repr(C)]
struct Node<B> {
    /// Dispatch header; always a vtable monomorphized for this `B`.
    vtable: Header,
    /// The erased value.
    value: B,
}

impl<B> Node<B> {
    /// Boxes `value` under `vtable`, returning the owned block.
    fn alloc(vtable: Header, value: B) -> NonNull<Header> {
        NonNull::from(Box::leak(Box::new(Self { vtable, value }))).cast()
    }

    /// The node at `ptr`.
    ///
    /// # Safety
    /// `ptr` must address a live `Node<B>`. Shared borrows of the node are
    /// the only ones ever produced, so no `&mut` can alias the returned one.
    const unsafe fn this<'a>(ptr: Block) -> &'a Self {
        // SAFETY: the caller guarantees `ptr` addresses a live `Node<B>`.
        unsafe { &*ptr.cast::<Self>() }
    }
}

impl<B> Node<B>
where
    B: Signal + Clone + 'static,
{
    /// The [`SignalVtable`] of a node storing `B`.
    const SIGNAL_VTABLE: SignalVtable<B::Output> = SignalVtable {
        snapshot: Self::erased_snapshot,
        with: Self::erased_with,
        watch: Self::erased_watch,
        identity: Self::erased_identity,
        clone: Self::erased_clone,
        drop: Self::erased_drop,
    };

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_snapshot(ptr: Block) -> B::Output {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).value.snapshot() }
    }

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_with(ptr: Block, f: Lend<'_, B::Output>) {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).value.with_ref(f) }
    }

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_watch(ptr: Block, watcher: Watcher<B::Output>) -> BoxWatcherGuard {
        // SAFETY: forwarded from the caller.
        let value = unsafe { &Self::this(ptr).value };
        Box::new(value.watch(move |context| watcher(context)))
    }

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_identity(ptr: Block) -> Option<SignalIdentity> {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).value.identity() }
    }

    /// Clones the value into a fresh node under the same header, so a
    /// binding node's clone stays a binding node whichever vtable view
    /// dispatched it.
    ///
    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_clone(ptr: Block) -> NonNull<Header> {
        // SAFETY: forwarded from the caller.
        let node = unsafe { Self::this(ptr) };
        Self::alloc(node.vtable, node.value.clone())
    }

    /// # Safety
    /// `ptr` must address a live, owned `Node<B>` that is never used again.
    unsafe fn erased_drop(ptr: Block) {
        // SAFETY: the node was allocated by `alloc` through `Box`, and the
        // caller hands over its ownership; `from_raw` frees it once.
        unsafe { drop(Box::from_raw(ptr.cast::<Self>().cast_mut())) }
    }
}

impl<B> Node<B>
where
    B: CustomBinding + Clone + 'static,
{
    /// The [`BindingVtable`] of a node storing `B`.
    const BINDING_VTABLE: BindingVtable<B::Output> = BindingVtable {
        signal: Self::SIGNAL_VTABLE,
        set: Self::erased_set,
        with_mut_field: Self::erased_with_mut_field,
        watch_ref_field: Self::erased_watch_ref_field,
    };

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_set(ptr: Block, value: B::Output) {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).value.set(value) }
    }

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_with_mut_field(ptr: Block, _path: FieldPath, f: Mutate<'_, B::Output>) {
        // SAFETY: forwarded from the caller.
        let custom = unsafe { &Self::this(ptr).value };
        let mut value = custom.snapshot();
        f(&mut value);
        custom.set(value);
    }

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_watch_ref_field(
        ptr: Block,
        _path: FieldPath,
        watcher: RefWatcher<B::Output>,
    ) -> BoxWatcherGuard {
        // SAFETY: forwarded from the caller.
        let custom = unsafe { &Self::this(ptr).value };
        Box::new(custom.watch(move |context| {
            let (value, metadata) = context.into_parts();
            watcher(&value, metadata);
        }))
    }
}

impl<B> Node<B>
where
    B: FieldBinding,
{
    /// The [`BindingVtable`] of a node storing a field-aware [`FieldBinding`].
    const FIELD_BINDING_VTABLE: BindingVtable<B::Output> = BindingVtable {
        signal: Self::SIGNAL_VTABLE,
        set: Self::erased_set,
        with_mut_field: Self::erased_field_with_mut,
        watch_ref_field: Self::erased_field_watch_ref,
    };

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_field_with_mut(ptr: Block, path: FieldPath, f: Mutate<'_, B::Output>) {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).value.with_mut_field(path, f) }
    }

    /// # Safety
    /// `ptr` must address a live `Node<B>`.
    unsafe fn erased_field_watch_ref(
        ptr: Block,
        path: FieldPath,
        watcher: RefWatcher<B::Output>,
    ) -> BoxWatcherGuard {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).value.watch_ref_field(path, watcher) }
    }
}

/// Callback stored in [`ContainerNode::watchers`]: receives a shared `Rc<T>`
/// snapshot plus the set of modified field paths.
type ContainerWatcher<T> = dyn Fn(Context<Rc<T>>, &ChangedFields);

/// Tracks an active [`ContainerNode::with_ref`] borrow in debug builds so
/// writes inside `with_ref` warn even while notification rounds also share the
/// `Rc<T>` snapshot.
#[cfg(debug_assertions)]
struct BorrowScope<'a>(&'a Cell<usize>);

#[cfg(debug_assertions)]
impl<'a> BorrowScope<'a> {
    fn enter(depth: &'a Cell<usize>) -> Self {
        depth.set(depth.get() + 1);
        Self(depth)
    }
}

#[cfg(debug_assertions)]
impl Drop for BorrowScope<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// The shared payload behind a container [`Binding`](crate::Binding) and
/// its public [`Container`] handle: the vtable header, the copy-on-write
/// value and the watcher registry in a single `Rc`.
///
/// # Reentrant mutation
///
/// The value is stored copy-on-write: a [`Signal::with_ref`] borrow holds
/// the `Rc` while its callback runs, so a `set` or
/// [`Binding::with_mut`](crate::Binding::with_mut) made from inside the
/// callback does not panic — the borrower keeps the old value and the write
/// copies or re-boxes it. Like [`BindingList`](crate::collection::BindingList)'s reentrant
/// mutation, this is an anti-pattern, and debug builds warn about it.
#[repr(C)]
pub struct ContainerNode<T> {
    /// Dispatch header; always `&Self::VTABLE`. Kept first so an erased
    /// pointer can read it without knowing the layout.
    vtable: Header,
    /// Copy-on-write value storage: a borrowed read clones the inner `Rc`
    /// (a refcount bump, not the value), a write reuses it through
    /// `Rc::make_mut` or replaces it while a borrow is live.
    value: RefCell<Rc<T>>,
    /// Registry for whole-value and per-field watchers.
    watchers: WatcherRegistry<ContainerWatcher<T>>,
    /// Active `with_ref` borrows in debug builds.
    #[cfg(debug_assertions)]
    borrows: Cell<usize>,
    /// Set while the node sits in a batch's pending list; records which field
    /// paths changed so the flush only wakes affected field watchers.
    #[cfg(feature = "batch")]
    dirty: RefCell<Option<ChangedFields>>,
}

impl<T> Debug for ContainerNode<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(core::any::type_name::<Self>())
    }
}

impl<T: 'static + Clone> ContainerNode<T> {
    /// Allocates the node, attributing its registry to the node's own
    /// address: the allocation exists before the value is built, so the
    /// registry is created with its origin.
    ///
    /// `#[track_caller]` forwards the creator's callsite to the origin, so
    /// observability attributes the node to user code.
    #[track_caller]
    pub fn new(value: T) -> Rc<Self> {
        let slot = Rc::<Self>::new_uninit();
        let address = Rc::as_ptr(&slot);
        let node = Self {
            vtable: core::ptr::from_ref(&Self::VTABLE).cast(),
            value: RefCell::new(Rc::new(value)),
            watchers: WatcherRegistry::with_origin(Origin::capture::<Container<T>>(
                SignalIdentity::from_ptr(address),
            )),
            #[cfg(debug_assertions)]
            borrows: Cell::new(0),
            #[cfg(feature = "batch")]
            dirty: RefCell::new(None),
        };
        // SAFETY: `slot` was just allocated and has no other strong or weak
        // handle, so nothing else can observe the write; `as_ptr` carries
        // write provenance over the value. After the write the value is
        // initialized, which is what `assume_init` requires.
        unsafe {
            address.cast_mut().write(MaybeUninit::new(node));
            slot.assume_init()
        }
    }

    /// Stores `value`. While a `with_ref` borrow or notification round is live
    /// the stored `Rc` is shared, so the new value gets fresh storage and the
    /// reader keeps reading the old one; otherwise the existing allocation is
    /// reused.
    fn store(&self, value: T) {
        let mut slot = self.value.borrow_mut();
        if let Some(current) = Rc::get_mut(&mut slot) {
            *current = value;
        } else {
            #[cfg(debug_assertions)]
            self.warn_if_borrowed();
            *slot = Rc::new(value);
        }
    }

    /// Runs `f` on the stored value, copying it through [`Rc::make_mut`]
    /// first when a `with_ref` borrow or notification round still shares it.
    ///
    /// The `RefCell` borrow is held while `f` runs, so a `set`, `snapshot`
    /// or `with_ref` nested inside `f` panics — the same as before the
    /// copy-on-write storage.
    fn edit<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut slot = self.value.borrow_mut();
        #[cfg(debug_assertions)]
        self.warn_if_borrowed();
        f(Rc::make_mut(&mut slot))
    }

    /// Warns, in debug builds, when a `with_ref` borrow of the value is still
    /// running, so the write leaves the borrower with the old value and pays
    /// copy-on-write for its own storage.
    #[cfg(debug_assertions)]
    fn warn_if_borrowed(&self) {
        if self.borrows.get() > 0 {
            log::warn!(
                "nami: a `Binding` was mutated while a `with_ref` borrow of its value \
                 was still live; the borrow keeps the old value and the write pays \
                 copy-on-write for fresh storage. Mutate the binding outside \
                 `with_ref` instead"
            );
        }
    }

    /// The current value, cloned out of the shared storage.
    fn snapshot(&self) -> T {
        self.value.borrow().as_ref().clone()
    }

    /// Lends the value to `f` through a refcount bump on the shared `Rc`:
    /// no `RefCell` borrow is held while `f` runs, so a `set` or `with_mut`
    /// inside `f` takes the copy-on-write path instead of panicking.
    fn with_ref<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let value = Rc::clone(&self.value.borrow());
        #[cfg(debug_assertions)]
        let _borrowing = BorrowScope::enter(&self.borrows);
        f(&value)
    }

    /// Delivers a notification for `path` — or, inside a batch, records `path`
    /// so the flush notifies affected watchers once with the final value.
    fn notify_changed(&self, path: FieldPath) {
        if self.watchers.is_empty() {
            return;
        }
        #[cfg(feature = "batch")]
        if crate::batch::is_open() {
            self.mark_dirty(path);
            return;
        }
        let snapshot = Rc::clone(&self.value.borrow());
        let changed = ChangedFields::from_path(path);
        self.watchers.notify_with(
            Context::new(snapshot, Metadata::new()),
            move |watcher, ctx| {
                watcher(ctx, &changed);
            },
        );
    }

    /// Sets a new value and notifies watchers — or, inside a batch, marks
    /// the node dirty so the flush notifies once with the final value.
    fn set(&self, value: T) {
        self.store(value);
        self.notify_changed(FieldPath::ROOT);
    }

    /// Runs `f` on the stored value, then notifies watchers overlapping `path`.
    fn with_mut_at<R>(&self, path: FieldPath, f: impl FnOnce(&mut T) -> R) -> R {
        let result = self.edit(f);
        self.notify_changed(path);
        result
    }

    /// Registers the node in the open batch's pending list, once: writes
    /// after the first merge their `FieldPath` into the dirty set and only
    /// update the stored value.
    #[cfg(feature = "batch")]
    fn mark_dirty(&self, path: FieldPath) {
        let first = {
            let mut slot = self.dirty.borrow_mut();
            if let Some(changed) = slot.as_mut() {
                changed.merge(path);
                false
            } else {
                *slot = Some(ChangedFields::from_path(path));
                true
            }
        };
        if !first {
            return;
        }
        // SAFETY: a `&ContainerNode` only ever comes from dereferencing a
        // live `Rc<ContainerNode>` — `new` returns `Rc`, and the vtable's
        // `this` casts the same `Rc` value pointer — so `self` is the
        // value pointer of a live `Rc`; the increment takes the strong
        // count the `from_raw` adopts into the pending list.
        let node = unsafe {
            Rc::increment_strong_count(core::ptr::from_ref(self));
            Rc::from_raw(core::ptr::from_ref(self))
        };
        crate::batch::pending_push(node);
    }

    /// Registers `watcher` on the registry.
    fn watch(&self, watcher: impl Fn(Context<T>) + 'static) -> BoxWatcherGuard {
        self.watch_shared(Rc::new(watcher))
    }

    /// Registers a shared whole-value watcher on the registry.
    fn watch_shared(&self, watcher: Watcher<T>) -> BoxWatcherGuard {
        let callback: Rc<ContainerWatcher<T>> =
            Rc::new(move |ctx: Context<Rc<T>>, _changed: &ChangedFields| {
                let (value, metadata) = ctx.into_parts();
                watcher(Context::new((*value).clone(), metadata));
            });
        Box::new(self.watchers.insert_as_guard(callback))
    }

    /// Registers a borrowed-value watcher filtered to notifications whose
    /// modified fields overlap `path`.
    fn watch_ref_at(&self, path: FieldPath, watcher: RefWatcher<T>) -> BoxWatcherGuard {
        let callback: Rc<ContainerWatcher<T>> =
            Rc::new(move |ctx: Context<Rc<T>>, changed: &ChangedFields| {
                if !changed.overlaps(path.as_slice()) {
                    return;
                }
                let (value, metadata) = ctx.into_parts();
                watcher(&value, metadata);
            });
        Box::new(self.watchers.insert_as_guard(callback))
    }

    /// The node's [`BindingVtable`].
    const VTABLE: BindingVtable<T> = BindingVtable {
        signal: SignalVtable {
            snapshot: Self::erased_snapshot,
            with: Self::erased_with,
            watch: Self::erased_watch,
            identity: Self::erased_identity,
            clone: Self::erased_clone,
            drop: Self::erased_drop,
        },
        set: Self::erased_set,
        with_mut_field: Self::erased_with_mut_field,
        watch_ref_field: Self::erased_watch_ref_field,
    };

    /// The node at `ptr`.
    ///
    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    /// Shared borrows of the node are the only ones ever produced, so no
    /// `&mut` can alias the returned one.
    const unsafe fn this<'a>(ptr: Block) -> &'a Self {
        // SAFETY: the caller guarantees `ptr` addresses a live node.
        unsafe { &*ptr.cast::<Self>() }
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_snapshot(ptr: Block) -> T {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).snapshot() }
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_with(ptr: Block, f: Lend<'_, T>) {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).with_ref(f) }
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_watch(ptr: Block, watcher: Watcher<T>) -> BoxWatcherGuard {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).watch_shared(watcher) }
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the return type is fixed by the `SignalVtable` signature, which mirrors `Signal::identity`"
    )]
    unsafe fn erased_identity(ptr: Block) -> Option<SignalIdentity> {
        // The node address is the identity: the `Rc` allocation keeps it
        // stable and shared across clones.
        Some(SignalIdentity::from_ptr(ptr.cast::<Self>()))
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_set(ptr: Block, value: T) {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).set(value) }
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_with_mut_field(ptr: Block, path: FieldPath, f: Mutate<'_, T>) {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).with_mut_at(path, f) };
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_watch_ref_field(
        ptr: Block,
        path: FieldPath,
        watcher: RefWatcher<T>,
    ) -> BoxWatcherGuard {
        // SAFETY: forwarded from the caller.
        unsafe { Self::this(ptr).watch_ref_at(path, watcher) }
    }

    /// Takes another strong count and returns the node pointer.
    ///
    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`.
    unsafe fn erased_clone(ptr: Block) -> NonNull<Header> {
        // SAFETY: `ptr` is a live `Rc` value pointer; the returned block
        // owns the count taken here.
        unsafe {
            Rc::increment_strong_count(ptr.cast::<Self>());
            NonNull::new_unchecked(ptr.cast_mut())
        }
    }

    /// # Safety
    /// `ptr` must be the value pointer of a live `Rc<ContainerNode<T>>`
    /// whose strong count is owned by the caller and never used again.
    unsafe fn erased_drop(ptr: Block) {
        // SAFETY: `from_raw` reclaims the strong count the caller hands over.
        unsafe { drop(Rc::from_raw(ptr.cast::<Self>())) }
    }
}

#[cfg(feature = "batch")]
impl<T: 'static + Clone> crate::batch::Flush for ContainerNode<T> {
    fn unmark(&self) {
        self.dirty.borrow_mut().take();
    }

    /// Delivers the one notification the batch coalesced this node's
    /// writes into, carrying the value at flush time. The mark clears
    /// first, so a watcher that opens a fresh batch can register the node
    /// again.
    fn flush(&self) {
        let Some(changed) = self.dirty.borrow_mut().take() else {
            return;
        };
        if self.watchers.is_empty() {
            return;
        }
        let snapshot = Rc::clone(&self.value.borrow());
        self.watchers.notify_with(
            Context::new(snapshot, Metadata::new()),
            move |watcher, ctx| {
                watcher(ctx, &changed);
            },
        );
    }
}

/// A container for a value that can be observed.
///
/// The container is the basic implementation of a binding that holds a value
/// and notifies watchers when the value changes.
///
/// # Reentrant mutation
///
/// The value is stored copy-on-write: a [`Signal::with_ref`] borrow holds the
/// `Rc` while its callback runs, so a `set` or
/// [`Binding::with_mut`](crate::Binding::with_mut) made from inside the
/// callback does not panic — the borrower keeps the old value and the write
/// copies or re-boxes it. Like [`BindingList`](crate::collection::BindingList)'s reentrant
/// mutation, this is an anti-pattern, and debug builds warn about it.
#[derive(Debug)]
pub struct Container<T: 'static> {
    /// The shared node this handle points at.
    inner: Rc<ContainerNode<T>>,
}

impl<T: 'static> Clone for Container<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
        }
    }
}

impl<T> From<T> for Container<T>
where
    T: 'static + Clone,
{
    #[track_caller]
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: 'static + Clone + Default> Default for Container<T> {
    #[track_caller]
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: 'static + Clone> Container<T> {
    /// Creates a new container with the given value.
    #[track_caller]
    pub fn new(value: T) -> Self {
        Self {
            inner: ContainerNode::new(value),
        }
    }
}

impl<T: 'static + Clone> Signal for Container<T> {
    type Output = T;
    type Guard = BoxWatcherGuard;

    /// Retrieves the current value.
    fn snapshot(&self) -> Self::Output {
        self.inner.snapshot()
    }

    /// Lends the value to `f` through a refcount bump on the shared `Rc`:
    /// no `RefCell` borrow is held while `f` runs, so a `set` or `with_mut`
    /// inside `f` takes the copy-on-write path instead of panicking.
    fn with_ref<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        self.inner.with_ref(f)
    }

    fn identity(&self) -> Option<SignalIdentity> {
        Some(SignalIdentity::from_rc(&self.inner))
    }

    /// Registers a watcher to be notified when the value changes.
    fn watch(&self, watcher: impl Fn(Context<Self::Output>) + 'static) -> Self::Guard {
        self.inner.watch(watcher)
    }
}

impl<T: 'static + Clone> CustomBinding for Container<T> {
    /// Sets a new value and notifies watchers.
    fn set(&self, value: T) {
        self.inner.set(value);
    }
}
