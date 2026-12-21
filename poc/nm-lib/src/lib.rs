#[unsafe(no_mangle)]
pub extern "C" fn bonsai_exported() -> u64 { (0..1000u64).map(|x| x.wrapping_mul(x)).sum() }
#[used]
pub static TABLE: [u8; 4096] = [7; 4096];
