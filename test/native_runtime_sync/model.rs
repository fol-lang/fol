//! Channels and mutexes of a single thread on standard collections.
//!
//! A receive that would have to wait for another thread panics.

use super::{Slot, Visit};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ptr::null_mut;
use std::rc::Rc;

thread_local! {
    /// Set by a routine that would fault, which returns a null handle instead.
    pub static FAULTED: Cell<bool> = const { Cell::new(false) };
}

/// The elements sent and not yet received, with the number of live senders.
struct Queue {
    items: VecDeque<Box<Slot>>,
    senders: usize,
    received: bool,
    size: usize,
    drop_fn: Option<Visit>,
}

type Line = Rc<RefCell<Queue>>;

struct Channel {
    line: Line,
    sends: Cell<bool>,
    receiver: Cell<Option<Receiver>>,
    closed: Cell<bool>,
}

struct Receiver {
    line: Line,
    closed: Cell<bool>,
}

struct Guarded {
    content: Box<Slot>,
    size: usize,
    handles: usize,
    drop_fn: Option<Visit>,
}

fn boxed<T>(value: T) -> *mut u8 {
    Box::into_raw(Box::new(value)).cast()
}

fn view<'a, T>(handle: *mut u8) -> &'a T {
    unsafe { &*handle.cast::<T>() }
}

fn copied(source: *const u8, size: usize) -> Box<Slot> {
    let mut slot = Slot::new();
    unsafe { slot.mut_ptr().copy_from_nonoverlapping(source, size) };
    slot
}

/// Drops an element; one without bytes is never given to the callback.
fn discard(drop_fn: Option<Visit>, slot: &mut Slot, size: usize) {
    if let Some(drop_fn) = drop_fn.filter(|_| size > 0) {
        drop_fn(slot.mut_ptr());
    }
}

fn push(line: &Line, value: *const u8, size: u64) -> u8 {
    let mut queue = line.borrow_mut();
    assert_eq!(queue.size as u64, size);
    if queue.received {
        queue.items.push_back(copied(value, size as usize));
    }
    u8::from(!queue.received)
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let mut queue = self.line.borrow_mut();
        queue.received = false;
        let (drop_fn, size) = (queue.drop_fn, queue.size);
        for mut item in std::mem::take(&mut queue.items) {
            discard(drop_fn, &mut item, size);
        }
    }
}

impl Receiver {
    /// Moves an element out. Without a place for it, it is forgotten.
    fn take(&self, out: *mut u8, waits: bool) -> u8 {
        let mut queue = self.line.borrow_mut();
        let Some(item) = queue.items.pop_front() else {
            assert!(!waits || queue.senders == 0, "a receive would wait");
            self.closed.set(self.closed.get() || queue.senders == 0);
            return 0;
        };
        if !out.is_null() {
            unsafe { out.copy_from_nonoverlapping(item.ptr(), queue.size) };
        }
        1
    }
}

impl Channel {
    fn leave_senders(&self) {
        if self.sends.replace(false) {
            self.line.borrow_mut().senders -= 1;
        }
    }

    /// Receives after giving up the channel's own sender.
    fn take(&self, out: *mut u8, waits: bool) -> u8 {
        self.leave_senders();
        let Some(receiver) = self.receiver.take() else {
            self.closed.set(true);
            return 0;
        };
        let taken = receiver.take(out, waits);
        self.closed.set(self.closed.get() || receiver.closed.get());
        self.receiver.set(Some(receiver));
        taken
    }
}

pub extern "C" fn fol_rt_chan_new(size: u64, _align: u64, drop_fn: Option<Visit>) -> *mut u8 {
    let line = Rc::new(RefCell::new(Queue {
        items: VecDeque::new(),
        senders: 1,
        received: true,
        size: size as usize,
        drop_fn,
    }));
    let receiver = Receiver {
        line: line.clone(),
        closed: Cell::new(false),
    };
    boxed(Channel {
        line,
        sends: Cell::new(true),
        receiver: Cell::new(Some(receiver)),
        closed: Cell::new(false),
    })
}

pub extern "C" fn fol_rt_chan_drop(channel: *mut u8) {
    if !channel.is_null() {
        let channel = unsafe { Box::from_raw(channel.cast::<Channel>()) };
        channel.leave_senders();
    }
}

pub extern "C" fn fol_rt_chan_acquire_sender(channel: *mut u8) -> *mut u8 {
    let channel: &Channel = view(channel);
    if !channel.sends.get() {
        FAULTED.set(true);
        return null_mut();
    }
    channel.line.borrow_mut().senders += 1;
    boxed(channel.line.clone())
}

pub extern "C" fn fol_rt_chan_acquire_receiver(channel: *mut u8) -> *mut u8 {
    let receiver = view::<Channel>(channel).receiver.take();
    FAULTED.set(receiver.is_none());
    receiver.map_or(null_mut(), boxed)
}

pub extern "C" fn fol_rt_chan_send(channel: *mut u8, value: *const u8, size: u64) -> u8 {
    if channel.is_null() {
        return 1;
    }
    let channel: &Channel = view(channel);
    match channel.sends.get() {
        true => push(&channel.line, value, size),
        false => 1,
    }
}

pub extern "C" fn fol_rt_chan_recv(channel: *mut u8, out: *mut u8, _size: u64) -> u8 {
    u8::from(!channel.is_null() && view::<Channel>(channel).take(out, true) == 1)
}

pub extern "C" fn fol_rt_chan_try_recv(channel: *mut u8, out: *mut u8, _size: u64) -> u8 {
    u8::from(!channel.is_null() && view::<Channel>(channel).take(out, false) == 1)
}

pub extern "C" fn fol_rt_chan_is_closed(channel: *mut u8) -> u8 {
    u8::from(channel.is_null() || view::<Channel>(channel).closed.get())
}

pub extern "C" fn fol_rt_sender_clone(sender: *mut u8) -> *mut u8 {
    let line: &Line = view(sender);
    line.borrow_mut().senders += 1;
    boxed(line.clone())
}

pub extern "C" fn fol_rt_sender_drop(sender: *mut u8) {
    let line = unsafe { Box::from_raw(sender.cast::<Line>()) };
    line.borrow_mut().senders -= 1;
}

pub extern "C" fn fol_rt_sender_send(sender: *mut u8, value: *const u8, size: u64) -> u8 {
    push(view(sender), value, size)
}

pub extern "C" fn fol_rt_receiver_drop(receiver: *mut u8) {
    if !receiver.is_null() {
        drop(unsafe { Box::from_raw(receiver.cast::<Receiver>()) });
    }
}

pub extern "C" fn fol_rt_receiver_recv(receiver: *mut u8, out: *mut u8, _size: u64) -> u8 {
    u8::from(!receiver.is_null() && view::<Receiver>(receiver).take(out, true) == 1)
}

pub extern "C" fn fol_rt_receiver_try_recv(receiver: *mut u8, out: *mut u8, _size: u64) -> u8 {
    u8::from(!receiver.is_null() && view::<Receiver>(receiver).take(out, false) == 1)
}

pub extern "C" fn fol_rt_receiver_is_closed(receiver: *mut u8) -> u8 {
    u8::from(receiver.is_null() || view::<Receiver>(receiver).closed.get())
}

pub extern "C" fn fol_rt_mutex_new(
    size: u64,
    _align: u64,
    initial: *const u8,
    drop_fn: Option<Visit>,
) -> *mut u8 {
    let size = size as usize;
    let content = match initial.is_null() {
        true => copied([0; super::CELL].as_ptr(), size),
        false => copied(initial, size),
    };
    boxed(Guarded {
        content,
        size,
        handles: 1,
        drop_fn,
    })
}

fn guarded<'a>(mutex: *mut u8) -> &'a mut Guarded {
    unsafe { &mut *mutex.cast::<Guarded>() }
}

pub extern "C" fn fol_rt_mutex_clone(mutex: *mut u8) -> *mut u8 {
    guarded(mutex).handles += 1;
    mutex
}

pub extern "C" fn fol_rt_mutex_drop(mutex: *mut u8) {
    let owner = guarded(mutex);
    owner.handles -= 1;
    if owner.handles == 0 {
        discard(owner.drop_fn, &mut owner.content, owner.size);
        drop(unsafe { Box::from_raw(mutex.cast::<Guarded>()) });
    }
}

pub extern "C" fn fol_rt_mutex_lock(mutex: *mut u8) -> *mut u8 {
    guarded(mutex).content.mut_ptr()
}

pub extern "C" fn fol_rt_mutex_unlock(_mutex: *mut u8) {}

pub extern "C" fn fol_rt_mutex_replace(mutex: *mut u8, value: *const u8, size: u64) {
    let guarded = guarded(mutex);
    assert_eq!(guarded.size as u64, size);
    discard(guarded.drop_fn, &mut guarded.content, guarded.size);
    guarded.content = copied(value, guarded.size);
}

pub extern "C" fn fol_rt_logic_attempt(body: Visit, context: *mut u8) -> u8 {
    body(context);
    u8::from(!FAULTED.take())
}
