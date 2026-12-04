//! Commands for threads and virtual terminals: `threads`, `tty`, `spawn`.
//!
//! These exist to make the scheduler observable. Without them the multi-thread
//! support would be invisible from the shell, and "it seems to work" would be
//! the only evidence available.

use crate::commands::klog;
use crate::text::String;
use crate::thread;
use crate::tty;

/// `threads` - list every thread and its state.
pub fn threads() {
    let all = thread::snapshot();
    let cur = thread::current_id();

    klog("  id  tty  state    stack  name");
    for (i, t) in all.iter().enumerate() {
        if t.state == thread::ThreadState::Dead {
            continue;
        }
        let mut line = String::from_str("  ");
        line.push_u32(i as u32);
        line.push_str("   ");
        line.push_u32(t.tty as u32 + 1);
        line.push_str("    ");
        line.push_str(t.state.text());
        // Pad the state column so names line up.
        for _ in 0..(9usize.saturating_sub(t.state.text().len())) {
            line.push(b' ');
        }
        line.push_u32(t.stack_used / 1024);
        line.push_str(" KiB  ");
        line.push_str(t.name_str());
        if i == cur {
            line.push_str("  <- running");
        }
        klog(line.as_str());
    }

    let mut s = String::from_str("  ");
    s.push_u32(thread::count_alive() as u32);
    s.push_str(" of ");
    s.push_u32(thread::MAX_THREADS as u32);
    s.push_str(" thread slots in use");
    klog(s.as_str());
}

/// `tty <n>` - switch to terminal 1..3.
pub fn tty(arg: &str) {
    if arg.is_empty() {
        let mut s = String::from_str("current terminal: ");
        s.push_str(tty::label(tty::active()));
        klog(s.as_str());
        klog("usage: tty <1-3>");
        return;
    }
    let n = match parse_u32(arg) {
        Some(v) if v >= 1 && v <= tty::COUNT as u32 => v,
        _ => {
            klog("usage: tty <1-3>");
            return;
        }
    };

    // Remember what the current terminal shows before leaving it.
    tty::stash_active();
    if tty::switch_to(n as u8 - 1) {
        let mut s = String::from_str("switched to ");
        s.push_str(tty::label(n as u8 - 1));
        klog(s.as_str());
    }
}

/// `kill [id]` - end a background task by thread id.
///
/// With no argument it acts on the task bound to the active terminal, which is
/// exactly what Ctrl+Alt+Tab does. The shell itself is never a target.
pub fn kill(arg: &str) {
    let arg = arg.trim();
    if arg.is_empty() {
        end_active_task();
        return;
    }
    let Some(id) = parse_u32(arg) else {
        klog("usage: kill [thread id]   (run 'threads' to see ids)");
        return;
    };
    let id = id as usize;
    if id == 0 {
        klog("cannot stop the shell (thread 0)");
        return;
    }
    if id >= thread::MAX_THREADS {
        klog("no such thread - run 'threads' to see ids");
        return;
    }
    if thread::kill(id) {
        let mut s = String::from_str("stopped thread ");
        s.push_u32(id as u32);
        klog(s.as_str());
    } else {
        klog("that thread is not running - run 'threads' to see ids");
    }
}

/// Ctrl+Alt+Tab: end the task bound to the terminal currently on screen.
///
/// MAKAOS has cooperative threads, not preemptive processes. `run` and `xrun`
/// execute a program inside the shell thread, so there is no independent
/// process to kill there; the shortcut targets a spawned background task.
pub fn end_active_task() {
    let n = tty::active();
    let owner = tty::owner(n);
    if owner == 0xFF {
        klog("no background task on this terminal");
        klog("hint: programs started with 'run' finish on their own; use 'threads' to list tasks");
        return;
    }
    if owner == 0 || owner as usize == thread::current_id() {
        klog("the shell runs here - it cannot be stopped");
        return;
    }
    if thread::kill(owner as usize) {
        let mut s = String::from_str("stopped task on ");
        s.push_str(tty::label(n));
        s.push_str(" (thread ");
        s.push_u32(owner as u32);
        s.push(b')');
        klog(s.as_str());
    } else {
        klog("that task already stopped - run 'threads' to see what is left");
    }
}

/// Body of the demo background thread.
///
/// It prints its heartbeat on its own terminal, so switching to that terminal
/// shows it has been running all along. Printing goes through `tty::print_line`
/// rather than the shell so it never fights the foreground shell for the
/// prompt.
fn heartbeat() {
    let mut n = 0u32;
    loop {
        let mut s = String::from_str("[tty2] heartbeat ");
        s.push_u32(n);
        tty::print_line(s.as_str());
        n = n.wrapping_add(1);
        // Refresh only when this terminal is the visible one.
        if tty::active() == 1 {
            tty::refresh();
        }
        for _ in 0..50 {
            thread::yield_now();
            crate::interrupts::sleep_ms(20);
        }
    }
}

/// `spawn [n]` - start background threads to demonstrate scheduling.
pub fn spawn(arg: &str) {
    let want = parse_u32(arg).unwrap_or(1).max(1).min(2) as usize;

    let mut started = 0usize;
    for _ in 0..want {
        if thread::spawn("heartbeat", 1, heartbeat).is_some() {
            started += 1;
        }
    }

    if started == 0 {
        klog("no free thread slots - run 'threads' to see what is running");
        return;
    }
    let mut s = String::from_str("started ");
    s.push_u32(started as u32);
    s.push_str(" background thread(s) on TTY2");
    klog(s.as_str());
    klog("run 'tty 2' to watch, 'threads' to inspect");
}

fn parse_u32(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for c in s.bytes() {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add((c - b'0') as u32)?;
    }
    Some(v)
}

/// Initialise the terminals and bind the shell to TTY1.
///
/// Called once, after the display and interrupts are up.
pub fn init() {
    tty::switch_to(0);
    tty::set_owner(0, 0);
    crate::serial::log("tty: TTY1 active, TTY2 and TTY3 available");
}
