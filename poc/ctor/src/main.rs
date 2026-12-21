#[ctor::ctor(unsafe)]
fn init() { let _ = std::hint::black_box(vec![1u8; 16]); }
fn main() { println!("hi"); }
