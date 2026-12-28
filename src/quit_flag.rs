use std::sync::atomic::{AtomicBool, Ordering};

static QUIT: AtomicBool = AtomicBool::new(false);

pub fn set() {
    QUIT.store(true, Ordering::SeqCst);
}

pub fn is_set() -> bool {
    QUIT.load(Ordering::SeqCst)
}