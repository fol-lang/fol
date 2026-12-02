use core::{arch::asm, mem::offset_of, sync::atomic::Ordering};

use super::{
    arm_timer, arm_timer_after,
    paging::{self, PAGE, USER_CODE, USER_DATA, USER_TASKS},
    TICKS,
};

pub(crate) const ECALL: u64 = 8;
pub(crate) const TIMER: u64 = 0x8000_0000_0000_0005;
const MIN_SLICE: usize = 50;
const MAX_SLICE: usize = 10_000_000;

#[repr(C)]
struct Context {
    registers: [u64; 32],
    pc: u64,
    cause: u64,
    value: u64,
    kernel: usize,
}

const _: () = {
    assert!(offset_of!(Context, registers) == 0);
    assert!(offset_of!(Context, pc) == 256);
    assert!(offset_of!(Context, cause) == 264);
    assert!(offset_of!(Context, value) == 272);
    assert!(offset_of!(Context, kernel) == 280);
};

impl Context {
    const EMPTY: Self = Self {
        registers: [0; 32],
        pc: 0,
        cause: 0,
        value: 0,
        kernel: 0,
    };
}

struct Task {
    context: Context,
    event: Option<Event>,
    code: usize,
    data: usize,
    loaded: usize,
    sealed: bool,
    reply_pending: bool,
    stopped: bool,
}

impl Task {
    const EMPTY: Self = Self {
        context: Context::EMPTY,
        event: None,
        code: 0,
        data: 0,
        loaded: 0,
        sealed: false,
        reply_pending: false,
        stopped: false,
    };
}

#[derive(Clone, Copy)]
pub(crate) struct Event {
    pub(crate) cause: u64,
    pub(crate) value: u64,
    pub(crate) pc: u64,
    pub(crate) number: u64,
    pub(crate) args: [u64; 3],
}

static mut TASKS: [Task; USER_TASKS] = [Task::EMPTY; USER_TASKS];

extern "C" {
    fn __fol_virt_run_user(context: *mut Context, satp: usize);
}

fn task_ptr(slot: usize) -> Option<*mut Task> {
    if slot < USER_TASKS {
        Some(unsafe { (&raw mut TASKS).cast::<Task>().add(slot) })
    } else {
        None
    }
}

unsafe fn zero_frame(frame: usize) {
    for index in 0..(PAGE / 8) {
        (frame as *mut u64).add(index).write_volatile(0);
    }
}

pub(crate) fn create(slot: usize, code: usize, data: usize) -> bool {
    let Some(task) = task_ptr(slot) else {
        return false;
    };
    if !paging::is_frame(code) || !paging::is_frame(data) || code == data {
        return false;
    }
    unsafe {
        if (*task).code != 0 {
            return false;
        }
        for other in 0..USER_TASKS {
            let peer = (&raw mut TASKS).cast::<Task>().add(other);
            if [code, data].contains(&(*peer).code) || [code, data].contains(&(*peer).data) {
                return false;
            }
        }
        zero_frame(code);
        zero_frame(data);
        let mut initial = Task::EMPTY;
        initial.code = code;
        initial.data = data;
        initial.context.pc = USER_CODE as u64;
        initial.context.registers[2] = (USER_DATA + PAGE) as u64;
        task.write(initial);
    }
    true
}

pub(crate) fn push_word(slot: usize, word: u32) -> bool {
    let Some(task) = task_ptr(slot) else {
        return false;
    };
    unsafe {
        let task = &mut *task;
        if task.code == 0 || task.sealed || task.loaded >= PAGE {
            return false;
        }
        ((task.code + task.loaded) as *mut u32).write_volatile(word);
        task.loaded += 4;
    }
    true
}

pub(crate) fn seal(slot: usize) -> bool {
    let Some(task) = task_ptr(slot) else {
        return false;
    };
    unsafe {
        let task = &mut *task;
        if task.code == 0
            || task.sealed
            || task.loaded == 0
            || !paging::map_user(slot, task.code, task.data)
        {
            return false;
        }
        task.sealed = true;
    }
    true
}

pub(crate) fn remove(slot: usize) -> bool {
    let Some(task) = task_ptr(slot) else {
        return false;
    };
    unsafe {
        if (*task).code == 0 {
            return false;
        }
        paging::unmap_user(slot);
        zero_frame((*task).code);
        zero_frame((*task).data);
        task.write(Task::EMPTY);
    }
    true
}

pub(crate) fn reply(slot: usize, status: u64, word: u64) -> bool {
    let Some(task) = task_ptr(slot) else {
        return false;
    };
    unsafe {
        let task = &mut *task;
        if !task.reply_pending {
            return false;
        }
        task.context.registers[10] = status;
        task.context.registers[11] = word;
        task.reply_pending = false;
    }
    true
}

pub(crate) fn run(slot: usize, slice: usize) -> Option<Event> {
    if !(MIN_SLICE..=MAX_SLICE).contains(&slice) {
        return None;
    }
    let task = task_ptr(slot)?;
    let satp = paging::task_satp(slot)?;
    unsafe {
        if !(*task).sealed || (*task).stopped || (*task).reply_pending {
            return None;
        }
        let status: usize;
        let interrupts: usize;
        asm!(
            "csrrci {status}, sstatus, 2",
            "csrr {interrupts}, sie",
            status = out(reg) status,
            interrupts = out(reg) interrupts,
            options(nostack),
        );
        arm_timer_after(slice);
        asm!("csrs sie, {}", in(reg) 1usize << 5, options(nostack));
        __fol_virt_run_user(&raw mut (*task).context, satp);
        if (*task).context.cause == TIMER {
            TICKS.fetch_add(1, Ordering::Relaxed);
        }
        arm_timer();
        asm!(
            "csrw sie, {interrupts}",
            "csrs sstatus, {enabled}",
            interrupts = in(reg) interrupts,
            enabled = in(reg) status & 2,
            options(nostack),
        );
        let task = &mut *task;
        let context = &mut task.context;
        let event = Event {
            cause: context.cause,
            value: context.value,
            pc: context.pc,
            number: context.registers[17],
            args: [
                context.registers[10],
                context.registers[11],
                context.registers[12],
            ],
        };
        match event.cause {
            ECALL => {
                context.pc += 4;
                task.reply_pending = true;
            }
            TIMER => (),
            _ => task.stopped = true,
        }
        task.event = Some(event);
        Some(event)
    }
}

fn fol_slot(slot: i64) -> Option<usize> {
    (1..=USER_TASKS as i64)
        .contains(&slot)
        .then(|| slot as usize - 1)
}

pub(crate) fn fol_create(slot: i64, code: i64, data: i64) -> bool {
    fol_slot(slot).is_some_and(|slot| create(slot, code as usize, data as usize))
}

pub(crate) fn fol_push(slot: i64, word: i64) -> bool {
    fol_slot(slot)
        .zip(u32::try_from(word).ok())
        .is_some_and(|(slot, word)| push_word(slot, word))
}

pub(crate) fn fol_seal(slot: i64) -> bool {
    fol_slot(slot).is_some_and(seal)
}

pub(crate) fn fol_run(slot: i64, slice: i64) -> i64 {
    match fol_slot(slot).and_then(|slot| run(slot, slice as usize)) {
        None => -1,
        Some(Event { cause: ECALL, .. }) => 1,
        Some(Event { cause: TIMER, .. }) => 2,
        Some(_) => 3,
    }
}

pub(crate) fn fol_event(slot: i64, field: i64) -> i64 {
    let Some(task) = fol_slot(slot).and_then(task_ptr) else {
        return -1;
    };
    let Some(event) = (unsafe { (*task).event }) else {
        return -1;
    };
    match field {
        0..=2 => event.args[field as usize] as i64,
        3 => event.number as i64,
        4 => event.pc as i64,
        5 => event.cause as i64,
        6 => event.value as i64,
        _ => -1,
    }
}

pub(crate) fn fol_reply(slot: i64, status: i64, word: i64) -> bool {
    fol_slot(slot).is_some_and(|slot| reply(slot, status as u64, word as u64))
}

pub(crate) fn fol_remove(slot: i64) -> bool {
    fol_slot(slot).is_some_and(remove)
}
