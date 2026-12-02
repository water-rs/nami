//! Reactive collections with identity-aware change notifications.
//!
//! # Core Components
//!
//! - [`Collection`]: the interface for observable collections, re-exported
//!   from `nami-core`.
//! - [`BindingList<T>`]: an owned reactive list of [`Identifiable`] items.
//! - [`SignalCollection`]: adapts a signal of `Vec<T>` snapshots.
//! - [`AnyCollection<T, Id>`](AnyCollection): a type-erased collection.
//!
//! # Identity
//!
//! Every item knows its own id through [`Identifiable`], the way `SwiftUI`'s
//! `Identifiable` works, and a `BindingList` reports every notification as a
//! [`CollectionChange`] aligned by id. Replacing the whole list with a
//! reordered or front-inserted vector reports moves and insertions instead of
//! rewriting every row, so a consumer never diffs snapshots itself.
//!
//! ```rust
//! use nami::Identifiable;
//! use nami::collection::{Collection, CollectionChange, Edit, BindingList};
//!
//! #[derive(Clone, PartialEq)]
//! struct Message {
//!     id: u64,
//!     text: String,
//! }
//!
//! impl Identifiable for Message {
//!     type Id = u64;
//!
//!     fn id(&self) -> u64 {
//!         self.id
//!     }
//! }
//!
//! let message = |id: u64, text: &str| Message { id, text: text.into() };
//! let mut list = BindingList::new();
//! list.extend([message(1, "hi"), message(2, "there")]);
//!
//! let changes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
//! let _guard = list.watch(.., {
//!     let changes = changes.clone();
//!     move |_items, change| changes.borrow_mut().push(change.clone())
//! });
//!
//! // A refresh that puts a new message first and edits another.
//! let _ = list.replace(vec![message(3, "new"), message(1, "hi"), message(2, "there!")]);
//!
//! assert_eq!(
//!     changes.borrow()[0],
//!     CollectionChange::from_edits([Edit::Insert(0..1), Edit::Update(2..3)]),
//! );
//! ```
//!
//! Plain values that are their own identity, such as tags, are wrapped in
//! [`SelfId`]:
//!
//! ```rust
//! use nami::SelfId;
//! use nami::collection::BindingList;
//!
//! let tags: BindingList<SelfId<String>> = ["rust", "ui"].map(|t| SelfId::new(t.to_string())).into_iter().collect();
//! assert_eq!(tags.id(1).as_deref(), Some("ui"));
//! ```
//!
//! # Range-based Watching
//!
//! All collections support range-based watching using standard Rust range syntax:
//! - `collection.watch(.., watcher)` - Watch entire collection
//! - `collection.watch(1..5, watcher)` - Watch indices 1 through 4
//! - `collection.watch(2.., watcher)` - Watch from index 2 to end
//! - `collection.watch(..3, watcher)` - Watch from start to index 2
//!
//! Changes always use collection-wide indices.

use core::{
    any::Any,
    cell::{Cell, RefCell},
    fmt,
    ops::{Bound, Range, RangeBounds},
};
pub use nami_core::collection::*;

use alloc::{
    boxed::Box,
    collections::BTreeMap,
    rc::{Rc, Weak},
    vec::Vec,
};
use nami_core::{
    CustomBinding, SignalIdentity,
    observe::Origin,
    watcher::{BoxWatcherGuard, Context, Metadata, RegistryGuard, WatcherGuard, WatcherRegistry},
};

use crate::{
    Binding, Signal,
    reactive_core::erased::{ChangedFields, FieldBinding, FieldPath, Mutate, RefWatcher},
};

/// The callback a [`BindingList`] stores per watcher: the whole snapshot plus the
/// change. Each registration slices the snapshot to its own range.
type BindingListWatcher<T> = dyn Fn(Context<Rc<Vec<T>>>, &CollectionChange);

/// A reactive list of [`Identifiable`] items.
///
/// Each item's id is [`Identifiable::id`]; wrap plain values in [`SelfId`]
/// (`BindingList<SelfId<String>>`) when the value is its own identity. Build one
/// with [`BindingList::new`], [`Default`], `From<Vec<T>>` or [`FromIterator`].
///
/// Mutators take `&mut self`, so a watcher (an `Fn` closure) cannot mutate a
/// `BindingList` it captured. Cloning a `BindingList` still shares it, though, and storage
/// is copy-on-write as a safety net: a mutation copies the items only while a
/// notification is handing them out.
///
/// # Reentrant mutation
///
/// Mutating a list from inside one of its own watchers (through a clone) is
/// an anti-pattern: it works, but costs a full copy of the items, and the
/// new notification is queued behind the one in progress — every watcher
/// still sees the changes in the order they happened. Debug builds log a
/// warning when it happens.
///
/// # Batching
///
/// Inside [`batch`](crate::batch) (feature `batch`) a list holds back its
/// notifications and composes its changes into one, delivered when the
/// outermost batch ends — or nothing, when the changes cancel out.
///
/// A watcher registered while the list holds back changes cannot share
/// that composed change: it was computed from the pre-batch snapshot,
/// and the new watcher starts from the current one. Registering therefore
/// first delivers the held-back change to the watchers already registered,
/// immediately and as a normal notification with the current snapshot.
/// Changes made after the registration are composed again and delivered
/// to every watcher at the end of the batch; if there are none, the end of
/// the batch sends nothing for this list.
pub struct BindingList<T> {
    state: Rc<BindingListInner<T>>,
}

struct BindingListInner<T> {
    items: RefCell<Rc<Vec<T>>>,
    watchers: WatcherRegistry<BindingListWatcher<T>>,
    /// Per-element binding slots keyed by `T::Id`, allocated lazily on the
    /// first [`BindingList::bindings`] element access. Stored behind `Any` so
    /// `BindingList<T>` itself requires no `Identifiable` bound.
    slots: RefCell<Option<Box<dyn Any>>>,
    /// `Some` while a batch holds back this list's notifications — also
    /// the mark that the list already sits in the batch's pending list.
    #[cfg(feature = "batch")]
    batched: RefCell<Option<Batched>>,
    /// How many notifications or [`BindingList::with_range`] loans are running;
    /// debug builds only, to warn about mutations made from inside them.
    #[cfg(debug_assertions)]
    notifying: Cell<usize>,
}

/// What a [`BindingList`] holds back while a batch is open: the composition of
/// every change it made inside the batch and the union of the metadata
/// they carried.
#[cfg(feature = "batch")]
struct Batched {
    /// Composes the batched changes into the single change from the
    /// pre-batch snapshot to the final one (water-rs/nami#54).
    log: ChangeLog,
    metadata: Metadata,
}

impl<T: fmt::Debug> fmt::Debug for BindingList<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("BindingList")
            .field(&self.state.items.borrow().as_slice())
            .finish()
    }
}

impl<T> Clone for BindingList<T> {
    fn clone(&self) -> Self {
        Self {
            state: Rc::clone(&self.state),
        }
    }
}

impl<T: Identifiable + 'static> BindingList<T> {
    /// Creates an empty list.
    ///
    /// ```rust
    /// use nami::Identifiable;
    /// use nami::collection::BindingList;
    ///
    /// #[derive(Clone)]
    /// struct Todo {
    ///     id: u32,
    ///     title: String,
    /// }
    ///
    /// impl Identifiable for Todo {
    ///     type Id = u32;
    ///
    ///     fn id(&self) -> u32 {
    ///         self.id
    ///     }
    /// }
    ///
    /// struct App {
    ///     todos: BindingList<Todo>,
    /// }
    ///
    /// let mut app = App { todos: BindingList::new() };
    /// app.todos.push(Todo { id: 1, title: "write docs".into() });
    /// assert_eq!(app.todos.id(0), Some(1));
    /// ```
    ///
    /// Records such as todos should carry their own id, assigned by the app
    /// or backend when the record is created.
    #[must_use]
    #[track_caller]
    pub fn new() -> Self {
        Self::from_vec(Vec::new())
    }

    #[track_caller]
    fn from_vec(items: Vec<T>) -> Self {
        Self {
            state: Rc::new_cyclic(|state| {
                let origin = Origin::capture::<Self>(SignalIdentity::from_ptr(state.as_ptr()));
                BindingListInner {
                    items: RefCell::new(Rc::new(items)),
                    watchers: WatcherRegistry::with_origin(origin),
                    slots: RefCell::new(None),
                    #[cfg(feature = "batch")]
                    batched: RefCell::new(None),
                    #[cfg(debug_assertions)]
                    notifying: Cell::new(0),
                }
            }),
        }
    }

    /// Returns the number of items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.state.items.borrow().len()
    }

    /// Returns `true` if the list holds no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.state.items.borrow().is_empty()
    }

    /// Returns a clone of the item at `index`, or `None` if out of bounds.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<T>
    where
        T: Clone,
    {
        self.state.items.borrow().as_slice().get(index).cloned()
    }

    /// Returns the id of the item at `index`, or `None` if out of bounds.
    #[must_use]
    pub fn id(&self, index: usize) -> Option<T::Id> {
        self.state.items.borrow().as_slice().get(index).map(T::id)
    }

    /// Returns the index of the first item whose id equals `id`, without
    /// cloning items.
    #[must_use]
    pub fn position(&self, id: &T::Id) -> Option<usize> {
        self.state
            .items
            .borrow()
            .iter()
            .position(|item| item.id() == *id)
    }

    /// Calls `f` with the current items, without cloning them.
    ///
    /// The list must not be mutated from inside `f`.
    pub fn with<R>(&self, f: impl FnOnce(&[T]) -> R) -> R {
        f(&self.state.items.borrow())
    }

    /// Lends the items of `range` to `f` without copying them.
    ///
    /// The range is clamped to the length (see
    /// [`Collection::with_range`]). Only the storage's reference count is
    /// bumped, and the list is not borrowed while `f` runs, so mutating it
    /// inside `f` through a clone works (via copy-on-write); it is the same
    /// anti-pattern as [reentrant mutation](BindingList#reentrant-mutation) and
    /// debug builds warn about it.
    pub fn with_range<R>(&self, range: impl RangeBounds<usize>, f: impl FnOnce(&[T]) -> R) -> R {
        let items = Rc::clone(&self.state.items.borrow());
        #[cfg(debug_assertions)]
        let _lending = NotifyingScope::enter(&self.state.notifying);
        f(&items[clamp_range(&range, items.len())])
    }

    /// Takes a snapshot of the current list contents.
    #[must_use]
    pub fn snapshot(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.state.items.borrow().as_ref().clone()
    }

    /// Returns an iterator over a snapshot of the list's items.
    ///
    /// The items are cloned first, so modifications during iteration do not
    /// affect the iterator.
    pub fn iter(&self) -> <&Self as IntoIterator>::IntoIter
    where
        T: Clone,
    {
        self.snapshot().into_iter()
    }

    /// Returns a reactive collection of per-element two-way [`Binding<T>`]s
    /// tracked by [`Identifiable::Id`].
    ///
    /// Reading a yielded binding borrows directly from the list without cloning
    /// sibling items; writing mutates that element in place and notifies only
    /// that element's watchers (and field-filtered projections created via
    /// [`Binding::project`](crate::Binding::project)) without emitting a
    /// structural change on `bindings()` or rebuilding sibling rows.
    ///
    /// Structural edits on the list (`push`, `insert`, `remove`, `move_item`,
    /// `retain`, `clear`, `sort`, `replace`) propagate through `bindings()`
    /// with stable element identities.
    #[must_use]
    pub fn bindings(&self) -> ElementBindings<T>
    where
        T: Clone,
    {
        ElementBindings { list: self.clone() }
    }

    /// Adds an element to the end of the list.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn push(&mut self, value: T)
    where
        T: Clone,
    {
        let index = self.edit(|items| {
            items.push(value);
            items.len() - 1
        });
        self.state.on_inserted_range(index..index + 1);
        self.notify(CollectionChange::inserted(index..index + 1));
    }

    /// Appends every item of `values`.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn extend(&mut self, values: impl IntoIterator<Item = T>)
    where
        T: Clone,
    {
        let range = self.edit(|items| {
            let start = items.len();
            items.extend(values);
            start..items.len()
        });
        self.state.on_inserted_range(range.clone());
        self.notify(CollectionChange::inserted(range));
    }

    /// Removes and returns the last element of the list.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    #[must_use]
    pub fn pop(&mut self) -> Option<T>
    where
        T: Clone,
    {
        let (popped, index) = self.edit(|items| (items.pop(), items.len()));
        if let Some(ref item) = popped {
            self.state.detach_if_absent(item);
            self.notify(CollectionChange::removed(index..index + 1));
        }
        popped
    }

    /// Inserts an element at the specified index.
    ///
    /// # Panics
    ///
    /// Panics if `index > len`.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn insert(&mut self, index: usize, value: T)
    where
        T: Clone,
    {
        self.edit(|items| items.insert(index, value));
        self.state.on_inserted_range(index..index + 1);
        self.notify(CollectionChange::inserted(index..index + 1));
    }

    /// Removes and returns the element at the specified index.
    ///
    /// # Panics
    ///
    /// Panics if `index` is out of bounds.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    #[must_use]
    pub fn remove(&mut self, index: usize) -> T
    where
        T: Clone,
    {
        let removed = self.edit(|items| items.remove(index));
        self.state.detach_if_absent(&removed);
        self.notify(CollectionChange::removed(index..index + 1));
        removed
    }

    /// Moves the element at `from` to `to`, shifting the elements between them.
    ///
    /// Emits a single [`CollectionChange::moved`] edit. When `from == to`, the
    /// list is unchanged and no notification is sent.
    ///
    /// # Panics
    ///
    /// Panics if `from` or `to` is out of bounds.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn move_item(&mut self, from: usize, to: usize)
    where
        T: Clone,
    {
        let len = self.len();
        assert!(
            from < len,
            "move_item source index (is {from}) should be < len (is {len})"
        );
        assert!(
            to < len,
            "move_item destination index (is {to}) should be < len (is {len})"
        );
        if from == to {
            return;
        }
        self.edit(|items| {
            if from < to {
                items[from..=to].rotate_left(1);
            } else {
                items[to..=from].rotate_right(1);
            }
        });
        self.notify(CollectionChange::moved(from, to));
    }

    /// Replaces the element at `index`, returning the previous item.
    ///
    /// Always reports the index as changed: an update when the new item has
    /// the same id as the old one, a removal plus an insertion when the id
    /// changed. `BindingList` does not require `PartialEq`, so whether the new
    /// value actually differs is never checked — unlike [`Self::replace`],
    /// a no-op write still notifies.
    ///
    /// # Panics
    ///
    /// Panics if `index` is out of bounds.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn set(&mut self, index: usize, value: T) -> T
    where
        T: Clone,
    {
        let watched = !self.state.watchers.is_empty();
        let has_slots = self.state.has_slots();
        let (previous, same_id, change) = self.edit(|items| {
            let previous = core::mem::replace(&mut items[index], value);
            let same_id = (watched || has_slots).then(|| previous.id() == items[index].id());
            let change = watched.then(|| {
                if same_id.unwrap_or(false) {
                    CollectionChange::updated(index..index + 1)
                } else {
                    Self::reidentified(index)
                }
            });
            (previous, same_id, change)
        });
        if has_slots {
            if same_id.unwrap_or(false) {
                self.state.notify_slot_at(index);
            } else {
                self.state.detach_if_absent(&previous);
                self.state.on_inserted_range(index..index + 1);
            }
        }
        if let Some(change) = change {
            self.notify(change);
        }
        previous
    }

    /// Mutates the element at `index` in place.
    ///
    /// Always reports the index as changed, like [`Self::set`]: an update,
    /// or a removal plus an insertion if `f` changed the item's id. Whether
    /// `f` actually modified the item is never checked, so a no-op `f` still
    /// notifies.
    ///
    /// # Panics
    ///
    /// Panics if `index` is out of bounds.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn update(&mut self, index: usize, f: impl FnOnce(&mut T))
    where
        T: Clone,
    {
        let watched = !self.state.watchers.is_empty();
        let has_slots = self.state.has_slots();
        let (before_id, same_id, detached_fallback, change) = self.edit(|items| {
            let item = &mut items[index];
            let before = (watched || has_slots).then(|| item.id());
            f(item);
            let same_id = before.as_ref().map(|before| *before == item.id());
            let detached_fallback = if has_slots && same_id == Some(false) {
                Some(item.clone())
            } else {
                None
            };
            let change = watched.then(|| {
                if same_id.unwrap_or(false) {
                    CollectionChange::updated(index..index + 1)
                } else {
                    Self::reidentified(index)
                }
            });
            (before, same_id, detached_fallback, change)
        });
        if has_slots {
            if same_id.unwrap_or(false) {
                self.state.notify_slot_at(index);
            } else {
                if let (Some(before_id), Some(fallback)) = (before_id, detached_fallback) {
                    self.state.detach_id_if_absent(&before_id, fallback);
                }
                self.state.on_inserted_range(index..index + 1);
            }
        }
        if let Some(change) = change {
            self.notify(change);
        }
    }

    /// Keeps only the items for which `keep` returns `true`.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool)
    where
        T: Clone,
    {
        let watched = !self.state.watchers.is_empty();
        let has_slots = self.state.has_slots();
        let (removed, detached) = self.edit(|items| {
            let mut index = 0;
            let mut removed = Vec::new();
            let mut detached = Vec::new();
            items.retain(|item| {
                let kept = keep(item);
                if !kept {
                    if watched {
                        removed.push(Edit::Remove(index..index + 1));
                    }
                    if has_slots && self.state.live_slot(&item.id()).is_some() {
                        detached.push(item.clone());
                    }
                }
                index += 1;
                kept
            });
            (removed, detached)
        });
        for item in &detached {
            self.state.detach_if_absent(item);
        }
        self.notify(CollectionChange::from_edits(removed));
    }

    /// Clears all elements from the list.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn clear(&mut self) {
        let len = self.len();
        if len == 0 {
            return;
        }
        #[cfg(debug_assertions)]
        self.warn_if_reentrant();
        // Drop the items outright instead of copying a shared snapshot first.
        let previous = core::mem::replace(&mut *self.state.items.borrow_mut(), Rc::new(Vec::new()));
        self.state.detach_all_from(&previous);
        self.notify(CollectionChange::removed(0..len));
    }

    /// Sorts the list, reporting the items that changed relative order as
    /// moves.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn sort(&mut self)
    where
        T: Ord + Clone,
    {
        self.sort_by(T::cmp);
    }

    /// Sorts the list with a key extraction function; see [`Self::sort`].
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn sort_by_key<K: Ord>(&mut self, mut key: impl FnMut(&T) -> K)
    where
        T: Clone,
    {
        self.sort_by(|a, b| key(a).cmp(&key(b)));
    }

    /// Sorts the list with a comparator; the sort is stable. See
    /// [`Self::sort`].
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    pub fn sort_by(&mut self, mut compare: impl FnMut(&T, &T) -> core::cmp::Ordering)
    where
        T: Clone,
    {
        if self.state.watchers.is_empty() {
            self.edit(|items| items.sort_by(compare));
            return;
        }
        let change = self.edit(|items| {
            let mut order: Vec<usize> = (0..items.len()).collect();
            order.sort_by(|&a, &b| compare(&items[a], &items[b]));
            let mut slots: Vec<Option<T>> = items.drain(..).map(Some).collect();
            // `order` is a permutation, so every slot is taken exactly once.
            items.extend(order.iter().filter_map(|&from| slots[from].take()));
            // Identify each item by its old position; what moved is what
            // left its relative order.
            let before: Vec<usize> = (0..order.len()).collect();
            diff(&before, &order, |_, from| *from, |_, _| true)
        });
        self.notify(change);
    }

    /// Atomically replaces the complete list and returns the previous contents.
    ///
    /// The change is computed by aligning the old and new items by id:
    /// watchers see insertions, removals, moves, and updates for surviving
    /// items whose content differs (`!=`).
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    #[must_use]
    pub fn replace(&mut self, items: Vec<T>) -> Vec<T>
    where
        T: Clone + PartialEq,
    {
        self.replace_with_metadata(items, Metadata::new())
    }

    /// [`Self::replace`] that passes `metadata` (such as an animation) to the
    /// watchers.
    ///
    /// Do not call this from inside a watcher of the same list (through a
    /// clone): see [the note on reentrancy](BindingList#reentrant-mutation).
    #[must_use]
    pub fn replace_with_metadata(&mut self, items: Vec<T>, metadata: Metadata) -> Vec<T>
    where
        T: Clone + PartialEq,
    {
        #[cfg(debug_assertions)]
        self.warn_if_reentrant();
        let previous = {
            let mut current = self.state.items.borrow_mut();
            if let Some(unshared) = Rc::get_mut(&mut current) {
                core::mem::replace(unshared, items)
            } else {
                let shared = core::mem::replace(&mut *current, Rc::new(items));
                Rc::unwrap_or_clone(shared)
            }
        };
        let watched = !self.state.watchers.is_empty();
        let has_slots = self.state.has_slots();
        if watched || has_slots {
            let change = {
                let current = self.state.items.borrow();
                #[cfg(debug_assertions)]
                warn_on_duplicates(&current);
                diff(&previous, &current, |_, item| item.id(), PartialEq::eq)
            };
            if has_slots {
                for range in change.removals() {
                    for item in &previous[range] {
                        self.state.detach_if_absent(item);
                    }
                }
                for range in change.insertions() {
                    self.state.on_inserted_range(range);
                }
                for range in change.updates() {
                    for index in range {
                        self.state.notify_slot_at(index);
                    }
                }
            }
            if watched {
                self.notify_with_metadata(change, metadata);
            }
        }
        previous
    }

    /// Runs `f` on the items, copying them first only if a snapshot is still
    /// shared (watchers only borrow the items, so normally none is: a copy
    /// happens only when a mutation runs re-entrantly during a notification).
    fn edit<R>(&self, f: impl FnOnce(&mut Vec<T>) -> R) -> R
    where
        T: Clone,
    {
        #[cfg(debug_assertions)]
        self.warn_if_reentrant();
        let mut items = self.state.items.borrow_mut();
        f(Rc::make_mut(&mut items))
    }

    /// The item at `index` was replaced by one with a different id.
    fn reidentified(index: usize) -> CollectionChange {
        CollectionChange::from_edits([
            Edit::Remove(index..index + 1),
            Edit::Insert(index..index + 1),
        ])
    }

    /// Warns, in debug builds, about a mutation made while this list is
    /// notifying its watchers.
    #[cfg(debug_assertions)]
    fn warn_if_reentrant(&self) {
        if self.state.notifying.get() > 0 {
            log::warn!(
                "nami: a BindingList was mutated from inside one of its own watchers or a \
                 `with_range` callback; this copies every item and queues its \
                 notification behind the running one. Mutate it outside the \
                 callback instead"
            );
        }
    }

    fn notify(&self, change: CollectionChange) {
        self.notify_with_metadata(change, Metadata::new());
    }

    /// Notifies watchers of `change` — or, inside a batch, composes it
    /// into the pending change the flush delivers once.
    fn notify_with_metadata(&self, change: CollectionChange, metadata: Metadata) {
        if change.is_empty() || self.state.watchers.is_empty() {
            return;
        }
        #[cfg(feature = "batch")]
        if crate::batch::is_open() {
            self.record(&change, metadata);
            return;
        }
        self.state.deliver(change, metadata);
    }

    /// Inside a batch: pushes `change` onto the pending composition and
    /// registers the list in the batch's pending list at the first one.
    ///
    /// `change` is indexed against the already-mutated items, so the log
    /// must start from the length before it — which the change's own
    /// edits reconstruct: `len + removed - inserted`.
    #[cfg(feature = "batch")]
    fn record(&self, change: &CollectionChange, metadata: Metadata) {
        let mut slot = self.state.batched.borrow_mut();
        let first = slot.is_none();
        let batched = slot.get_or_insert_with(|| {
            let inserted: usize = change.insertions().map(|range| range.len()).sum();
            let removed: usize = change.removals().map(|range| range.len()).sum();
            Batched {
                log: ChangeLog::new(self.state.items.borrow().len() + removed - inserted),
                metadata: Metadata::new(),
            }
        });
        batched.log.push(change);
        batched.metadata = core::mem::take(&mut batched.metadata).merge(metadata);
        drop(slot);
        if first {
            crate::batch::pending_push(self.state.clone());
        }
    }
}

impl<T: 'static> BindingListInner<T> {
    /// Hands watchers the current snapshot (a refcount, not a copy) and
    /// `change`; the caller has already checked the change is not empty
    /// and watchers are registered.
    ///
    /// The delivery closure owns `change` so the registry can queue the
    /// delivery if a watcher triggers this notify while a round is running
    /// (see [`WatcherRegistry::notify_with`]).
    fn deliver(&self, change: CollectionChange, metadata: Metadata) {
        let snapshot = Rc::clone(&self.items.borrow());
        #[cfg(debug_assertions)]
        let _notifying = NotifyingScope::enter(&self.notifying);
        self.watchers
            .notify_with(Context::new(snapshot, metadata), move |watcher, context| {
                watcher(context, &change);
            });
    }
}

#[cfg(feature = "batch")]
impl<T: 'static> BindingListInner<T> {
    /// Before a watcher registers mid-batch: delivers the change held back
    /// so far to the watchers already registered and restarts the log at
    /// the current length. The list keeps its mark, and with it its entry
    /// in the batch's pending list, so changes made after the registration
    /// are still composed and flushed at the end of the batch.
    fn deliver_held_back(&self) {
        let held_back = {
            let mut slot = self.batched.borrow_mut();
            let Some(batched) = slot.as_mut() else {
                return;
            };
            let restarted = Batched {
                log: ChangeLog::new(self.items.borrow().len()),
                metadata: Metadata::new(),
            };
            core::mem::replace(batched, restarted)
        };
        let change = held_back.log.finish();
        if change.is_empty() || self.watchers.is_empty() {
            return;
        }
        self.deliver(change, held_back.metadata);
    }
}

#[cfg(feature = "batch")]
impl<T: 'static> crate::batch::Flush for BindingListInner<T> {
    /// Drops the composed change — a discarded batch never notifies.
    fn unmark(&self) {
        self.batched.borrow_mut().take();
    }

    /// The batch's coalesced list notification: the composition of every
    /// change it recorded, against the final snapshot — or nothing when
    /// the changes cancelled out.
    fn flush(&self) {
        let Some(batched) = self.batched.borrow_mut().take() else {
            return;
        };
        let change = batched.log.finish();
        if change.is_empty() || self.watchers.is_empty() {
            return;
        }
        self.deliver(change, batched.metadata);
    }
}

/// Counts a running notification for the whole scope, even if a watcher
/// panics.
#[cfg(debug_assertions)]
struct NotifyingScope<'a>(&'a Cell<usize>);

#[cfg(debug_assertions)]
impl<'a> NotifyingScope<'a> {
    fn enter(depth: &'a Cell<usize>) -> Self {
        depth.set(depth.get() + 1);
        Self(depth)
    }
}

#[cfg(debug_assertions)]
impl Drop for NotifyingScope<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

/// Warns about a new snapshot that holds several items with the same id.
/// Debug builds only: the check materialises and sorts every id.
#[cfg(debug_assertions)]
fn warn_on_duplicates<T: Identifiable>(items: &[T]) {
    if has_duplicate_ids(items, |_, item| item.id()) {
        log::warn!(
            "nami: a collection holds several items with the same id; they are matched by \
             occurrence, so identical rows may trade places"
        );
    }
}

/// The watched bounds of one registration, shared by its callback and its
/// guard so [`CollectionWatcherGuard::set_bounds`] can move them in place.
struct RangeCell(Cell<(Bound<usize>, Bound<usize>)>);

impl RangeCell {
    fn new(range: &impl RangeBounds<usize>) -> Self {
        Self(Cell::new((
            range.start_bound().cloned(),
            range.end_bound().cloned(),
        )))
    }

    fn resolve(&self, len: usize) -> Range<usize> {
        let (start, end) = self.0.get();
        resolve_range(start, end, len)
    }

    /// Stores new bounds; only later notifications use them.
    fn set(&self, start: Bound<usize>, end: Bound<usize>) {
        self.0.set((start, end));
    }
}

/// One [`BindingList`] watch: its range and the user callback.
struct BindingListWatch<W> {
    range: Rc<RangeCell>,
    watcher: W,
}

/// Guard of a [`BindingList`] watcher; dropping it unregisters the watcher, and
/// [`CollectionWatcherGuard::set_range`] moves its range.
#[must_use]
pub struct BindingListGuard<T: 'static> {
    registration: RegistryGuard<BindingListWatcher<T>>,
    range: Rc<RangeCell>,
}

impl<T> fmt::Debug for BindingListGuard<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("BindingListGuard")
            .field(&self.registration)
            .finish()
    }
}

impl<T: 'static> WatcherGuard for BindingListGuard<T> {}

impl<T: 'static> CollectionWatcherGuard for BindingListGuard<T> {
    fn set_bounds(&self, start: Bound<usize>, end: Bound<usize>) {
        self.range.set(start, end);
    }
}

impl<T: Identifiable + Clone + 'static> Collection for BindingList<T> {
    type Item = T;
    type Id = T::Id;
    type Guard = BindingListGuard<T>;

    fn get_item(&self, index: usize) -> Option<T> {
        Self::get(self, index)
    }

    fn count(&self) -> usize {
        Self::len(self)
    }

    fn with_range<R>(&self, range: impl RangeBounds<usize>, f: impl FnOnce(&[T]) -> R) -> R {
        Self::with_range(self, range, f)
    }

    fn get_id(&self, index: usize) -> Option<T::Id> {
        Self::id(self, index)
    }

    fn watch(
        &self,
        range: impl RangeBounds<usize>,
        watcher: impl Fn(Context<&[T]>, &CollectionChange) + 'static,
    ) -> BindingListGuard<T> {
        let range = Rc::new(RangeCell::new(&range));
        let watch = BindingListWatch {
            range: Rc::clone(&range),
            watcher,
        };
        let callback: Rc<BindingListWatcher<T>> = Rc::new({
            move |context: Context<Rc<Vec<T>>>, change: &CollectionChange| {
                let range = watch.range.resolve(context.value().len());
                let (items, metadata) = context.into_parts();
                (watch.watcher)(Context::new(&items[range], metadata), change);
            }
        });
        #[cfg(feature = "batch")]
        self.state.deliver_held_back();
        BindingListGuard {
            registration: self.state.watchers.insert_as_guard(callback),
            range,
        }
    }
}

impl<T: Identifiable + 'static> BindingListInner<T> {
    fn has_slots(&self) -> bool {
        self.slots.borrow().as_ref().is_some_and(|boxed| {
            boxed
                .downcast_ref::<BTreeMap<T::Id, Weak<ElementSlot<T>>>>()
                .is_some_and(|map| !map.is_empty())
        })
    }

    fn live_slot(&self, id: &T::Id) -> Option<Rc<ElementSlot<T>>> {
        let slots = self.slots.borrow();
        let map = slots
            .as_ref()?
            .downcast_ref::<BTreeMap<T::Id, Weak<ElementSlot<T>>>>()?;
        map.get(id).and_then(Weak::upgrade)
    }

    fn detach_all_from(&self, previous: &Rc<Vec<T>>) {
        if !self.has_slots() {
            return;
        }
        let live: Vec<Rc<ElementSlot<T>>> = {
            let slots = self.slots.borrow();
            let Some(map) = slots
                .as_ref()
                .and_then(|any| any.downcast_ref::<BTreeMap<T::Id, Weak<ElementSlot<T>>>>())
            else {
                return;
            };
            map.values().filter_map(Weak::upgrade).collect()
        };
        for slot in live {
            if slot.detached.borrow().is_none()
                && let Some(index) = slot.locate(previous)
            {
                *slot.detached.borrow_mut() = Some(DetachedItem::Slice {
                    items: Rc::clone(previous),
                    index,
                });
            }
        }
    }
}

impl<T: Identifiable + Clone + 'static> BindingListInner<T> {
    fn get_or_create_slot(self: &Rc<Self>, id: T::Id, index_hint: usize) -> Rc<ElementSlot<T>> {
        let mut slots = self.slots.borrow_mut();
        let map = slots
            .get_or_insert_with(|| Box::new(BTreeMap::<T::Id, Weak<ElementSlot<T>>>::new()))
            .downcast_mut::<BTreeMap<T::Id, Weak<ElementSlot<T>>>>()
            .expect("slot table type matches BindingListInner<T>");
        if let Some(existing) = map.get(&id).and_then(Weak::upgrade) {
            existing.index_hint.set(index_hint);
            return existing;
        }
        let slot = Rc::new_cyclic(|weak| {
            let origin =
                Origin::capture::<ElementBinding<T>>(SignalIdentity::from_ptr(weak.as_ptr()));
            ElementSlot {
                list: Rc::clone(self),
                id: id.clone(),
                index_hint: Cell::new(index_hint),
                detached: RefCell::new(None),
                watchers: WatcherRegistry::with_origin(origin),
                #[cfg(feature = "batch")]
                dirty: RefCell::new(None),
            }
        });
        map.insert(id, Rc::downgrade(&slot));
        slot
    }

    fn binding_for_id(self: &Rc<Self>, id: T::Id, index_hint: usize) -> Binding<T> {
        let slot = self.get_or_create_slot(id, index_hint);
        Binding::from_field_binding(ElementBinding { slot })
    }

    fn detach_if_absent(&self, item: &T) {
        if !self.has_slots() {
            return;
        }
        let id = item.id();
        let Some(slot) = self.live_slot(&id) else {
            return;
        };
        let still_present = self.items.borrow().iter().any(|entry| entry.id() == id);
        if !still_present {
            *slot.detached.borrow_mut() = Some(DetachedItem::Owned(Rc::new(item.clone())));
        }
    }

    fn detach_id_if_absent(&self, id: &T::Id, fallback: T) {
        if !self.has_slots() {
            return;
        }
        let Some(slot) = self.live_slot(id) else {
            return;
        };
        let still_present = self.items.borrow().iter().any(|entry| entry.id() == *id);
        if !still_present {
            *slot.detached.borrow_mut() = Some(DetachedItem::Owned(Rc::new(fallback)));
        }
    }

    fn notify_slot_at(&self, index: usize) {
        if !self.has_slots() {
            return;
        }
        let (id, snapshot) = {
            let items = Rc::clone(&self.items.borrow());
            let id = items[index].id();
            (id, ElementSnapshot::Live { items, index })
        };
        if let Some(slot) = self.live_slot(&id) {
            slot.index_hint.set(index);
            slot.detached.borrow_mut().take();
            slot.notify_snapshot(snapshot, FieldPath::ROOT);
        }
    }

    fn on_inserted_range(&self, range: Range<usize>) {
        if !self.has_slots() || range.is_empty() {
            return;
        }
        let items = Rc::clone(&self.items.borrow());
        for index in range {
            let id = items[index].id();
            if let Some(slot) = self.live_slot(&id) {
                let was_detached = slot.detached.borrow_mut().take().is_some();
                slot.index_hint.set(index);
                if was_detached {
                    slot.notify_snapshot(
                        ElementSnapshot::Live {
                            items: Rc::clone(&items),
                            index,
                        },
                        FieldPath::ROOT,
                    );
                }
            }
        }
    }
}

/// Strips in-place content [`Edit::Update`] entries from a [`CollectionChange`],
/// leaving only structural edits (`Remove`, `Insert`, `Move`).
fn strip_updates(change: &CollectionChange) -> CollectionChange {
    CollectionChange::from_edits(
        change
            .edits()
            .iter()
            .filter(|edit| !matches!(edit, Edit::Update(_)))
            .cloned(),
    )
}

/// Snapshot of a single element handed to per-element watchers without cloning
/// `T` or sibling items.
#[derive(Clone)]
enum ElementSnapshot<T> {
    Live { items: Rc<Vec<T>>, index: usize },
    Detached(Rc<T>),
}

impl<T> ElementSnapshot<T> {
    fn as_ref(&self) -> &T {
        match self {
            Self::Live { items, index } => &items[*index],
            Self::Detached(value) => value,
        }
    }
}

/// Last known value retained by an [`ElementSlot`] after its item is removed
/// from the backing [`BindingList`] while a [`Binding<T>`] handle still exists.
enum DetachedItem<T> {
    Owned(Rc<T>),
    Slice { items: Rc<Vec<T>>, index: usize },
}

impl<T> DetachedItem<T> {
    fn to_snapshot(&self) -> ElementSnapshot<T> {
        match self {
            Self::Owned(value) => ElementSnapshot::Detached(Rc::clone(value)),
            Self::Slice { items, index } => ElementSnapshot::Live {
                items: Rc::clone(items),
                index: *index,
            },
        }
    }

    fn make_mut(&mut self) -> &mut T
    where
        T: Clone,
    {
        if let Self::Slice { items, index } = self {
            *self = Self::Owned(Rc::new(items[*index].clone()));
        }
        match self {
            Self::Owned(value) => Rc::make_mut(value),
            Self::Slice { .. } => unreachable!("converted to Owned above"),
        }
    }
}

type ElementWatcher<T> = dyn Fn(Context<ElementSnapshot<T>>, &ChangedFields);

struct ElementSlot<T: Identifiable + 'static> {
    list: Rc<BindingListInner<T>>,
    id: T::Id,
    index_hint: Cell<usize>,
    detached: RefCell<Option<DetachedItem<T>>>,
    watchers: WatcherRegistry<ElementWatcher<T>>,
    #[cfg(feature = "batch")]
    dirty: RefCell<Option<ChangedFields>>,
}

impl<T: Identifiable + 'static> Drop for ElementSlot<T> {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.list.slots.try_borrow_mut()
            && let Some(map) = slots
                .as_mut()
                .and_then(|any| any.downcast_mut::<BTreeMap<T::Id, Weak<Self>>>())
            && map
                .get(&self.id)
                .is_some_and(|weak| weak.strong_count() == 0)
        {
            map.remove(&self.id);
        }
    }
}

impl<T: Identifiable + 'static> ElementSlot<T> {
    fn locate(&self, items: &[T]) -> Option<usize> {
        let hint = self.index_hint.get();
        if items.get(hint).is_some_and(|item| item.id() == self.id) {
            return Some(hint);
        }
        let pos = items.iter().position(|item| item.id() == self.id)?;
        self.index_hint.set(pos);
        Some(pos)
    }

    fn with_ref<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let items = Rc::clone(&self.list.items.borrow());
        if let Some(index) = self.locate(&items) {
            #[cfg(debug_assertions)]
            let _lending = NotifyingScope::enter(&self.list.notifying);
            return f(&items[index]);
        }
        drop(items);
        let snapshot = self
            .detached
            .borrow()
            .as_ref()
            .expect("detached element binding must retain its last value")
            .to_snapshot();
        f(snapshot.as_ref())
    }
}

impl<T: Identifiable + Clone + 'static> ElementSlot<T> {
    fn snapshot(&self) -> T {
        let items = self.list.items.borrow();
        if let Some(index) = self.locate(&items) {
            return items[index].clone();
        }
        drop(items);
        self.detached
            .borrow()
            .as_ref()
            .expect("detached element binding must retain its last value")
            .to_snapshot()
            .as_ref()
            .clone()
    }

    fn notify_snapshot(self: &Rc<Self>, snapshot: ElementSnapshot<T>, path: FieldPath) {
        if self.watchers.is_empty() {
            return;
        }
        #[cfg(feature = "batch")]
        if crate::batch::is_open() {
            self.mark_dirty(path);
            return;
        }
        let changed = ChangedFields::from_path(path);
        self.watchers.notify_with(
            Context::new(snapshot, Metadata::new()),
            move |watcher, ctx| watcher(ctx, &changed),
        );
    }

    #[cfg(feature = "batch")]
    fn mark_dirty(self: &Rc<Self>, path: FieldPath) {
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
        if first {
            let entry: Rc<Self> = Rc::clone(self);
            crate::batch::pending_push(entry);
        }
    }

    fn with_mut_at(self: &Rc<Self>, path: FieldPath, f: impl FnOnce(&mut T)) {
        let list = BindingList {
            state: Rc::clone(&self.list),
        };
        let index = {
            let items = self.list.items.borrow();
            self.locate(&items)
        };
        if let Some(index) = index {
            let mut f = Some(f);
            let reidentified = list.edit(|items| {
                let item = &mut items[index];
                let before = item.id();
                (f.take().expect("called once"))(item);
                if before == item.id() {
                    None
                } else {
                    Some(item.clone())
                }
            });
            if let Some(fallback) = reidentified {
                self.list.detach_id_if_absent(&self.id, fallback);
                self.list.on_inserted_range(index..index + 1);
                list.notify(BindingList::<T>::reidentified(index));
            } else {
                let snapshot = ElementSnapshot::Live {
                    items: Rc::clone(&self.list.items.borrow()),
                    index,
                };
                list.notify(CollectionChange::updated(index..index + 1));
                self.notify_snapshot(snapshot, path);
            }
        } else {
            let snapshot = {
                let mut detached = self.detached.borrow_mut();
                let entry = detached
                    .as_mut()
                    .expect("detached element binding must retain its last value");
                f(entry.make_mut());
                entry.to_snapshot()
            };
            self.notify_snapshot(snapshot, path);
        }
    }

    fn watch(&self, watcher: impl Fn(Context<T>) + 'static) -> BoxWatcherGuard {
        let callback: Rc<ElementWatcher<T>> = Rc::new(
            move |ctx: Context<ElementSnapshot<T>>, _changed: &ChangedFields| {
                let (snapshot, metadata) = ctx.into_parts();
                watcher(Context::new(snapshot.as_ref().clone(), metadata));
            },
        );
        Box::new(self.watchers.insert_as_guard(callback))
    }

    fn watch_ref_at(&self, path: FieldPath, watcher: RefWatcher<T>) -> BoxWatcherGuard {
        let callback: Rc<ElementWatcher<T>> = Rc::new(
            move |ctx: Context<ElementSnapshot<T>>, changed: &ChangedFields| {
                if !changed.overlaps(path.as_slice()) {
                    return;
                }
                let (snapshot, metadata) = ctx.into_parts();
                watcher(snapshot.as_ref(), metadata);
            },
        );
        Box::new(self.watchers.insert_as_guard(callback))
    }
}

#[cfg(feature = "batch")]
impl<T: Identifiable + Clone + 'static> crate::batch::Flush for ElementSlot<T> {
    fn unmark(&self) {
        self.dirty.borrow_mut().take();
    }

    fn flush(&self) {
        let Some(changed) = self.dirty.borrow_mut().take() else {
            return;
        };
        if self.watchers.is_empty() {
            return;
        }
        let snapshot = {
            let items = Rc::clone(&self.list.items.borrow());
            if let Some(index) = self.locate(&items) {
                ElementSnapshot::Live { items, index }
            } else if let Some(detached) = self.detached.borrow().as_ref() {
                detached.to_snapshot()
            } else {
                return;
            }
        };
        self.watchers.notify_with(
            Context::new(snapshot, Metadata::new()),
            move |watcher, ctx| watcher(ctx, &changed),
        );
    }
}

struct ElementBinding<T: Identifiable + 'static> {
    slot: Rc<ElementSlot<T>>,
}

impl<T: Identifiable + 'static> Clone for ElementBinding<T> {
    fn clone(&self) -> Self {
        Self {
            slot: Rc::clone(&self.slot),
        }
    }
}

impl<T: Identifiable + Clone + 'static> Signal for ElementBinding<T> {
    type Output = T;
    type Guard = BoxWatcherGuard;

    fn snapshot(&self) -> Self::Output {
        self.slot.snapshot()
    }

    fn with_ref<R>(&self, f: impl FnOnce(&Self::Output) -> R) -> R {
        self.slot.with_ref(f)
    }

    fn identity(&self) -> Option<SignalIdentity> {
        Some(SignalIdentity::from_rc(&self.slot))
    }

    fn watch(&self, watcher: impl Fn(Context<Self::Output>) + 'static) -> Self::Guard {
        self.slot.watch(watcher)
    }
}

impl<T: Identifiable + Clone + 'static> CustomBinding for ElementBinding<T> {
    fn set(&self, value: Self::Output) {
        self.slot.with_mut_at(FieldPath::ROOT, |slot| *slot = value);
    }
}

impl<T: Identifiable + Clone + 'static> FieldBinding for ElementBinding<T> {
    fn with_mut_field(&self, path: FieldPath, f: Mutate<'_, Self::Output>) {
        self.slot.with_mut_at(path, f);
    }

    fn watch_ref_field(
        &self,
        path: FieldPath,
        watcher: RefWatcher<Self::Output>,
    ) -> BoxWatcherGuard {
        self.slot.watch_ref_at(path, watcher)
    }
}

/// A reactive collection view over a [`BindingList<T>`] yielding one two-way
/// [`Binding<T>`] per element, tracked by [`Identifiable::Id`].
///
/// Created by [`BindingList::bindings`]. Writing through a yielded [`Binding<T>`]
/// mutates the element in place and notifies only that element's watchers (and
/// its projected fields) without emitting a structural update on
/// `ElementBindings`. Structural edits on the backing [`BindingList`] propagate
/// through [`Collection::watch`] with stable item identities.
pub struct ElementBindings<T> {
    list: BindingList<T>,
}

impl<T: fmt::Debug> fmt::Debug for ElementBindings<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ElementBindings").field(&self.list).finish()
    }
}

impl<T> Clone for ElementBindings<T> {
    fn clone(&self) -> Self {
        Self {
            list: self.list.clone(),
        }
    }
}

impl<T: Identifiable + Clone + 'static> ElementBindings<T> {
    /// Returns the number of elements in the backing list.
    #[must_use]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Returns `true` if the backing list is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Returns a two-way [`Binding<T>`] to the element at `index`, or `None` if
    /// out of bounds.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<Binding<T>> {
        let id = self.list.id(index)?;
        Some(self.list.state.binding_for_id(id, index))
    }

    /// Returns the id of the element at `index`, or `None` if out of bounds.
    #[must_use]
    pub fn id(&self, index: usize) -> Option<T::Id> {
        self.list.id(index)
    }
}

/// Guard of a [`ElementBindings`] watcher; dropping it unregisters the
/// watcher, and [`CollectionWatcherGuard::set_range`] moves its range.
#[must_use]
pub struct ElementBindingsGuard<T: 'static> {
    inner: BindingListGuard<T>,
}

impl<T> fmt::Debug for ElementBindingsGuard<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ElementBindingsGuard")
            .field(&self.inner)
            .finish()
    }
}

impl<T: 'static> WatcherGuard for ElementBindingsGuard<T> {}

impl<T: 'static> CollectionWatcherGuard for ElementBindingsGuard<T> {
    fn set_bounds(&self, start: Bound<usize>, end: Bound<usize>) {
        self.inner.set_bounds(start, end);
    }
}

impl<T: Identifiable + Clone + 'static> Collection for ElementBindings<T> {
    type Item = Binding<T>;
    type Id = T::Id;
    type Guard = ElementBindingsGuard<T>;

    fn get_item(&self, index: usize) -> Option<Binding<T>> {
        Self::get(self, index)
    }

    fn count(&self) -> usize {
        Self::len(self)
    }

    fn with_range<R>(
        &self,
        range: impl RangeBounds<usize>,
        f: impl FnOnce(&[Binding<T>]) -> R,
    ) -> R {
        let bindings: Vec<Binding<T>> = {
            let items = self.list.state.items.borrow();
            let clamped = clamp_range(&range, items.len());
            clamped
                .map(|index| self.list.state.binding_for_id(items[index].id(), index))
                .collect()
        };
        f(&bindings)
    }

    fn get_id(&self, index: usize) -> Option<T::Id> {
        Self::id(self, index)
    }

    fn watch(
        &self,
        range: impl RangeBounds<usize>,
        watcher: impl Fn(Context<&[Binding<T>]>, &CollectionChange) + 'static,
    ) -> Self::Guard {
        let range_cell = Rc::new(RangeCell::new(&range));
        let state = Rc::clone(&self.list.state);
        let watch_range = Rc::clone(&range_cell);
        let callback: Rc<BindingListWatcher<T>> = Rc::new(
            move |context: Context<Rc<Vec<T>>>, change: &CollectionChange| {
                let structural = strip_updates(change);
                if structural.is_empty() {
                    return;
                }
                let resolved = watch_range.resolve(context.value().len());
                let bindings: Vec<Binding<T>> = resolved
                    .map(|index| state.binding_for_id(context.value()[index].id(), index))
                    .collect();
                let (_items, metadata) = context.into_parts();
                watcher(Context::new(&bindings, metadata), &structural);
            },
        );
        #[cfg(feature = "batch")]
        self.list.state.deliver_held_back();
        ElementBindingsGuard {
            inner: BindingListGuard {
                registration: self.list.state.watchers.insert_as_guard(callback),
                range: range_cell,
            },
        }
    }
}

impl<T: Identifiable + 'static> Default for BindingList<T> {
    #[track_caller]
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Identifiable + 'static> From<Vec<T>> for BindingList<T> {
    #[track_caller]
    fn from(items: Vec<T>) -> Self {
        Self::from_vec(items)
    }
}

impl<T: Identifiable + 'static> FromIterator<T> for BindingList<T> {
    #[track_caller]
    fn from_iter<It: IntoIterator<Item = T>>(iter: It) -> Self {
        Self::from_vec(iter.into_iter().collect())
    }
}

/// Iterates the items, without cloning them when this is the last handle to
/// the list.
impl<T: Clone + 'static> IntoIterator for BindingList<T> {
    type Item = T;
    type IntoIter = alloc::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        match Rc::try_unwrap(self.state) {
            Ok(state) => Rc::unwrap_or_clone(state.items.into_inner()).into_iter(),
            Err(state) => state.items.borrow().as_ref().clone().into_iter(),
        }
    }
}

/// Iterates a snapshot of the items; see [`BindingList::iter`].
impl<T: Identifiable + Clone + 'static> IntoIterator for &BindingList<T> {
    type Item = T;
    type IntoIter = alloc::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.snapshot().into_iter()
    }
}

/// Adapts a signal of vector snapshots into a reactive collection.
///
/// Every new snapshot is aligned with the previous one by id, so watchers
/// receive the same insertions, removals, moves and updates a [`BindingList`]
/// reports for [`BindingList::replace`].
#[derive(Debug, Clone)]
pub struct SignalCollection<S> {
    signal: S,
}

impl<S> SignalCollection<S> {
    /// Creates a collection backed by vector snapshots from `signal`; items
    /// are identified by [`Identifiable::id`].
    pub const fn new(signal: S) -> Self {
        Self { signal }
    }
}

/// Per-watcher state of a [`SignalCollection`] watch.
struct SignalWatch<T, W> {
    range: Rc<RangeCell>,
    watcher: W,
    /// The snapshot the last change was computed against.
    previous: RefCell<Rc<Vec<T>>>,
}

impl<T, W> SignalWatch<T, W>
where
    T: Identifiable + PartialEq + 'static,
    W: Fn(Context<&[T]>, &CollectionChange),
{
    fn deliver(&self, context: Context<Vec<T>>) {
        let context = context.map(Rc::new);
        let current = Rc::clone(context.value());
        let range = self.range.resolve(current.len());
        let previous = self.previous.replace(Rc::clone(&current));
        #[cfg(debug_assertions)]
        warn_on_duplicates(&current);
        let change = diff(&previous, &current, |_, item| item.id(), PartialEq::eq);
        // Only an actual change is reported.
        if change.is_empty() {
            return;
        }
        let (items, metadata) = context.into_parts();
        (self.watcher)(Context::new(&items[range], metadata), &change);
    }
}

/// Guard of a [`SignalCollection`] watcher: holds the signal's guard `G` and
/// can move the watched range.
#[must_use]
pub struct SignalCollectionGuard<G> {
    guard: G,
    range: Rc<RangeCell>,
}

impl<G: fmt::Debug> fmt::Debug for SignalCollectionGuard<G> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SignalCollectionGuard")
            .field(&self.guard)
            .finish_non_exhaustive()
    }
}

impl<G: WatcherGuard> WatcherGuard for SignalCollectionGuard<G> {}

impl<G: WatcherGuard> CollectionWatcherGuard for SignalCollectionGuard<G> {
    fn set_bounds(&self, start: Bound<usize>, end: Bound<usize>) {
        self.range.set(start, end);
    }
}

impl<S, T> Collection for SignalCollection<S>
where
    S: Signal<Output = Vec<T>> + Clone,
    T: Identifiable + Clone + PartialEq + 'static,
{
    type Item = T;
    type Id = T::Id;
    type Guard = SignalCollectionGuard<S::Guard>;

    fn get_item(&self, index: usize) -> Option<T> {
        self.signal.with_ref(|items| items.get(index).cloned())
    }

    fn count(&self) -> usize {
        self.signal.with_ref(Vec::len)
    }

    /// Lends the range of the signal's value through [`Signal::with_ref`]:
    /// zero-copy for constant, container and forwarding signals, one
    /// snapshot otherwise.
    fn with_range<R>(&self, range: impl RangeBounds<usize>, f: impl FnOnce(&[T]) -> R) -> R {
        self.signal
            .with_ref(|items| f(&items[clamp_range(&range, items.len())]))
    }

    fn get_id(&self, index: usize) -> Option<T::Id> {
        self.signal.with_ref(|items| items.get(index).map(T::id))
    }

    fn watch(
        &self,
        range: impl RangeBounds<usize>,
        watcher: impl Fn(Context<&[T]>, &CollectionChange) + 'static,
    ) -> Self::Guard {
        let range = Rc::new(RangeCell::new(&range));
        // Changes are computed against the contents at subscription time;
        // nothing is delivered until they change.
        let state = SignalWatch {
            range: Rc::clone(&range),
            watcher,
            previous: RefCell::new(Rc::new(self.signal.snapshot())),
        };
        let guard = self.signal.watch(move |context| state.deliver(context));
        SignalCollectionGuard { guard, range }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{
        string::{String, ToString},
        vec,
    };
    use core::cell::RefCell;

    /// Records every change a watcher of `collection` receives.
    fn record<C: Collection>(collection: &C) -> (Rc<RefCell<Vec<CollectionChange>>>, C::Guard) {
        let changes = Rc::new(RefCell::new(Vec::new()));
        let guard = collection.watch(.., {
            let changes = changes.clone();
            move |_items, change| changes.borrow_mut().push(change.clone())
        });
        (changes, guard)
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Row {
        id: u32,
        text: &'static str,
    }

    impl Identifiable for Row {
        type Id = u32;

        fn id(&self) -> u32 {
            self.id
        }
    }

    const fn row(id: u32, text: &'static str) -> Row {
        Row { id, text }
    }

    fn rows(items: Vec<Row>) -> BindingList<Row> {
        BindingList::from(items)
    }

    /// Value-identified items.
    fn vals<const N: usize>(values: [i32; N]) -> Vec<SelfId<i32>> {
        values.into_iter().map(SelfId::new).collect()
    }

    fn values(list: &BindingList<SelfId<i32>>) -> Vec<i32> {
        list.iter().map(SelfId::into_inner).collect()
    }

    #[test]
    fn reads_need_no_trait_import() {
        // `Collection` is in scope here through `super::*`, so call the
        // inherent methods through a module that does not import it.
        mod reads {
            use crate::SelfId;
            use crate::collection::BindingList;

            pub fn check() {
                let list: BindingList<SelfId<i32>> =
                    [1, 2, 3].into_iter().map(SelfId::new).collect();
                assert_eq!(list.len(), 3);
                assert!(!list.is_empty());
                assert_eq!(list.get(1), Some(SelfId::new(2)));
                assert_eq!(list.get(3), None);
                assert_eq!(list.id(2), Some(3));
                // `Vec::get` keeps its slice meaning in this module.
                let plain = alloc::vec![1, 2, 3];
                assert_eq!(plain.get(1).copied(), Some(2));
            }
        }
        reads::check();
    }

    #[test]
    fn mutations_report_what_they_did() {
        let mut list = rows(vec![row(1, "a"), row(2, "b"), row(3, "c")]);
        let (changes, _guard) = record(&list);

        list.push(row(4, "d"));
        list.insert(0, row(0, "z"));
        let _ = list.remove(2);
        let _ = list.pop();
        let _ = list.set(1, row(1, "A")); // same id: update
        let _ = list.set(1, row(9, "x")); // new id: remove + insert
        list.update(0, |row| row.text = "Z");
        list.update(0, |row| row.id = 7);
        list.extend([row(5, "e"), row(6, "f")]);

        let expected = [
            CollectionChange::inserted(3..4),
            CollectionChange::inserted(0..1),
            CollectionChange::removed(2..3),
            CollectionChange::removed(3..4),
            CollectionChange::updated(1..2),
            CollectionChange::from_edits([Edit::Remove(1..2), Edit::Insert(1..2)]),
            CollectionChange::updated(0..1),
            CollectionChange::from_edits([Edit::Remove(0..1), Edit::Insert(0..1)]),
            CollectionChange::inserted(3..5),
        ];
        assert_eq!(changes.borrow()[..], expected[..]);
    }

    #[test]
    fn clear_and_retain_report_removals() {
        let mut list = BindingList::from(vals([1, 2, 3, 4, 5]));
        let (changes, _guard) = record(&list);

        list.retain(|value| **value % 2 == 1);
        assert_eq!(values(&list), vec![1, 3, 5]);
        list.clear();
        list.clear(); // already empty: no notification

        assert_eq!(
            changes.borrow()[..],
            [
                CollectionChange::from_edits([Edit::Remove(1..2), Edit::Remove(3..4)]),
                CollectionChange::removed(0..3),
            ][..]
        );
    }

    #[test]
    fn sort_reports_moves() {
        let mut list = BindingList::from(vals([1, 2, 3, 0]));
        let (changes, _guard) = record(&list);

        list.sort();

        assert_eq!(values(&list), vec![0, 1, 2, 3]);
        assert_eq!(changes.borrow()[0], CollectionChange::moved(3, 0));
    }

    #[test]
    fn replace_aligns_by_id() {
        let mut list = rows(vec![row(1, "a"), row(2, "b"), row(3, "c")]);
        let (changes, _guard) = record(&list);

        // Front insertion: one insert, nothing else.
        let _ = list.replace(vec![row(0, "z"), row(1, "a"), row(2, "b"), row(3, "c")]);
        // Reorder: one move.
        let _ = list.replace(vec![row(0, "z"), row(3, "c"), row(1, "a"), row(2, "b")]);
        // Removal plus content change of a survivor.
        let _ = list.replace(vec![row(0, "z"), row(1, "A"), row(2, "b")]);
        // Identical contents: no notification.
        let _ = list.replace(vec![row(0, "z"), row(1, "A"), row(2, "b")]);

        assert_eq!(
            changes.borrow()[..],
            [
                CollectionChange::inserted(0..1),
                CollectionChange::moved(3, 1),
                CollectionChange::from_edits([Edit::Remove(1..2), Edit::Update(1..2)]),
            ][..]
        );
    }

    #[test]
    fn duplicate_ids_never_panic() {
        let mut list: BindingList<SelfId<String>> = BindingList::new();
        list.extend(["buy milk", "buy milk"].map(|s| SelfId::new(s.to_string())));
        let (changes, _guard) = record(&list);

        let _ = list.replace(
            ["call mom", "buy milk", "buy milk", "buy milk"]
                .map(|s| SelfId::new(s.to_string()))
                .into(),
        );

        // The trailing "buy milk" rows match the old ones by occurrence.
        assert_eq!(changes.borrow()[0], CollectionChange::inserted(0..2));
    }

    #[test]
    fn self_id_lists_align_by_value() {
        let mut list: BindingList<SelfId<String>> = ["a", "b", "c"]
            .map(|s| s.to_string().self_id())
            .into_iter()
            .collect();
        assert_eq!(list.id(1).as_deref(), Some("b"));
        let (changes, _guard) = record(&list);

        let _ = list.replace(["c", "a", "b"].map(|s| s.to_string().self_id()).into());
        let _ = list.replace(["c", "b"].map(|s| s.to_string().self_id()).into());

        assert_eq!(
            changes.borrow()[..],
            [
                CollectionChange::moved(2, 0),
                CollectionChange::removed(1..2),
            ][..]
        );
    }

    #[test]
    fn use_id_lists_align_by_key() {
        let key: fn(&(u32, &'static str)) -> u32 = |pair| pair.0;
        let mut list: BindingList<UseId<(u32, &'static str), _>> = [(1, "a"), (2, "b")]
            .map(|pair| pair.use_id(key))
            .into_iter()
            .collect();
        assert_eq!(list.id(1), Some(2));
        let (changes, _guard) = record(&list);

        let _ = list.replace([(2, "B"), (1, "a")].map(|pair| pair.use_id(key)).into());

        assert_eq!(
            changes.borrow()[0],
            CollectionChange::from_edits([Edit::Move { from: 1, to: 0 }, Edit::Update(0..1)])
        );
    }

    #[test]
    fn notifications_carry_no_metadata_unless_given() {
        let mut list = rows(vec![row(1, "a")]);
        let metadata_seen = Rc::new(RefCell::new(Vec::new()));
        let _guard = list.watch(.., {
            let metadata_seen = metadata_seen.clone();
            move |items, _change| {
                metadata_seen
                    .borrow_mut()
                    .push(items.metadata().try_get::<&'static str>());
            }
        });

        list.push(row(2, "b"));
        let _ = list.replace_with_metadata(
            vec![row(2, "b"), row(1, "a")],
            Metadata::new().with("animated"),
        );

        assert_eq!(*metadata_seen.borrow(), vec![None, Some("animated")]);
    }

    #[test]
    fn watchers_see_each_state_and_clone_what_they_keep() {
        let mut list = BindingList::from(vals([1, 2]));
        let retained = Rc::new(RefCell::new(Vec::new()));
        let _guard = list.watch(.., {
            let retained = retained.clone();
            move |items: Context<&[SelfId<i32>]>, _change| {
                retained.borrow_mut().push(items.value().to_vec());
            }
        });

        list.push(SelfId::new(3));
        list.push(SelfId::new(4));

        let retained = retained.borrow();
        assert_eq!(*retained, [vals([1, 2, 3]), vals([1, 2, 3, 4])]);
    }

    #[test]
    fn ranged_watchers_get_their_slice_and_collection_wide_changes() {
        let mut list = BindingList::from(vals([0, 1, 2, 3, 4]));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _guard = list.watch(2..4, {
            let seen = seen.clone();
            move |items: Context<&[SelfId<i32>]>, change: &CollectionChange| {
                let items: &[SelfId<i32>] = items.into_value();
                let len: usize = items.len();
                seen.borrow_mut()
                    .push((len, items.to_vec(), change.clone()));
            }
        });

        list.push(SelfId::new(5));

        assert_eq!(
            *seen.borrow(),
            vec![(2, vals([2, 3]), CollectionChange::inserted(5..6)),]
        );
    }

    #[test]
    fn range_bounds_resolve_and_clamp() {
        use Bound::{Excluded, Included, Unbounded};

        // Watches `range` of a fresh `0..5` list, then appends `5`.
        let first = |range: (Bound<usize>, Bound<usize>)| {
            let mut list = BindingList::from(vals([0, 1, 2, 3, 4]));
            let seen = Rc::new(RefCell::new(Vec::new()));
            let _guard = list.watch(range, {
                let seen = seen.clone();
                move |items, _change| {
                    *seen.borrow_mut() = items.value().iter().map(|v| **v).collect();
                }
            });
            assert!(seen.borrow().is_empty(), "watch delivers nothing up front");
            list.push(SelfId::new(5));
            seen.take()
        };
        assert_eq!(first((Included(1), Included(3))), vec![1, 2, 3]);
        assert_eq!(first((Included(2), Unbounded)), vec![2, 3, 4, 5]);
        assert_eq!(first((Unbounded, Excluded(3))), vec![0, 1, 2]);
        assert_eq!(first((Unbounded, Unbounded)), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(first((Included(10), Excluded(20))), Vec::<i32>::new());
        assert_eq!(first((Included(2), Excluded(2))), Vec::<i32>::new());
    }

    #[test]
    fn dropping_the_guard_stops_notifications() {
        let mut list: BindingList<SelfId<i32>> = BindingList::new();
        let (changes, guard) = record(&list);
        list.push(SelfId::new(1));
        drop(guard);
        list.push(SelfId::new(2));
        assert_eq!(changes.borrow().len(), 1);
    }

    #[test]
    fn clones_share_the_list() {
        let mut a = BindingList::from(vals([1, 2, 3]));
        let b = a.clone();
        a.push(SelfId::new(4));
        assert_eq!(b.len(), 4);
        assert_eq!(b.get(3), Some(SelfId::new(4)));
        assert_eq!(b.into_iter().collect::<Vec<_>>(), vals([1, 2, 3, 4]));
    }

    #[test]
    fn static_collections_are_silent() {
        let vec = vec![row(10, "a"), row(20, "b")];
        assert_eq!(Collection::count(&vec), 2);
        assert_eq!(Collection::get_item(&vec, 1), Some(row(20, "b")));
        assert_eq!(Collection::get_id(&vec, 1), Some(20));
        let _: () = Collection::watch(&vec, .., |_, _| panic!("a Vec never notifies"));

        let array = [SelfId::new(1), SelfId::new(2)];
        assert_eq!(
            Collection::get_id(&array, 1),
            Some(1),
            "arrays are identified by index"
        );
        let _: () = Collection::watch(&array, .., |_, _| panic!("an array never notifies"));
    }

    #[test]
    fn any_collection_forwards_everything() {
        let mut list = rows(vec![row(4, "a"), row(5, "b")]);
        let any = AnyCollection::new(list.clone());
        assert_eq!(any.count(), 2);
        assert_eq!(any.get_id(1), Some(5));
        assert_eq!(any.get_item(0), Some(row(4, "a")));

        let (changes, _guard) = record(&any);
        let _ = list.replace(vec![row(5, "b"), row(4, "a")]);
        assert_eq!(changes.borrow()[0], CollectionChange::moved(1, 0));
    }

    #[test]
    fn signal_collection_aligns_snapshots_by_id() {
        let values = crate::binding(vals([1, 2, 3]));
        let collection = SignalCollection::new(values.clone());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let _guard = collection.watch(.., {
            let seen = seen.clone();
            move |items, change| {
                seen.borrow_mut()
                    .push((items.value().to_vec(), change.clone()));
            }
        });

        values.set(vals([0, 1, 2, 3]));
        values.set(vals([0, 3, 1, 2]));

        assert_eq!(
            *seen.borrow(),
            vec![
                (vals([0, 1, 2, 3]), CollectionChange::inserted(0..1)),
                (vals([0, 3, 1, 2]), CollectionChange::moved(3, 1)),
            ]
        );
    }

    #[test]
    fn conversions_infer_the_item_type() {
        struct Holder {
            list: BindingList<SelfId<String>>,
        }

        let from = BindingList::from(vec![row(5, "a"), row(6, "b")]);
        assert_eq!(from.id(1), Some(6));

        let collected: BindingList<_> = (0..3).map(SelfId::new).collect();
        assert_eq!(collected.id(2), Some(2));
        assert_eq!(values(&collected), vec![0, 1, 2]);

        let collected = core::iter::once(row(1, "a")).collect::<BindingList<_>>();
        assert_eq!(collected.id(0), Some(1));

        let default: BindingList<Row> = BindingList::default();
        assert!(default.is_empty());

        let mut holder = Holder {
            list: BindingList::new(),
        };
        holder.list.push(SelfId::new("a".into()));
        assert_eq!(holder.list.id(0).as_deref(), Some("a"));
    }

    #[test]
    fn id_does_not_clone_items() {
        use alloc::boxed::Box;
        use core::sync::atomic::{AtomicUsize, Ordering};
        use nami_core::collection::AnyCollection;

        static CLONES: AtomicUsize = AtomicUsize::new(0);

        #[derive(Debug, PartialEq)]
        struct Counted(u32);
        impl Clone for Counted {
            fn clone(&self) -> Self {
                CLONES.fetch_add(1, Ordering::Relaxed);
                Self(self.0)
            }
        }
        impl Identifiable for Counted {
            type Id = u32;
            fn id(&self) -> u32 {
                self.0
            }
        }

        fn check<C: Collection<Item = Counted>>(c: &C, expected: C::Id)
        where
            C::Id: fmt::Debug,
        {
            let before = CLONES.load(Ordering::Relaxed);
            assert_eq!(Collection::get_id(c, 1), Some(expected));
            assert_eq!(Collection::get_id(c, 9), None);
            assert_eq!(CLONES.load(Ordering::Relaxed), before);
        }

        let make = || vec![Counted(1), Counted(2)];
        // Item ids.
        check(&BindingList::from(make()), 2);
        check(&make(), 2);
        check(&AnyCollection::new(BindingList::from(make())), 2);
        check(&Box::new(make()), 2);
        // Index ids.
        check(&[Counted(1), Counted(2)], 1);
        check(&Rc::<[Counted]>::from(make()), 1);
    }

    type Seen = Rc<RefCell<Vec<(Vec<i32>, CollectionChange)>>>;

    /// Watches `range` of `collection`, recording the visible values and the
    /// change of every notification.
    fn record_range<C: Collection<Item = SelfId<i32>>>(
        collection: &C,
        range: Range<usize>,
    ) -> (Seen, C::Guard) {
        let seen: Seen = Rc::new(RefCell::new(Vec::new()));
        let guard = collection.watch(range, {
            let seen = seen.clone();
            move |items, change| {
                let values = items.value().iter().map(|v| **v).collect();
                seen.borrow_mut().push((values, change.clone()));
            }
        });
        (seen, guard)
    }

    fn take(seen: &Seen) -> Vec<(Vec<i32>, CollectionChange)> {
        core::mem::take(&mut *seen.borrow_mut())
    }

    /// Moving the range of any collection of `0..10` never notifies.
    fn check_set_range<C: Collection<Item = SelfId<i32>>>(collection: &C) {
        let (seen, guard) = record_range(collection, 2..6);
        for range in [3..5, 1..7, 3..9, 0..2, 8..100] {
            guard.set_range(range);
            assert_eq!(take(&seen), Vec::new(), "set_range must not notify");
        }
        guard.set_range(8..);
        assert_eq!(take(&seen), Vec::new());
    }

    #[test]
    fn list_set_range() {
        let mut list = BindingList::from(vals([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
        check_set_range(&list);

        // Later mutations are sliced to the new range.
        let (seen, guard) = record_range(&list, 0..3);
        guard.set_range(5..8);
        assert_eq!(take(&seen), Vec::new());
        list.set(6, SelfId::new(60));
        let notified = take(&seen);
        assert_eq!(notified.len(), 1);
        assert_eq!(notified[0].0, [5, 60, 7]);
    }

    #[test]
    fn signal_collection_set_range() {
        let values = crate::binding(vals([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
        check_set_range(&SignalCollection::new(values.clone()));

        let collection = SignalCollection::new(values.clone());
        let (seen, guard) = record_range(&collection, 0..2);
        guard.set_range(4..6);
        assert_eq!(take(&seen), Vec::new());
        values.set(vals([0, 1, 2, 3, 40, 5, 6, 7, 8, 9]));
        let notified = take(&seen);
        assert_eq!(notified.len(), 1);
        assert_eq!(notified[0].0, [40, 5]);
    }

    #[test]
    fn any_collection_set_range() {
        let mut list = BindingList::from(vals([0, 1, 2, 3, 4, 5, 6, 7, 8, 9]));
        let any = AnyCollection::new(list.clone());
        check_set_range(&any);

        let (seen, guard) = record_range(&any, 0..2);
        guard.set_range(1..3);
        let _ = list.set(2, SelfId::new(20));
        assert_eq!(
            take(&seen),
            [(
                vec![1, 20],
                CollectionChange::from_edits([Edit::Remove(2..3), Edit::Insert(2..3)])
            )]
        );
    }

    #[test]
    fn reentrant_mutation_still_works() {
        let mut list = BindingList::from(vals([1, 2]));
        let seen: Seen = Rc::new(RefCell::new(Vec::new()));
        let _guard = list.watch(.., {
            let seen = seen.clone();
            let handle = list.clone();
            move |items: Context<&[SelfId<i32>]>, change: &CollectionChange| {
                let values: Vec<i32> = items.value().iter().map(|v| **v).collect();
                let reenter = values == [1, 2, 3];
                seen.borrow_mut().push((values, change.clone()));
                if reenter {
                    // Anti-pattern: mutates the list being notified, through
                    // a clone. Copy-on-write keeps `items` intact.
                    let mut handle = handle.clone();
                    handle.push(SelfId::new(99));
                    assert_eq!(*items.value(), vals([1, 2, 3]));
                }
            }
        });
        let (other, _other_guard) = record(&list);

        list.push(SelfId::new(3));

        assert_eq!(values(&list), vec![1, 2, 3, 99]);
        assert_eq!(
            *seen.borrow(),
            [
                (vec![1, 2, 3], CollectionChange::inserted(2..3)),
                (vec![1, 2, 3, 99], CollectionChange::inserted(3..4)),
            ]
        );
        // Every watcher gets both changes, so applying them in order
        // reproduces the list.
        assert_eq!(other.borrow().len(), 2);
    }

    #[test]
    fn with_range_lends_a_clamped_slice() {
        let list = BindingList::from(vals([0, 1, 2, 3, 4]));
        let ids = |items: &[SelfId<i32>]| items.iter().map(|v| **v).collect::<Vec<_>>();
        assert_eq!(list.with_range(1..3, ids), vec![1, 2]);
        assert_eq!(list.with_range(3.., ids), vec![3, 4]);
        assert_eq!(list.with_range(3..100, ids), vec![3, 4]);
        assert_eq!(list.with_range(10..20, ids), Vec::<i32>::new());
        assert_eq!(Collection::with_range(&list, .., ids), vec![0, 1, 2, 3, 4]);

        let any = AnyCollection::new(list.clone());
        assert_eq!(any.with_range(..=1, ids), vec![0, 1]);
        let boxed = alloc::boxed::Box::new(list);
        assert_eq!(Collection::with_range(&boxed, 4.., ids), vec![4]);

        let signal = SignalCollection::new(crate::binding(vals([7, 8, 9])));
        assert_eq!(signal.with_range(1.., ids), vec![8, 9]);

        let array = [SelfId::new(5), SelfId::new(6)];
        assert_eq!(Collection::with_range(&array, 1..9, ids), vec![6]);
    }

    #[test]
    fn reentrant_mutation_in_with_range_copies_instead_of_panicking() {
        let list = BindingList::from(vals([1, 2, 3]));
        let (changes, _guard) = record(&list);
        let seen = list.with_range(.., |items| {
            let mut handle = list.clone();
            handle.push(SelfId::new(4));
            let _ = handle.remove(0);
            // The lent slice is unaffected by the mutation.
            items.iter().map(|v| **v).collect::<Vec<_>>()
        });
        assert_eq!(seen, vec![1, 2, 3]);
        assert_eq!(values(&list), vec![2, 3, 4]);
        assert_eq!(changes.borrow().len(), 2);
    }

    #[test]
    fn importing_collection_does_not_shadow_slice_methods() {
        // `Collection` is in scope here and implemented for `&'static [T]`;
        // the slice's own `len`/`is_empty`/`get` must still be picked.
        let list = BindingList::from(vals([1, 2]));
        let lens = Rc::new(RefCell::new(Vec::new()));
        let mut handle = list.clone();
        let _guard = list.watch(.., {
            let lens = lens.clone();
            move |items, _change| {
                let second = items.value().get(1).map(|v| **v);
                let third_item = items.value().get(2).copied();
                lens.borrow_mut().push((
                    items.value().len(),
                    items.value().is_empty(),
                    second,
                    third_item,
                ));
            }
        });
        handle.push(SelfId::new(3));
        assert_eq!(*lens.borrow(), [(3, false, Some(2), Some(SelfId::new(3)))]);
    }

    #[test]
    fn watch_delivers_nothing_until_a_change() {
        let list = BindingList::from(vals([1, 2]));
        let (changes, _guard) = record(&list);
        assert!(changes.borrow().is_empty());

        let values = crate::binding(vals([1, 2]));
        let collection = SignalCollection::new(values.clone());
        let (seen, _guard) = record_range(&collection, 0..2);
        assert_eq!(take(&seen), Vec::new());
        // Setting identical contents is not a change.
        values.set(vals([1, 2]));
        assert_eq!(take(&seen), Vec::new());
        values.set(vals([1, 2, 3]));
        assert_eq!(
            take(&seen),
            [(vec![1, 2], CollectionChange::inserted(2..3))]
        );
    }

    #[test]
    fn static_set_range_is_noop() {
        fn check<C: Collection>(collection: &C) {
            let guard = collection.watch(.., |_, _| {});
            guard.set_range(1..2);
        }
        check(&vals([0, 1, 2]));
    }

    #[test]
    fn move_item_reorders_and_emits_single_move() {
        let mut list = rows(vec![row(1, "a"), row(2, "b"), row(3, "c"), row(4, "d")]);
        let (changes, _guard) = record(&list);

        // Move forward.
        list.move_item(1, 3);
        assert_eq!(
            list.snapshot(),
            vec![row(1, "a"), row(3, "c"), row(4, "d"), row(2, "b")]
        );

        // Move backward.
        list.move_item(3, 0);
        assert_eq!(
            list.snapshot(),
            vec![row(2, "b"), row(1, "a"), row(3, "c"), row(4, "d")]
        );

        // No-op move emits nothing.
        list.move_item(2, 2);
        assert_eq!(
            list.snapshot(),
            vec![row(2, "b"), row(1, "a"), row(3, "c"), row(4, "d")]
        );

        assert_eq!(
            changes.borrow()[..],
            [CollectionChange::moved(1, 3), CollectionChange::moved(3, 0)][..]
        );
    }

    #[test]
    #[should_panic(expected = "move_item source index")]
    fn move_item_panics_when_from_out_of_bounds() {
        let mut list = BindingList::from(vals([1, 2]));
        list.move_item(2, 0);
    }

    #[test]
    #[should_panic(expected = "move_item destination index")]
    fn move_item_panics_when_to_out_of_bounds() {
        let mut list = BindingList::from(vals([1, 2]));
        list.move_item(0, 2);
    }

    #[test]
    #[should_panic(expected = "move_item source index")]
    fn move_item_panics_when_equal_indices_out_of_bounds() {
        let mut list = BindingList::from(vals([1, 2]));
        list.move_item(2, 2);
    }

    #[test]
    fn move_item_reentrant_preserves_order_and_snapshot() {
        let mut list = BindingList::from(vals([1, 2, 3]));
        let seen: Seen = Rc::new(RefCell::new(Vec::new()));
        let _guard = list.watch(.., {
            let seen = seen.clone();
            let handle = list.clone();
            move |items: Context<&[SelfId<i32>]>, change: &CollectionChange| {
                let values: Vec<i32> = items.value().iter().map(|v| **v).collect();
                let reenter = values == [2, 3, 1];
                seen.borrow_mut().push((values, change.clone()));
                if reenter {
                    let mut handle = handle.clone();
                    handle.move_item(2, 0);
                    assert_eq!(*items.value(), vals([2, 3, 1]));
                }
            }
        });

        list.move_item(0, 2);

        assert_eq!(values(&list), vec![1, 2, 3]);
        assert_eq!(
            *seen.borrow(),
            [
                (vec![2, 3, 1], CollectionChange::moved(0, 2)),
                (vec![1, 2, 3], CollectionChange::moved(2, 0)),
            ]
        );
    }

    #[test]
    fn position_finds_by_id_without_cloning() {
        use core::sync::atomic::{AtomicUsize, Ordering};

        static CLONES: AtomicUsize = AtomicUsize::new(0);

        struct Counted(u32);
        impl Clone for Counted {
            fn clone(&self) -> Self {
                CLONES.fetch_add(1, Ordering::Relaxed);
                Self(self.0)
            }
        }
        impl Identifiable for Counted {
            type Id = u32;
            fn id(&self) -> u32 {
                self.0
            }
        }

        let list = BindingList::from(vec![Counted(10), Counted(20), Counted(30), Counted(20)]);
        let before = CLONES.load(Ordering::Relaxed);
        assert_eq!(list.position(&10), Some(0));
        assert_eq!(list.position(&20), Some(1));
        assert_eq!(list.position(&30), Some(2));
        assert_eq!(list.position(&99), None);
        assert_eq!(CLONES.load(Ordering::Relaxed), before);
    }
}
