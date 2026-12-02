use nami::signal::IntoSignal;

fn takes<T: IntoSignal<f32>>(_: T) {}

struct NotReactive;

fn main() {
    takes(NotReactive);
}
