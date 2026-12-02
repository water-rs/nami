//! `BindingList` mutators take `&mut self`, so an `Fn` watcher cannot mutate a list
//! it captured.

use nami::collection::{BindingList, Collection};
use nami::SelfId;

fn main() {
    let list: BindingList<SelfId<i32>> = BindingList::new();
    let captured = list.clone();
    let _guard = list.watch(.., move |_items, _change| {
        captured.push(SelfId::new(1));
    });
}
