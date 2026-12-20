//! The container's first process, where it is a process of its own: the one that became the
//! container's user and made its namespaces, and waits for the program as long as it runs,
//! making its sockets on the host's network where the container is on it
//! ([`super::sockets`]).
//!
//! It is made by `fork` of the program that started the container, so it starts as a copy of
//! that program's memory, which the copy keeps for as long as it runs wherever the original
//! writes to it. So, once the program has been forked from it, it runs its own program again
//! (`/proc/self/exe`) with nothing but [`MODE`] in its environment, and that runs only
//! [`first`] before the program's own `main`: the process then holds its own few pages and
//! nothing of the starter's. The program does not build the container's root until then, as
//! the process needs the host's files to start again.

use std::ffi::CStr;

/// The environment variable that says a program runs as a container's first process, and of
/// what: the program's process number, a comma, and `1` where the container is on the host's
/// network, or `0`.
const MODE: &CStr = c"DSX_CONTAINER_FIRST";
/// Where the descriptors are once the process runs again: the socket the program's listener
/// comes over, and the end of a pipe whose closing tells the program that it may go on.
const HANDOFF: i32 = 3;
const READY: i32 = 4;

/// Runs before `main` in every program that starts containers: as a container's first process
/// where [`MODE`] says so, which never returns; else it does nothing.
#[used]
#[link_section = ".init_array"]
static FIRST: extern "C" fn() = first;

extern "C" fn first() {
    // SAFETY: before `main`, with no thread but this one: the environment is read only.
    let value = unsafe { libc::getenv(MODE.as_ptr()) };
    if value.is_null() {
        return;
    }
    // SAFETY: a value of the environment ends with its zero byte.
    let text = unsafe { CStr::from_ptr(value) }.to_bytes();
    let Some((program, network)) = mode_of(text) else {
        // SAFETY: a process whose mode it cannot read ends.
        unsafe { libc::_exit(126) };
    };
    // SAFETY: the process was started again by `become_first` with these descriptors.
    unsafe { run(if network { HANDOFF } else { -1 }, READY, program) }
}

/// The program's process number and whether the container is on the host's network, from the
/// value of [`MODE`].
fn mode_of(text: &[u8]) -> Option<(libc::pid_t, bool)> {
    let comma = text.iter().position(|&byte| byte == b',')?;
    let (digits, rest) = (&text[..comma], &text[comma + 1..]);
    if digits.is_empty() || digits.len() > 9 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let program = digits
        .iter()
        .fold(0i32, |number, &digit| number * 10 + i32::from(digit - b'0'));
    let network = match rest {
        b"1" => true,
        b"0" => false,
        _ => return None,
    };
    (program > 0).then_some((program, network))
}

/// Lets the program go on, makes its sockets where `handoff` is the socket its listener comes
/// over, and ends as the program does.
///
/// # Safety
///
/// Called in the container's first process only, `program` its child.
unsafe fn run(handoff: i32, ready: i32, program: libc::pid_t) -> ! {
    // SAFETY: the caller's contract; plain calls.
    unsafe {
        libc::close(ready);
        if handoff >= 0 {
            super::sockets::serve(handoff, program);
        }
        let mut status = 0;
        while libc::waitpid(program, &mut status, 0) < 0 {
            if *libc::__errno_location() != libc::EINTR {
                libc::_exit(127);
            }
        }
        libc::_exit(if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else {
            128 + libc::WTERMSIG(status)
        })
    }
}

/// Runs this process's program again from `exe` (`/proc/self/exe`, opened before anything
/// could change it) as the container's first process of `program`, with only `handoff` (or
/// `-1`) and `ready` of its descriptors besides its input and outputs. Where the host refuses,
/// it goes on as it is, a copy of the starter, and says so.
///
/// # Safety
///
/// Called in the container's first process only, a child of `fork` while other threads ran:
/// only system calls and what is on its own stack.
pub(super) unsafe fn become_first(exe: i32, handoff: i32, ready: i32, program: libc::pid_t) -> ! {
    // The table entry of `first` is kept in the program, as this refers to it.
    let _ = std::hint::black_box(&FIRST);
    // SAFETY: the caller's contract; plain calls on this frame's own.
    unsafe {
        // Each out of the way of the places it goes to first, then to its place.
        let lift = |fd: i32| {
            if fd < 0 {
                -1
            } else {
                libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10)
            }
        };
        let (exe, handoff_up, ready_up) = (lift(exe), lift(handoff), lift(ready));
        let placed = ready_up >= 0
            && exe >= 0
            && (handoff < 0 || (handoff_up >= 0 && libc::dup2(handoff_up, HANDOFF) == HANDOFF))
            && libc::dup2(ready_up, READY) == READY;
        if placed {
            if handoff < 0 {
                libc::fcntl(HANDOFF, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            // Every other descriptor of the starter's closes as the program runs again.
            const CLOEXEC: libc::c_uint = 1 << 2;
            libc::syscall(libc::SYS_close_range, READY + 1, libc::c_uint::MAX, CLOEXEC);
            let mut value = [0u8; 32];
            let length = mode_text(&mut value, program, handoff >= 0);
            let mut variable = [0u8; 64];
            let name = MODE.to_bytes();
            variable[..name.len()].copy_from_slice(name);
            variable[name.len()] = b'=';
            variable[name.len() + 1..name.len() + 1 + length].copy_from_slice(&value[..length]);
            let arguments = [c"dsx-container-first".as_ptr(), std::ptr::null()];
            let environment = [variable.as_ptr().cast::<libc::c_char>(), std::ptr::null()];
            libc::syscall(
                libc::SYS_execveat,
                exe,
                c"".as_ptr(),
                arguments.as_ptr(),
                environment.as_ptr(),
                libc::AT_EMPTY_PATH,
            );
        }
        let said = b"the container's first process keeps a copy of the starter's memory, as the \
                     host did not run it again\n";
        libc::write(2, said.as_ptr().cast(), said.len());
        if placed {
            run(if handoff >= 0 { HANDOFF } else { -1 }, READY, program)
        } else {
            run(handoff, ready, program)
        }
    }
}

/// Writes the value of [`MODE`] for `program` into `into`, and says how long it is.
fn mode_text(into: &mut [u8; 32], program: libc::pid_t, network: bool) -> usize {
    let mut digits = [0u8; 12];
    let mut count = 0;
    let mut left = program.max(0) as u32;
    loop {
        digits[count] = b'0' + (left % 10) as u8;
        count += 1;
        left /= 10;
        if left == 0 {
            break;
        }
    }
    for at in 0..count {
        into[at] = digits[count - 1 - at];
    }
    into[count] = b',';
    into[count + 1] = if network { b'1' } else { b'0' };
    count + 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_the_first_process_reads_what_it_runs_as_from_its_one_variable() {
        let mut text = [0u8; 32];
        let length = mode_text(&mut text, 4_194_304, true);
        assert_eq!(&text[..length], b"4194304,1");
        assert_eq!(mode_of(&text[..length]), Some((4_194_304, true)));
        let length = mode_text(&mut text, 7, false);
        assert_eq!(mode_of(&text[..length]), Some((7, false)));
        for wrong in [
            &b""[..],
            b"12",
            b",1",
            b"12,",
            b"12,2",
            b"-3,1",
            b"0,1",
            b"1x,0",
        ] {
            assert_eq!(mode_of(wrong), None, "{}", String::from_utf8_lossy(wrong));
        }
    }
}
