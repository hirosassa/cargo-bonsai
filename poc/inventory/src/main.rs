struct Plugin(&'static str);
inventory::collect!(Plugin);
inventory::submit! { Plugin("a") }
fn main() { println!("hi"); }
