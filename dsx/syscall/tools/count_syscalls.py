"""Counts the system calls in a Perfetto trace: per second, by call and by thread.

The trace comes from a running guest, with the events raw_syscalls/sys_enter on:

    uv run --no-project dsx/syscall/tools/count_syscalls.py trace.pftrace

It reads the trace's protobuf directly, so it needs no tool beside Python. The call names are
those of x86-64 Linux.
"""
import sys, collections

def varint(b, i):
    v = 0; s = 0
    while True:
        c = b[i]; i += 1
        v |= (c & 0x7F) << s; s += 7
        if c < 0x80: return v, i

def fields(b):
    i = 0; n = len(b)
    while i < n:
        key, i = varint(b, i); f, w = key >> 3, key & 7
        if w == 0: v, i = varint(b, i)
        elif w == 2:
            l, i = varint(b, i); v = b[i:i+l]; i += l
        elif w == 1: v = b[i:i+8]; i += 8
        elif w == 5: v = b[i:i+4]; i += 4
        else: raise ValueError(w)
        yield f, w, v

X86 = {0:'read',1:'write',3:'close',7:'poll',8:'lseek',9:'mmap',10:'mprotect',11:'munmap',12:'brk',13:'rt_sigaction',14:'rt_sigprocmask',16:'ioctl',17:'pread64',18:'pwrite64',19:'readv',20:'writev',24:'sched_yield',28:'madvise',35:'nanosleep',39:'getpid',41:'socket',44:'sendto',45:'recvfrom',46:'sendmsg',47:'recvmsg',56:'clone',72:'fcntl',96:'gettimeofday',102:'getuid',157:'prctl',186:'gettid',202:'futex',217:'getdents64',228:'clock_gettime',230:'clock_nanosleep',232:'epoll_wait',233:'epoll_ctl',257:'openat',262:'newfstatat',270:'pselect6',271:'ppoll',281:'epoll_pwait',283:'timerfd_create',286:'timerfd_settime',288:'accept4',290:'eventfd2',299:'recvmmsg',307:'sendmmsg',318:'getrandom',332:'statx',441:'epoll_pwait2',5:'fstat',21:'access',32:'dup',59:'execve',61:'wait4',62:'kill',131:'sigaltstack',158:'arch_prctl',234:'tgkill',247:'waitid',254:'inotify_add_watch',267:'readlinkat',269:'faccessat',273:'set_robust_list',302:'prlimit64',334:'rseq',435:'clone3',439:'faccessat2',285:'fallocate',74:'fsync',75:'fdatasync',77:'ftruncate',87:'unlink',263:'unlinkat',264:'renameat',316:'renameat2',25:'mremap',26:'msync',27:'mincore',23:'select',15:'rt_sigreturn',127:'rt_sigpending',128:'rt_sigtimedwait',229:'clock_getres',204:'sched_getaffinity',203:'sched_setaffinity',140:'getpriority',141:'setpriority',144:'sched_setscheduler',319:'memfd_create',425:'io_uring_setup',426:'io_uring_enter'}

data = open(sys.argv[1], 'rb').read()
calls = collections.Counter(); by_pid = collections.Counter(); kinds = collections.Counter()
ioctl_cmd = collections.Counter(); binder = 0; t0 = None; t1 = None; names = {}
for f, w, packet in fields(data):
    if f != 1: continue
    for pf, pw, pv in fields(packet):
        if pf == 1 and pw == 2:            # ftrace_events
            for bf, bw, bv in fields(pv):
                if bf != 2: continue        # event
                ts = pid = None; kind = None; body = None
                for ef, ew, ev in fields(bv):
                    if ef == 1: ts = ev
                    elif ef == 2: pid = ev
                    elif ew == 2: kind, body = ef, ev
                if ts is not None:
                    t0 = ts if t0 is None else min(t0, ts); t1 = ts if t1 is None else max(t1, ts)
                kinds[kind] += 1
                if kind == 329:             # sys_enter
                    sid = None; args = []
                    for sf, sw, sv in fields(body):
                        if sf == 1: sid = sv
                        elif sf == 2:
                            if sw == 0: args.append(sv)
                            else:
                                j = 0
                                while j < len(sv):
                                    a, j = varint(sv, j); args.append(a)
                    calls[sid] += 1; by_pid[pid] += 1
                    if sid == 16 and len(args) > 1: ioctl_cmd[args[1] & 0xFFFFFFFF] += 1
        elif pf == 2 and pw == 2:           # process_tree
            for tf, tw, tv in fields(pv):
                if tf == 1 and tw == 2:
                    p = None; cmd = None
                    for qf, qw, qv in fields(tv):
                        if qf == 1: p = qv
                        elif qf == 3 and cmd is None: cmd = qv.decode(errors='replace')
                    names[p] = cmd
secs = (t1 - t0) / 1e9
total = sum(calls.values())
print(f"seconds {secs:.1f}  system calls {total}  per second {total/secs:.0f}")
print("event kinds:", dict(kinds.most_common(4)))
print("by call:")
for sid, n in calls.most_common(14):
    print(f"  {X86.get(sid, sid)!s:16} {n/secs:9.0f}/s  {100*n/total:5.1f}%")
b = ioctl_cmd.get(0xC0306201, 0)
print(f"  binder ioctl (BINDER_WRITE_READ) {b/secs:.0f}/s; other ioctl {(calls[16]-b)/secs:.0f}/s")
print("by thread id (top):")
for pid, n in by_pid.most_common(8):
    print(f"  {pid:7} {n/secs:9.0f}/s")
