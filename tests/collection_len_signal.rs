//! Integration tests for [`CollectionExt::len_signal`] and [`CollectionExt::is_empty_signal`].

use std::{cell::RefCell, rc::Rc};

use nami::{
    CollectionExt, SelfId, Signal, binding,
    collection::{AnyCollection, BindingList, SignalCollection},
};

type Seen<T> = Rc<RefCell<Vec<T>>>;

fn record<S: Signal>(signal: &S) -> (Seen<S::Output>, S::Guard)
where
    S::Output: Clone,
{
    let seen = Rc::new(RefCell::new(Vec::new()));
    let seen_clone = Rc::clone(&seen);
    let guard = signal.watch(move |ctx| {
        seen_clone.borrow_mut().push(ctx.into_value());
    });
    (seen, guard)
}

#[test]
fn binding_list_len_and_is_empty_signals_track_insertions_removals_and_replacements() {
    let mut list: BindingList<SelfId<i32>> = BindingList::new();
    let len = list.len_signal();
    let is_empty = list.is_empty_signal();

    assert_eq!(len.snapshot(), 0);
    assert!(is_empty.snapshot());

    let (lens, _len_guard) = record(&len);
    let (empties, _empty_guard) = record(&is_empty);

    // Insert into empty list: both len and is_empty fire.
    list.push(SelfId::new(1));
    assert_eq!(len.snapshot(), 1);
    assert!(!is_empty.snapshot());

    // Insert into non-empty list: only len fires.
    list.insert(0, SelfId::new(2));
    list.extend([SelfId::new(3), SelfId::new(4)]);
    assert_eq!(len.snapshot(), 4);
    assert!(!is_empty.snapshot());

    // In-place update does not change length or emptiness.
    let _ = list.set(1, SelfId::new(20));

    // Replacement with the same number of different ids does not notify either signal.
    let _ = list.replace(vec![
        SelfId::new(100),
        SelfId::new(101),
        SelfId::new(102),
        SelfId::new(103),
    ]);
    assert_eq!(len.snapshot(), 4);

    // Replacement with fewer items notifies len only (still non-empty).
    let _ = list.replace(vec![SelfId::new(200), SelfId::new(201)]);
    assert_eq!(len.snapshot(), 2);

    // Removal leaving non-empty notifies len only.
    let _ = list.remove(0);
    assert_eq!(len.snapshot(), 1);

    // Clearing the last item flips both len and is_empty.
    list.clear();
    assert_eq!(len.snapshot(), 0);
    assert!(is_empty.snapshot());

    // Replacing empty with non-empty flips both again.
    let _ = list.replace(vec![SelfId::new(300)]);
    assert_eq!(len.snapshot(), 1);
    assert!(!is_empty.snapshot());

    assert_eq!(*lens.borrow(), [1, 2, 4, 2, 1, 0, 1]);
    assert_eq!(*empties.borrow(), [false, true, false]);
}

#[test]
fn signal_collection_len_and_is_empty_signals_track_snapshots() {
    let source = binding(Vec::<SelfId<i32>>::new());
    let collection = SignalCollection::new(source.clone());
    let len = collection.len_signal();
    let is_empty = collection.is_empty_signal();

    assert_eq!(len.snapshot(), 0);
    assert!(is_empty.snapshot());

    let (lens, _len_guard) = record(&len);
    let (empties, _empty_guard) = record(&is_empty);

    source.set(vec![SelfId::new(1), SelfId::new(2)]);
    // Same-length replacement with different ids must not notify.
    source.set(vec![SelfId::new(3), SelfId::new(4)]);
    // Reorder must not notify.
    source.set(vec![SelfId::new(4), SelfId::new(3)]);
    // Grow and then clear.
    source.set(vec![SelfId::new(4), SelfId::new(3), SelfId::new(5)]);
    source.set(vec![]);

    assert_eq!(len.snapshot(), 0);
    assert!(is_empty.snapshot());
    assert_eq!(*lens.borrow(), [2, 3, 0]);
    assert_eq!(*empties.borrow(), [false, true]);
}

#[test]
fn static_and_rc_collections_support_collection_ext() {
    let array = ["a", "b"];
    assert_eq!(array.len_signal().snapshot(), 2);
    assert!(!array.is_empty_signal().snapshot());

    let empty_slice: &'static [i32] = &[];
    assert_eq!(empty_slice.len_signal().snapshot(), 0);
    assert!(empty_slice.is_empty_signal().snapshot());

    let vec = vec![SelfId::new(10), SelfId::new(20), SelfId::new(30)];
    assert_eq!(vec.len_signal().snapshot(), 3);
    assert!(!vec.is_empty_signal().snapshot());

    let erased: Rc<AnyCollection<&str, usize>> = Rc::new(AnyCollection::new(["x"]));
    assert_eq!(erased.len_signal().snapshot(), 1);
    assert!(!erased.is_empty_signal().snapshot());
}
