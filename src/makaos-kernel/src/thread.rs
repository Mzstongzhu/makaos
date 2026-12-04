//! Cooperative threads and virtual terminals.
//!
//! Design
//! ------
//! Three threads, each owning one virtual terminal. Scheduling is
//! **cooperative**: a thread runs until it calls `yield_now` or blocks on
//! `wait_event`. There is no timer preemption.
//!
//! That choice is deliberate. Preemptive scheduling needs a full register save
//! on the interrupt stack, per-thread kernel stacks, careful handling of a
//! thread being interrupted inside `malloc`-like code, and a way to make every
//! lock preemption-safe. Cooperative scheduling needs exactly one thing: every
//! loop that waits must yield. Since the only long-running code here is the
//! shell waiting for a key, that is a single call.
//!
//! Context switch
//! --------------
//! `switch_context` saves the six callee-saved registers the System V ABI
//! requires (`rbx`, `rbp`, `r12`-`r15`), stores the outgoing stack pointer,
//! loads the incoming one, and returns. Everything else is handled by the ABI:
//! caller-saved registers were already spilled by the compiler at the call
//! site, and the thread's stack holds the return address.
//!
//! A brand new thread starts at `thread_trampoline`, which never returns: it
//! calls the thread body and then parks the thread forever.
//!
//! Why the stacks are static
//! -------------------------
//! There is no heap. Each thread owns a fixed stack in `.bss`, sized so that a
//! shell command with its text-formatting buffers fits comfortably. Running out
//! of stack faults into the guard area below the stack, which the exception
//! handler reports rather than silently corrupting the next thread.

use core::sync::atomic::{AtomicUsize, Ordering};

/// Threads the system supports: one per terminal.
pub const MAX_THREADS: usize = 3;

/// Stack per thread. 32 KiB is generous for the shell's 80x25 grid and its
/// command buffers, and costs nothing because it lives in .bss.
const STACK_SIZE: usize = 32 * 1024;

/// Bytes of guard between stacks. A thread that overruns its stack lands here
/// and faults instead of corrupting its neighbour.
const GUARD_SIZE: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadState {
    /// Never run yet, or runnable and waiting for its turn.
    Ready,
    Running,
    /// Waiting for an event; the scheduler skips it.
    Blocked,
    /// Finished; its slot can be reused.
    Dead,
}

impl ThreadState {
    pub fn text(self) -> &'static str {
        match self {
            ThreadState::Ready => "ready",
            ThreadState::Running => "running",
            ThreadState::Blocked => "blocked",
            ThreadState::Dead => "dead",
        }
    }
}

/// A thread control block.
#[derive(Clone, Copy)]
pub struct Thread {
    /// Saved stack pointer while the thread is not running.
    pub rsp: u64,
    /// Top of the thread's stack (unused space above `rsp` when it runs).
    pub stack_top: u64,
    pub state: ThreadState,
    /// What the thread is waiting for, or 0.
    pub event: u64,
    /// Terminal this thread owns.
    pub tty: u8,
    /// Human-readable name for `threads`.
    pub name: [u8; 16],
    /// Bytes of stack the thread has used at its deepest point.
    pub stack_used: u32,
}

impl Thread {
    const fn empty() -> Thread {
        Thread {
            rsp: 0,
            stack_top: 0,
            state: ThreadState::Dead,
            event: 0,
            tty: 0,
            name: [0u8; 16],
            stack_used: 0,
        }
    }

    pub fn name_str(&self) -> &str {
        let mut n = 0;
        while n < self.name.len() && self.name[n] != 0 {
            n += 1;
        }
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }
}

#[repr(C, align(16))]
struct StackSpace([u8; (STACK_SIZE + GUARD_SIZE) * MAX_THREADS]);

static mut STACKS: StackSpace = StackSpace([0u8; (STACK_SIZE + GUARD_SIZE) * MAX_THREADS]);
static mut THREADS: [Thread; MAX_THREADS] = [Thread::empty(); MAX_THREADS];
static CURRENT: AtomicUsize = AtomicUsize::new(0);
static mut NEXT_ID: u32 = 0;

/// Thread bodies, indexed by the argument passed to the trampoline.
static mut BODIES: [Option<fn()>; MAX_THREADS] = [None; MAX_THREADS];

extern "C" {
    /// Save the current context and load `next_rsp`.
    fn switch_context(save_rsp: *mut u64, next_rsp: u64);
    /// Entry point of every new thread.
    fn thread_trampoline();
}

core::arch::global_asm!(
    r#"
    .section .text
    .global switch_context
// void switch_context(uint64_t *save_rsp, uint64_t next_rsp)
//   rdi = where to store the outgoing stack pointer
//   rsi = stack pointer to resume
    switch_context:
        push rbx
        push rbp
        push r12
        push r13
        push r14
        push r15
        mov [rdi], rsp
        mov rsp, rsi
        pop r15
        pop r14
        pop r13
        pop r12
        pop rbp
        pop rbx
        ret

    .global thread_trampoline
// A new thread begins here with interrupts enabled and no return address: the
// stack was prepared by thread_create, which placed this address on it. The
// thread id arrives in r12, restored by switch_context.
    thread_trampoline:
        mov rdi, r12
        call thread_start
        // thread_start never returns; park this thread if it somehow does.
        cli
    1:  hlt
        jmp 1b
    "#
);

/// Called by the trampoline with the thread id.
#[no_mangle]
pub extern "C" fn thread_start(id: u64) {
    let idx = id as usize;
    let body = unsafe { BODIES.get(idx).copied().flatten() };
    if let Some(f) = body {
        f();
    }
    exit();
}

/// Stack pointer for thread `idx`, set up so the trampoline runs first.
///
/// The frame must mirror `switch_context` exactly. That function pushes
/// rbx, rbp, r12, r13, r14, r15 in that order, so the *lowest* address holds r15
/// and the highest holds rbx. Resuming pops r15 first and rbx last, then `ret`
/// takes whatever sits at the next slot up.
///
/// Getting this order backwards is invisible until the first switch, and then
/// it shows up as a page fault from the trampoline -- which is exactly what
/// happened when this frame was written in push order instead of pop order.
fn prepare_stack(idx: usize) -> u64 {
    unsafe {
        let base = core::ptr::addr_of!(STACKS) as *mut u8;
        let slot = base.add(idx * (STACK_SIZE + GUARD_SIZE));
        let top = slot.add(GUARD_SIZE + STACK_SIZE) as u64;
        let mut sp = top & !0xF;

        // Layout, from low to high address:
        //   [entry point] [rbx] [rbp] [r12=idx] [r13] [r14] [r15]  <- sp
        //
        // `ret` after the pops lands on the entry point, and r12 carries the
        // thread id into the trampoline.
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, thread_trampoline as u64);
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, 0); // rbx
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, 0); // rbp
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, idx as u64); // r12
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, 0); // r13
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, 0); // r14
        sp -= 8;
        core::ptr::write_volatile(sp as *mut u64, 0); // r15

        sp
    }
}

/// Create a thread that runs `body` on terminal `tty`.
pub fn spawn(name: &str, tty: u8, body: fn()) -> Option<usize> {
    for i in 0..MAX_THREADS {
        let t = unsafe { &mut THREADS[i] };
        if t.state != ThreadState::Dead {
            continue;
        }
        unsafe { BODIES[i] = Some(body) };
        let mut n = [0u8; 16];
        let nb = name.as_bytes();
        let len = nb.len().min(15);
        n[..len].copy_from_slice(&nb[..len]);

        unsafe {
            THREADS[i] = Thread {
                rsp: prepare_stack(i),
                stack_top: {
                    let base = core::ptr::addr_of!(STACKS) as *mut u8;
                    (base.add(i * (STACK_SIZE + GUARD_SIZE) + GUARD_SIZE + STACK_SIZE)) as u64
                },
                state: ThreadState::Ready,
                event: 0,
                tty,
                name: n,
                stack_used: 0,
            };
            NEXT_ID += 1;
        }
        // Remember which terminal this task belongs to: the Ctrl+Alt+Tab
        // shortcut ends the task bound to the terminal you are looking at.
        crate::tty::set_owner(tty, i as u8);
        return Some(i);
    }
    None
}

/// Register the boot thread as thread 0, running on TTY1.
///
/// The kernel already has a stack and a saved context by the time this runs, so
/// the saved-stack-pointer field stays 0 until the first switch away from this
/// thread. That is correct: switching away records the real pointer, and
/// switching back restores it.
pub fn register_main() {
    unsafe {
        let mut n = [0u8; 16];
        n[..5].copy_from_slice(b"shell");
        THREADS[0] = Thread {
            rsp: 0,
            stack_top: 0,
            state: ThreadState::Running,
            event: 0,
            tty: 0,
            name: n,
            stack_used: 0,
        };
    }
    CURRENT.store(0, Ordering::Relaxed);
}

/// Id of the running thread.
pub fn current_id() -> usize {
    CURRENT.load(Ordering::Relaxed)
}

/// The running thread's control block (read-only view).
pub fn current() -> Thread {
    unsafe { THREADS[CURRENT.load(Ordering::Relaxed)] }
}

/// Pick the next runnable thread, skipping `start`.
fn pick_next(start_with: usize) -> Option<usize> {
    for k in 1..=MAX_THREADS {
        let i = (start_with + k) % MAX_THREADS;
        let t = unsafe { &THREADS[i] };
        if t.state == ThreadState::Ready || t.state == ThreadState::Running {
            return Some(i);
        }
    }
    None
}

/// Give up the CPU so another ready thread can run.
pub fn yield_now() {
    let cur = current_id();
    let Some(next) = pick_next(cur) else {
        return;
    };
    if next == cur {
        return;
    }

    unsafe {
        THREADS[cur].state = ThreadState::Ready;
        THREADS[next].state = ThreadState::Running;
        let save = core::ptr::addr_of_mut!(THREADS[cur].rsp);
        let next_rsp = THREADS[next].rsp;
        CURRENT.store(next, Ordering::Relaxed);
        switch_context(save, next_rsp);
        // Back in the original thread.
        THREADS[cur].state = ThreadState::Running;
    }
}

/// Block until `wake` releases the event.
pub fn wait_event(event: u64) {
    let cur = current_id();
    unsafe {
        THREADS[cur].state = ThreadState::Blocked;
        THREADS[cur].event = event;
    }
    let Some(next) = pick_next(cur) else {
        // Nobody else can run: unblock immediately rather than deadlocking.
        unsafe {
            THREADS[cur].state = ThreadState::Running;
            THREADS[cur].event = 0;
        }
        return;
    };
    unsafe {
        THREADS[next].state = ThreadState::Running;
        let save = core::ptr::addr_of_mut!(THREADS[cur].rsp);
        let next_rsp = THREADS[next].rsp;
        CURRENT.store(next, Ordering::Relaxed);
        switch_context(save, next_rsp);
        THREADS[cur].state = ThreadState::Running;
        THREADS[cur].event = 0;
    }
}

/// Make every thread waiting on `event` runnable.
pub fn wake(event: u64) {
    for i in 0..MAX_THREADS {
        unsafe {
            let t = &mut THREADS[i];
            if t.state == ThreadState::Blocked && t.event == event {
                t.state = ThreadState::Ready;
                t.event = 0;
            }
        }
    }
}

/// End a thread other than the running one.
///
/// The shell is id 0 and is never a valid target: a shortcut pressed at the
/// prompt must not tear down the only interactive thread. Returning false also
/// covers an out-of-range id, an empty slot and self-termination.
pub fn kill(id: usize) -> bool {
    if id == 0 || id >= MAX_THREADS || id == current_id() {
        return false;
    }
    let tty = unsafe {
        let t = &mut THREADS[id];
        if t.state == ThreadState::Dead {
            return false;
        }
        let tty = t.tty;
        t.state = ThreadState::Dead;
        t.event = 0;
        BODIES[id] = None;
        tty
    };
    // Several demo tasks may share a terminal. Keep the binding pointing at
    // a surviving task, or clear it when this was the last one.
    let mut replacement = 0xFF;
    let threads = unsafe { &*core::ptr::addr_of!(THREADS) };
    for (i, t) in threads.iter().enumerate() {
        if t.state != ThreadState::Dead && t.tty == tty {
            replacement = i as u8;
            break;
        }
    }
    crate::tty::set_owner(tty, replacement);
    true
}

/// End the running thread and hand off to another.
pub fn exit() -> ! {
    let cur = current_id();
    unsafe {
        THREADS[cur].state = ThreadState::Dead;
    }
    if let Some(next) = pick_next(cur) {
        unsafe {
            THREADS[next].state = ThreadState::Running;
            let next_rsp = THREADS[next].rsp;
            CURRENT.store(next, Ordering::Relaxed);
            switch_context(core::ptr::addr_of_mut!(THREADS[cur].rsp), next_rsp);
        }
    }
    // Last thread standing: idle with interrupts enabled so the machine stays
    // responsive and no hypervisor decides the guest has crashed.
    crate::port::halt_forever()
}

/// Read-only access to every thread, for `threads`.
pub fn snapshot() -> [Thread; MAX_THREADS] {
    unsafe { THREADS }
}

pub fn count_alive() -> usize {
    unsafe { THREADS.iter().filter(|t| t.state != ThreadState::Dead).count() }
}
