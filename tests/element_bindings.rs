//! Identity-keyed per-element two-way `Binding<T>` view on `BindingList<T>`
//! (water-rs/nami#90).

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use nami::{
    Binding, CollectionExt, Identifiable, Project, Signal,
    collection::{BindingList, Collection, CollectionChange, CollectionWatcherGuard, Edit},
    watcher::Context,
};

type Recorded<T> = Rc<RefCell<Vec<T>>>;

fn record_signal<S: Signal>(signal: &S) -> (Recorded<S::Output>, S::Guard)
where
    S::Output: 'static,
{
    let seen = Rc::new(RefCell::new(Vec::new()));
    let guard = signal.watch({
        let seen = Rc::clone(&seen);
        move |ctx: Context<S::Output>| seen.borrow_mut().push(ctx.into_value())
    });
    (seen, guard)
}

fn record_changes<C: Collection>(collection: &C) -> (Recorded<CollectionChange>, C::Guard) {
    let changes = Rc::new(RefCell::new(Vec::new()));
    let guard = collection.watch(.., {
        let changes = Rc::clone(&changes);
        move |_items, change| changes.borrow_mut().push(change.clone())
    });
    (changes, guard)
}

#[derive(Debug)]
struct Heavy {
    label: &'static str,
    clones: Rc<AtomicUsize>,
}

impl Heavy {
    fn new(label: &'static str, clones: &Rc<AtomicUsize>) -> Self {
        Self {
            label,
            clones: Rc::clone(clones),
        }
    }
}

impl PartialEq for Heavy {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
    }
}

impl Clone for Heavy {
    fn clone(&self) -> Self {
        self.clones.fetch_add(1, Ordering::Relaxed);
        Self {
            label: self.label,
            clones: Rc::clone(&self.clones),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Project)]
struct Todo {
    id: u64,
    title: String,
    done: bool,
    payload: Heavy,
}

impl Identifiable for Todo {
    type Id = u64;

    fn id(&self) -> u64 {
        self.id
    }
}

fn todo(id: u64, title: &str, done: bool, clones: &Rc<AtomicUsize>) -> Todo {
    Todo {
        id,
        title: title.to_owned(),
        done,
        payload: Heavy::new("heavy", clones),
    }
}

#[test]
fn element_binding_writes_in_place_without_structural_rebuild_or_sibling_clones() {
    let clones = Rc::new(AtomicUsize::new(0));
    let rows = BindingList::from(vec![
        todo(1, "milk", false, &clones),
        todo(2, "bread", false, &clones),
    ]);
    let bindings = rows.bindings();

    assert_eq!(bindings.count(), 2);
    assert_eq!(bindings.get_id(0), Some(1));
    assert_eq!(bindings.get_id(1), Some(2));
    assert_eq!(bindings.get_id(2), None);
    assert!(bindings.get_item(2).is_none());

    let b0: Binding<Todo> = bindings.get_item(0).expect("row 0");
    let b1: Binding<Todo> = bindings.get_item(1).expect("row 1");
    let t0 = b0.project();
    let t1 = b1.project();

    let (bindings_changes, _g_bindings) = record_changes(&bindings);
    let (list_changes, _g_list) = record_changes(&rows);
    let (title0_seen, _g_title0) = record_signal(&t0.title);
    let (done0_seen, _g_done0) = record_signal(&t0.done);
    let (done1_seen, _g_done1) = record_signal(&t1.done);

    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Borrowed read through `with_ref` never clones the item or siblings.
    assert!(b0.with_ref(|t| t.title.as_str() == "milk"));
    assert!(!t0.done.snapshot());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Toggling `t0.done` updates `rows` in place, notifies ONLY `t0.done`,
    // emits NO change on `bindings()`, and clones `Heavy` ZERO times.
    t0.done.set(true);

    assert!(rows.with(|items| items[0].done));
    assert_eq!(*done0_seen.borrow(), vec![true]);
    assert!(title0_seen.borrow().is_empty());
    assert!(done1_seen.borrow().is_empty());
    assert!(
        bindings_changes.borrow().is_empty(),
        "in-place field mutation must not emit a structural change on bindings()"
    );
    assert_eq!(
        *list_changes.borrow(),
        vec![CollectionChange::updated(0..1)]
    );
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Mutating title in place through `with_mut` wakes only `t0.title`.
    t0.title.with_mut(|s| s.push_str(" (oat)"));
    assert_eq!(*title0_seen.borrow(), vec![String::from("milk (oat)")]);
    assert_eq!(*done0_seen.borrow(), vec![true]);
    assert!(done1_seen.borrow().is_empty());
    assert!(bindings_changes.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);
}

#[test]
fn element_bindings_follow_structural_mutations_by_id() {
    let clones = Rc::new(AtomicUsize::new(0));
    let mut rows = BindingList::from(vec![
        todo(1, "a", false, &clones),
        todo(2, "b", false, &clones),
        todo(3, "c", false, &clones),
    ]);
    let bindings = rows.bindings();
    let len_sig = bindings.len_signal();

    let b1 = bindings.get_item(0).expect("id 1");
    let b2 = bindings.get_item(1).expect("id 2");
    let id1_identity = b1.identity();
    assert!(id1_identity.is_some());
    assert_eq!(
        bindings.get_item(0).expect("id 1 again").identity(),
        id1_identity
    );
    assert_ne!(b1.identity(), b2.identity());

    let (bindings_changes, _g_bindings) = record_changes(&bindings);
    let (b1_done, _g_b1) = record_signal(&b1.project().done);

    // Insert at front, move id 1 to end, push id 4.
    rows.insert(0, todo(0, "z", false, &clones));
    rows.move_item(1, 3);
    rows.push(todo(4, "d", false, &clones));

    assert_eq!(len_sig.snapshot(), 5);
    assert_eq!(rows.position(&1), Some(3));
    assert_eq!(
        bindings.get_item(3).expect("moved id 1").identity(),
        id1_identity
    );
    assert!(
        b1_done.borrow().is_empty(),
        "pure structural moves do not notify element watchers"
    );

    // Writing through the original `b1` handle still hits id 1 at its new index 3!
    b1.project().done.set(true);
    assert_eq!(rows.with(|items| items[3].id), 1);
    assert!(rows.with(|items| items[3].done));
    assert_eq!(*b1_done.borrow(), vec![true]);

    assert_eq!(
        *bindings_changes.borrow(),
        vec![
            CollectionChange::inserted(0..1),
            CollectionChange::moved(1, 3),
            CollectionChange::inserted(4..5),
        ]
    );
}

#[test]
fn direct_list_updates_and_replace_notify_affected_element_bindings() {
    let clones = Rc::new(AtomicUsize::new(0));
    let mut rows = BindingList::from(vec![
        todo(1, "a", false, &clones),
        todo(2, "b", false, &clones),
    ]);
    let bindings = rows.bindings();
    let b1 = bindings.get_item(0).expect("id 1");
    let b2 = bindings.get_item(1).expect("id 2");

    let (bindings_changes, _g_bindings) = record_changes(&bindings);
    let (t1_seen, _g_t1) = record_signal(&b1.project().title);
    let (t2_seen, _g_t2) = record_signal(&b2.project().title);

    // Direct `update` notifies id 1's binding, not id 2's, and emits nothing on `bindings()`.
    rows.update(0, |item| item.title = String::from("A"));
    assert_eq!(*t1_seen.borrow(), vec![String::from("A")]);
    assert!(t2_seen.borrow().is_empty());
    assert!(bindings_changes.borrow().is_empty());

    // Direct `set` with same id notifies id 2's binding, not id 1's.
    let _ = rows.set(1, todo(2, "B", true, &clones));
    assert_eq!(*t1_seen.borrow(), vec![String::from("A")]);
    assert_eq!(*t2_seen.borrow(), vec![String::from("B")]);
    assert!(bindings_changes.borrow().is_empty());

    // `replace` reorders AND edits id 1 -> `bindings()` receives ONLY the Move,
    // while id 1's element binding receives the content update and id 2 does not.
    let _ = rows.replace(vec![
        todo(2, "B", true, &clones),
        todo(1, "A2", false, &clones),
    ]);
    assert_eq!(
        *bindings_changes.borrow(),
        vec![CollectionChange::moved(1, 0)]
    );
    assert_eq!(
        *t1_seen.borrow(),
        vec![String::from("A"), String::from("A2")]
    );
    assert_eq!(*t2_seen.borrow(), vec![String::from("B")]);
}

#[test]
fn removed_elements_retain_last_value_and_reattach_if_reinserted() {
    let clones = Rc::new(AtomicUsize::new(0));
    let mut rows = BindingList::from(vec![
        todo(1, "first", false, &clones),
        todo(2, "second", false, &clones),
    ]);
    let bindings = rows.bindings();
    let b1 = bindings.get_item(0).expect("id 1");
    let b2 = bindings.get_item(1).expect("id 2");
    let (t1_seen, _g_t1) = record_signal(&b1.project().title);

    // Remove id 1: `b1` still reads its last known value cleanly without panicking.
    let _ = rows.remove(0);
    assert_eq!(b1.with_ref(|t| t.title.clone()), "first");

    // Clear the rest: `b2` also retains its last known value without panicking.
    rows.clear();
    assert_eq!(b2.with_ref(|t| t.title.clone()), "second");
    assert!(rows.is_empty());

    // Writing to a detached binding updates its detached copy without panicking.
    b1.project().title.set_from("detached-edit");
    assert_eq!(b1.with_ref(|t| t.title.clone()), "detached-edit");

    // Re-inserting id 1 reattaches `b1` and wakes its watchers.
    rows.push(todo(1, "reborn", true, &clones));
    assert_eq!(
        b1.with_ref(|t| (t.title.clone(), t.done)),
        (String::from("reborn"), true)
    );
    assert_eq!(
        *t1_seen.borrow(),
        vec![String::from("detached-edit"), String::from("reborn")]
    );
}

#[test]
fn with_range_and_set_range_work_on_bindings() {
    let clones = Rc::new(AtomicUsize::new(0));
    let mut rows = BindingList::from(vec![
        todo(1, "a", false, &clones),
        todo(2, "b", false, &clones),
        todo(3, "c", false, &clones),
    ]);
    let bindings = rows.bindings();

    let titles = bindings.with_range(1..3, |slice| {
        slice
            .iter()
            .map(|b| b.with_ref(|t| t.title.clone()))
            .collect::<Vec<_>>()
    });
    assert_eq!(titles, vec!["b", "c"]);

    let seen_len = Rc::new(RefCell::new(Vec::new()));
    let guard = bindings.watch(0..1, {
        let seen_len = Rc::clone(&seen_len);
        move |items, change| {
            seen_len
                .borrow_mut()
                .push((items.value().len(), change.clone()));
        }
    });
    guard.set_range(1..3);
    rows.push(todo(4, "d", false, &clones));
    assert_eq!(
        *seen_len.borrow(),
        vec![(2, CollectionChange::inserted(3..4))]
    );
}

#[cfg(feature = "batch")]
#[test]
fn batched_element_and_structural_edits_coalesce() {
    let clones = Rc::new(AtomicUsize::new(0));
    let mut rows = BindingList::from(vec![
        todo(1, "a", false, &clones),
        todo(2, "b", false, &clones),
        todo(3, "c", false, &clones),
    ]);
    let bindings = rows.bindings();
    let b0 = bindings.get_item(0).expect("id 1");
    let t0 = b0.project();

    let (bindings_changes, _g_bindings) = record_changes(&bindings);
    let (title_seen, _g_title) = record_signal(&t0.title);
    let (done_seen, _g_done) = record_signal(&t0.done);

    // Pure field edits inside a batch: 1 notification for edited field, 0 on sibling field,
    // 0 structural notifications on `bindings()`.
    nami::batch(|| {
        t0.done.set(true);
        t0.done.set(false);
        t0.done.set(true);
    });
    assert_eq!(*done_seen.borrow(), vec![true]);
    assert!(title_seen.borrow().is_empty());
    assert!(bindings_changes.borrow().is_empty());

    // Combined field edit + move inside a batch: `bindings()` receives ONLY the Move,
    // and the element binding still delivers its updated value at its new position.
    nami::batch(|| {
        t0.title.set_from("moved-a");
        rows.move_item(0, 2);
    });
    assert_eq!(*title_seen.borrow(), vec![String::from("moved-a")]);
    assert_eq!(*done_seen.borrow(), vec![true]);
    assert_eq!(
        *bindings_changes.borrow(),
        vec![CollectionChange::moved(0, 2)]
    );
    assert!(rows.with(|items| items[2].title.as_str() == "moved-a"));

    // Verify `retain` also detaches removed items cleanly.
    rows.retain(|item| item.id != 1);
    assert_eq!(b0.with_ref(|t| t.title.clone()), "moved-a");
    assert_eq!(
        *bindings_changes.borrow(),
        vec![
            CollectionChange::moved(0, 2),
            CollectionChange::removed(2..3),
        ]
    );

    // Editing a row and then removing it in the same batch flushes cleanly from detached state.
    let b2 = bindings.get_item(0).expect("id 2");
    let (b2_seen, _g_b2) = record_signal(&b2);
    nami::batch(|| {
        b2.project().title.set_from("about-to-remove");
        let _ = rows.remove(0);
    });
    assert_eq!(b2_seen.borrow().len(), 1);
    assert_eq!(b2_seen.borrow()[0].title, "about-to-remove");

    // Panicking batch unwinds and calls `ElementSlot::unmark` cleanly.
    let b3 = bindings.get_item(0).expect("id 3");
    let (b3_seen, _g_b3) = record_signal(&b3);
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        nami::batch(|| {
            b3.project().done.set(true);
            panic!("discard batch");
        });
    }));
    assert!(panicked.is_err());
    assert!(b3_seen.borrow().is_empty());
    assert!(b3.snapshot().done);
    // Subsequent write still notifies after unwind.
    b3.project().done.set(false);
    assert_eq!(b3_seen.borrow().len(), 1);
    assert!(!b3_seen.borrow()[0].done);

    let _ = Edit::Remove(0..1);
}

#[test]
fn whole_element_watch_set_reidentify_pop_extend_and_detached_snapshot() {
    let clones = Rc::new(AtomicUsize::new(0));
    let mut rows = BindingList::from(vec![
        todo(1, "a", false, &clones),
        todo(2, "b", false, &clones),
        todo(3, "c", false, &clones),
    ]);
    let bindings = rows.bindings();
    let bindings_clone = bindings.clone();
    assert!(!bindings_clone.is_empty());
    assert!(format!("{bindings_clone:?}").contains("ElementBindings"));

    let b1 = bindings.get_item(0).expect("id 1");
    let b1_clone = b1.clone();
    let b2 = bindings.get_item(1).expect("id 2");
    let b3 = bindings.get_item(2).expect("id 3");

    let (bindings_changes, guard) = record_changes(&bindings);
    assert!(format!("{guard:?}").contains("ElementBindingsGuard"));
    let (whole1, _gw1) = record_signal(&b1);
    let (whole2, _gw2) = record_signal(&b2);

    // Whole-element `set` with same id notifies whole-element watcher, no structural change.
    b1_clone.set(todo(1, "a1", true, &clones));
    assert_eq!(whole1.borrow().len(), 1);
    assert_eq!(whole1.borrow()[0].title, "a1");
    assert!(whole2.borrow().is_empty());
    assert!(bindings_changes.borrow().is_empty());
    assert_eq!(b1.snapshot().title, "a1");

    // `pop` detaches id 3 cleanly; `snapshot` and `set` work on detached element.
    let popped = rows.pop().expect("popped id 3");
    assert_eq!(popped.id, 3);
    assert_eq!(b3.snapshot().title, "c");
    b3.set(todo(3, "c-detached", true, &clones));
    assert_eq!(b3.snapshot().title, "c-detached");

    // `extend` reattaches detached id 3 and notifies its watcher.
    let (whole3, _gw3) = record_signal(&b3);
    rows.extend([todo(3, "c-back", false, &clones)]);
    assert_eq!(whole3.borrow().len(), 1);
    assert_eq!(whole3.borrow()[0].title, "c-back");

    // Direct `set` with a different id detaches old id 2 and emits reidentified change.
    let _ = rows.set(1, todo(20, "twenty", false, &clones));
    assert_eq!(b2.snapshot().title, "b");

    // Direct `update` changing id detaches old id 20.
    let b20 = bindings.get_item(1).expect("id 20");
    rows.update(1, |item| item.id = 21);
    assert_eq!(b20.snapshot().id, 21);

    // Whole-element `set` via binding changing id emits reidentified change and detaches.
    let b21 = bindings.get_item(1).expect("id 21");
    b21.set(todo(22, "twenty-two", true, &clones));
    assert_eq!(rows.id(1), Some(22));
    assert_eq!(b21.snapshot().title, "twenty-two");

    // `clear` detaches via zero-clone `Slice`; writing through it converts to owned cleanly.
    let b22 = bindings.get_item(1).expect("id 22");
    rows.clear();
    assert_eq!(b22.snapshot().title, "twenty-two");
    b22.project().title.set_from("after-clear");
    assert_eq!(b22.snapshot().title, "after-clear");

    // `replace` reattaches id 22 and removes id 99 cleanly.
    let _ = rows.replace(vec![
        todo(22, "replaced-22", false, &clones),
        todo(99, "ninety-nine", false, &clones),
    ]);
    assert_eq!(b22.snapshot().title, "replaced-22");
    let b99 = bindings.get_item(1).expect("id 99");
    let _ = rows.replace(vec![todo(22, "replaced-22", false, &clones)]);
    assert_eq!(b99.snapshot().title, "ninety-nine");

    drop(guard);
}
