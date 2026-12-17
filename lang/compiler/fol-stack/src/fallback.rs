pub fn grow(_stack_size: usize, callback: &mut dyn FnMut()) {
    callback()
}

#[inline(always)]
pub fn remaining_stack() -> Option<usize> {
    None
}
