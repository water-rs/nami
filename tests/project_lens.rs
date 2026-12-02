//! Per-field notification filtering and borrowed reads for `Project` lenses
//! (water-rs/nami#67).

use std::{
    cell::RefCell,
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use nami::{Binding, Project, Signal, binding, watcher::Context};

type Recorded<T> = Rc<RefCell<Vec<T>>>;

fn record<S: Signal>(signal: &S) -> (Recorded<S::Output>, S::Guard)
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

#[derive(Debug)]
struct Heavy {
    tag: u32,
    clones: Rc<AtomicUsize>,
}

impl PartialEq for Heavy {
    fn eq(&self, other: &Self) -> bool {
        self.tag == other.tag
    }
}

impl Heavy {
    fn new(tag: u32, clones: &Rc<AtomicUsize>) -> Self {
        Self {
            tag,
            clones: Rc::clone(clones),
        }
    }
}

impl Clone for Heavy {
    fn clone(&self) -> Self {
        self.clones.fetch_add(1, Ordering::Relaxed);
        Self {
            tag: self.tag,
            clones: Rc::clone(&self.clones),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Project)]
struct Settings {
    name: String,
    volume: f64,
    items: Heavy,
}

#[test]
fn writing_one_field_notifies_only_that_field_and_whole_struct() {
    let clones = Rc::new(AtomicUsize::new(0));
    let settings: Binding<Settings> = binding(Settings {
        name: String::from("default"),
        volume: 0.5,
        items: Heavy::new(1, &clones),
    });

    let p = settings.project();
    let p2 = settings.project();

    let (whole_seen, _g_whole) = record(&settings);
    let (name_seen, _g_name) = record(&p.name);
    let (volume_seen, _g_vol) = record(&p.volume);
    let (mirror_volume_seen, _g_mirror_vol) = record(&p2.volume);
    let (items_seen, _g_items) = record(&p.items);

    // Writing volume wakes both volume projections and the whole-struct watcher,
    // without waking name or items.
    p.volume.set(0.8);
    assert_eq!(*volume_seen.borrow(), vec![0.8]);
    assert_eq!(*mirror_volume_seen.borrow(), vec![0.8]);
    assert_eq!(whole_seen.borrow().len(), 1);
    assert!(name_seen.borrow().is_empty());
    assert!(items_seen.borrow().is_empty());

    // Mutating name in place via `with_mut` wakes only name and whole-struct.
    p.name.with_mut(|s| s.push_str("-edited"));
    assert_eq!(*name_seen.borrow(), vec![String::from("default-edited")]);
    assert_eq!(*volume_seen.borrow(), vec![0.8]);
    assert_eq!(whole_seen.borrow().len(), 2);
    assert!(items_seen.borrow().is_empty());

    // Whole-struct `set` wakes every field watcher.
    settings.set(Settings {
        name: String::from("reset"),
        volume: 0.1,
        items: Heavy::new(2, &clones),
    });
    assert_eq!(
        *name_seen.borrow(),
        vec![String::from("default-edited"), String::from("reset")]
    );
    assert_eq!(*volume_seen.borrow(), vec![0.8, 0.1]);
    assert_eq!(items_seen.borrow().len(), 1);
    assert_eq!(items_seen.borrow()[0].tag, 2);

    // Whole-struct `with_mut` wakes every field watcher.
    settings.with_mut(|s| s.volume = 0.9);
    assert_eq!(name_seen.borrow().len(), 3);
    assert_eq!(*volume_seen.borrow(), vec![0.8, 0.1, 0.9]);
    assert_eq!(items_seen.borrow().len(), 2);
}

#[test]
fn reading_and_writing_field_never_clones_sibling_fields() {
    let clones = Rc::new(AtomicUsize::new(0));
    let settings: Binding<Settings> = binding(Settings {
        name: String::from("alpha"),
        volume: 0.25,
        items: Heavy::new(7, &clones),
    });
    let p = settings.project();

    let (name_seen, _g_name) = record(&p.name);
    let (volume_seen, _g_vol) = record(&p.volume);
    let (items_seen, _g_items) = record(&p.items);

    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // `snapshot` on `volume` and `name` must not clone `items`.
    assert_eq!(p.volume.snapshot(), 0.25);
    assert_eq!(p.name.snapshot(), "alpha");
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // `with_ref` on `items` itself must not clone `items`.
    assert_eq!(p.items.with_ref(|h| h.tag), 7);
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Dragging `volume` 10 times with sibling watchers registered must never
    // clone `items`.
    for i in 1..=10 {
        p.volume.set(f64::from(i) * 0.1);
    }
    assert_eq!(volume_seen.borrow().len(), 10);
    assert!(name_seen.borrow().is_empty());
    assert!(items_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // `with_mut` on `name` must not clone `items`.
    p.name.with_mut(|s| s.push('!'));
    assert_eq!(*name_seen.borrow(), vec![String::from("alpha!")]);
    assert_eq!(clones.load(Ordering::Relaxed), 0);
}

#[derive(Clone, Debug, PartialEq, Project)]
struct TuplePair(String, Heavy);

#[test]
fn tuple_and_tuple_struct_projections_filter_per_field() {
    let clones = Rc::new(AtomicUsize::new(0));
    let pair: Binding<TuplePair> = binding(TuplePair(String::from("a"), Heavy::new(1, &clones)));
    let (first, second) = pair.project();
    let (first_seen, _g1) = record(&first);
    let (second_seen, _g2) = record(&second);

    first.set(String::from("b"));
    assert_eq!(*first_seen.borrow(), vec![String::from("b")]);
    assert!(second_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    let tuple: Binding<(i32, Heavy)> = binding((1_i32, Heavy::new(2, &clones)));
    let (t0, t1) = tuple.project();
    let (t0_seen, _gt0) = record(&t0);
    let (t1_seen, _gt1) = record(&t1);

    t0.set(99);
    assert_eq!(*t0_seen.borrow(), vec![99]);
    assert!(t1_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);
}

#[derive(Clone, Debug, PartialEq, Project)]
struct Inner {
    a: i32,
    b: i32,
}

#[derive(Clone, Debug, PartialEq, Project)]
struct Outer {
    inner: Inner,
    other: Heavy,
}

#[test]
fn nested_projections_filter_at_every_level() {
    let clones = Rc::new(AtomicUsize::new(0));
    let outer: Binding<Outer> = binding(Outer {
        inner: Inner { a: 1, b: 2 },
        other: Heavy::new(5, &clones),
    });

    let o = outer.project();
    let i = o.inner.project();

    let (inner_seen, _g_inner) = record(&o.inner);
    let (other_seen, _g_other) = record(&o.other);
    let (a_seen, _g_a) = record(&i.a);
    let (b_seen, _g_b) = record(&i.b);

    // Leaf write wakes `i.a` and `o.inner`, not `i.b` or `o.other`.
    i.a.set(10);
    assert_eq!(*a_seen.borrow(), vec![10]);
    assert!(b_seen.borrow().is_empty());
    assert_eq!(*inner_seen.borrow(), vec![Inner { a: 10, b: 2 }]);
    assert!(other_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Intermediate write wakes `o.inner`, `i.a`, `i.b`, not `o.other`.
    o.inner.set(Inner { a: 20, b: 30 });
    assert_eq!(*a_seen.borrow(), vec![10, 20]);
    assert_eq!(*b_seen.borrow(), vec![30]);
    assert_eq!(inner_seen.borrow().len(), 2);
    assert!(other_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Whole outer write wakes everything.
    outer.set(Outer {
        inner: Inner { a: 40, b: 50 },
        other: Heavy::new(6, &clones),
    });
    assert_eq!(*a_seen.borrow(), vec![10, 20, 40]);
    assert_eq!(*b_seen.borrow(), vec![30, 50]);
    assert_eq!(other_seen.borrow().len(), 1);
    assert_eq!(other_seen.borrow()[0].tag, 6);
}

#[derive(Clone, Debug, PartialEq, Project)]
struct Level5 {
    leaf: i32,
    sibling: i32,
}
#[derive(Clone, Debug, PartialEq, Project)]
struct Level4 {
    next: Level5,
    pad: i32,
}
#[derive(Clone, Debug, PartialEq, Project)]
struct Level3 {
    next: Level4,
    pad: i32,
}
#[derive(Clone, Debug, PartialEq, Project)]
struct Level2 {
    next: Level3,
    pad: i32,
}
#[derive(Clone, Debug, PartialEq, Project)]
struct Level1 {
    next: Level2,
    pad: i32,
}

#[test]
fn deep_nesting_beyond_inline_path_filters_accurately() {
    let root: Binding<Level1> = binding(Level1 {
        next: Level2 {
            next: Level3 {
                next: Level4 {
                    next: Level5 {
                        leaf: 0,
                        sibling: 1,
                    },
                    pad: 0,
                },
                pad: 0,
            },
            pad: 0,
        },
        pad: 0,
    });

    let p1 = root.project();
    let p2 = p1.next.project();
    let p3 = p2.next.project();
    let p4 = p3.next.project();
    let p5 = p4.next.project();

    let (leaf_seen, _g_leaf) = record(&p5.leaf);
    let (sibling_seen, _g_sib) = record(&p5.sibling);
    let (pad1_seen, _g_pad1) = record(&p1.pad);

    p5.leaf.set(42);
    assert_eq!(*leaf_seen.borrow(), vec![42]);
    assert!(sibling_seen.borrow().is_empty());
    assert!(pad1_seen.borrow().is_empty());
    assert_eq!(p5.leaf.with_ref(|v| *v), 42);
}

#[cfg(feature = "batch")]
#[test]
fn batched_field_writes_coalesce_and_preserve_field_filtering() {
    let clones = Rc::new(AtomicUsize::new(0));
    let settings: Binding<Settings> = binding(Settings {
        name: String::from("a"),
        volume: 0.0,
        items: Heavy::new(1, &clones),
    });
    let p = settings.project();

    let (name_seen, _g_name) = record(&p.name);
    let (volume_seen, _g_vol) = record(&p.volume);
    let (items_seen, _g_items) = record(&p.items);

    // Same field written twice in a batch -> one notification, siblings silent.
    nami::batch(|| {
        p.name.set_from("b");
        p.name.set_from("c");
    });
    assert_eq!(*name_seen.borrow(), vec![String::from("c")]);
    assert!(volume_seen.borrow().is_empty());
    assert!(items_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Two distinct fields written in a batch -> both wake once, third stays silent.
    nami::batch(|| {
        p.name.set_from("d");
        p.volume.set(0.75);
    });
    assert_eq!(
        *name_seen.borrow(),
        vec![String::from("c"), String::from("d")]
    );
    assert_eq!(*volume_seen.borrow(), vec![0.75]);
    assert!(items_seen.borrow().is_empty());
    assert_eq!(clones.load(Ordering::Relaxed), 0);

    // Field write + whole-struct write in a batch -> every field wakes once.
    nami::batch(|| {
        p.name.set_from("e");
        settings.with_mut(|s| s.volume = 1.0);
    });
    assert_eq!(name_seen.borrow().len(), 3);
    assert_eq!(*volume_seen.borrow(), vec![0.75, 1.0]);
    assert_eq!(items_seen.borrow().len(), 1);
}

#[test]
fn projected_field_over_mapped_binding_still_works() {
    let raw: Binding<Inner> = binding(Inner { a: 1, b: 2 });
    let mapped: Binding<Inner> = Binding::mapping(
        &raw,
        |inner| inner,
        |source, value| {
            source.set(value);
        },
    );
    let p = mapped.project();
    let (a_seen, _ga) = record(&p.a);

    p.a.set(5);
    assert_eq!(raw.snapshot(), Inner { a: 5, b: 2 });
    assert_eq!(p.a.snapshot(), 5);
    assert_eq!(*a_seen.borrow(), vec![5]);
}

#[test]
fn projected_fields_have_distinct_stable_identities() {
    let raw: Binding<Inner> = binding(Inner { a: 1, b: 2 });
    let p1 = raw.project();
    let p2 = raw.project();

    assert!(p1.a.identity().is_some());
    assert_eq!(p1.a.identity(), p2.a.identity());
    assert_eq!(p1.b.identity(), p2.b.identity());
    assert_ne!(p1.a.identity(), p1.b.identity());
}
