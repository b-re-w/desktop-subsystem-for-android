/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
/*
 * The first program of a test kernel: a static ARM64 program with no library, as a guest's
 * own programs are. It is the ARM64 form of the x86-64 program in init.S: the same checks, by
 * the same numbers, ending with the same statuses and writing the same lines, made in ARM64's
 * own calls, registers and structures. It takes signals in the five ways a program meets them,
 * and checks each time that the handler ran and that its own registers came back whole (x19 to
 * x29, sp, and vector registers, one of them a register the handler spoils):
 *
 *   1. a signal it sends itself, taken on the way back from the call that sent it;
 *   2. a timer's signal that breaks off a call that waits, which then fails with EINTR;
 *   3. a timer's signal that arrives while its code runs and asks the kernel for nothing;
 *   4. a fault of its own code, handled on a stack for signals, with the handler reading
 *      what the fault was and sending the code on past it;
 *   5. a timer's signal that breaks off a call that waits, for a handler that asks for such
 *      calls to go on: the call is made again by the kernel and ends as if nothing came.
 *
 * The handler of the third case names no way back of its own, and returns through the one the
 * kernel gives.
 *
 * Then it checks that the kernel runs its threads at the same time: 6. it starts a thread for
 * each processor the kernel has, and the threads pass a token round among themselves.
 *
 * Then it checks that the processor it sees is the host's own: 7. /proc/cpuinfo names a
 * processor for each one the kernel has, each with the implementer, part, variant and revision of
 * the MIDR_EL1 the program reads itself.
 *
 * Then it checks that what is typed reaches it: 8. it reads a line from its console, the one
 * the host process is given on its own input ("dsx").
 *
 * Then it checks the terminals a shell runs on: 9. it opens a pseudo terminal, writes a
 * line to its master end and reads it from the other.
 *
 * Then it checks what locks are made of: 10. a thread sleeps on a word until another wakes
 * it, threads on every processor change one word at once, half of the changes made by the
 * kernel, and the end of each thread is waited for, as a threads library joins one. A call on a
 * word at no address of a program's is refused, and a wait that a signal breaks off goes on as the
 * program asked for it.
 *
 * Then it checks that a process can make another: 11. it forks, the child finds its maker's
 * registers and memory as they were, each changes the memory without the other seeing it, and
 * the program waits for the child's end and status.
 *
 * Then it checks what a debugger does: 12. it traces a child, reads and writes the child's
 * registers and memory while the child is stopped, has it run one instruction, and stops it
 * at a breakpoint it puts in the child's code.
 *
 * Then it checks two sockets: 13. what is written to one end of a pair is read from the other.
 *
 * Then it checks what the kernel tells of itself: 14. the functions the program's own task is
 * in, and an event of the kernel that the program turned on.
 *
 * Then it checks that a process is its last thread's: 15. a child starts a thread that has
 * not run yet when the child's first thread ends, and the new thread ends the child.
 *
 * Then it says what four things cost: 16. a system call that does next to nothing, a page of
 * memory that is mapped, written once and taken away again, a process that is made, ends and
 * is waited for, and one that runs this program from its file before it ends. A program that is
 * run with an argument longer than the pages the kernel attaches together finds the one behind it.
 *
 * Then it checks that a process finds its maker's memory without asking for each page: 17. a
 * child reads many pages the program wrote, finds what was written in each, takes far fewer
 * faults than there are pages, and says what one page cost.
 *
 * Then it checks a folder of the host: 18. it mounts the one the host process calls "shared",
 * finds a file there with its size and owner, reads it, is refused writing it, lists the
 * folder, finds no file that is not there, and says what looking at a file and reading it cost.
 * It mounts the folder again to be written, makes a file there, writes it, makes it shorter and
 * moves it to another folder over what was there, where the host finds it. It makes and removes
 * a folder, and says what a file that is made, written and removed costs. The time the host
 * gave a file just written is the time of day here as well.
 *
 * Then it checks that the host's files are memory: 19. it maps one, and what it, a process it
 * made and a write to the file put there each finds at once in the memory and in the file. A
 * mapping of its own changes without the file. The file goes to the disk and is cut to nothing
 * while it is mapped, also where the folder is mounted a second time, to be read only, and the
 * memory is the file again as it is by then. It maps a file of 40
 * MiB, writes a byte in each 64 KiB, and says what that costs.
 *
 * Then it checks that memory which holds no code is not run: 20. a child goes on in its data, and
 * ends with SIGSEGV.
 *
 * Then it checks a file whose disk is gone: 21. it maps one, asks for it to be lost, and waits
 * until it is. A child that reads a page of it and one that writes a page of its own of it end
 * with SIGBUS, and a call that has the kernel copy from the page or change a word of it fails.
 * The host process is run by the example `lose` for this; without it the file is not there, and
 * the check is passed over.
 *
 * Then it checks that it has every address a program of the host has: 22. it maps a page at the
 * lowest of them, one in the middle and one near the top, and runs code in each.
 *
 * Then it checks that nobody can foresee where a program's memory is: 23. it asks for the most
 * bits chosen at random that ARM64 has, and runs itself again and again, each time with its
 * stack and its first mapping far from where they were.
 *
 * Then it checks that a process can give up system calls: 24. a child sets a filter that fails
 * one call, allows another from one place only, and answers a third with SIGSYS, which ends it.
 *
 * Then it checks what programs wait with and share memory with: 25. a timer's file wakes it
 * through epoll, a child finds and changes what it wrote to a file that is memory, and memory it
 * says it does not need any more reads as zeros.
 *
 * Then it checks a disk that is a file of the host: 26. it mounts the file system on it, whose
 * files are to be the host's own pages, finds the right number at the start of each page of a
 * long file there, reads the file, writes to its own mapping of it without changing it, has the
 * copies that makes in its own memory and none in the kernel's, runs a program from it, and says
 * what a page and such a program cost. A second program there (tests/cost.c) times the kernel's
 * answers one by one and ends well when none takes far too long, a third (tests/places.c) says
 * whether its memory is where it asked for it, and a fourth (tests/traced.c) has its threads stopped,
 * read and let go of by another process, and keeps their registers and memory. tests/disk.sh makes the
 * disk. A kernel that was given none passes over the check.
 *
 * Then it checks the Internet's protocols: 27. it turns the guest's own network device on, and
 * reads from a connection what it wrote to the other end, once at 127.0.0.1 and once at ::1.
 *
 * Then it checks the first files the host gave: 28. it finds one among its own, and says so.
 * Without them it passes over the check.
 *
 * Then it checks that a process that made another keeps its memory: 29. it writes a page the
 * child has not touched yet, and each finds its own bytes there.
 *
 * Then it checks a disk it may write: 30. it writes a word to one in two places, has them go to
 * the disk, says it has no use for the second one any more, and finds only the first in the host's
 * file. Then it writes 128 KiB to 2 MiB in one call each, every word its own place on the disk,
 * and finds each where it belongs in the host's file: the kernel holds such a write in one large
 * block of pages. Without such a disk it passes over the check.
 *
 * Then it checks what BPF's programs may do: 31. the kernel takes one that reads four bytes of a
 * packet at an address that is no multiple of four, as x86-64 and arm64 kernels do, and has made
 * it into the processor's code.
 *
 * Then it checks that the kernel's own work does not wait for a tick: 32. it puts many large
 * elements into a map of BPF's one after another, each of which the kernel takes from a small
 * store that such work fills up again.
 *
 * Then it checks probes in programs: 33. it asks for each instruction of a function of its own to
 * be counted, also one that has a fault, and for the function's return. The function does what it
 * does without probes and each is counted once, save one that a program of BPF's says no to. A
 * program on the disk is counted as it begins, and begins and ends as before.
 *
 * Then it checks whose time is counted: 34. some of it is the program's own code's.
 *
 * Then it checks connections to programs of the host: 35. one sends back what it is sent. The
 * program sends it much at once and has it all back, says what a word there and back costs,
 * and finds the connection ended when it ended it. Where the host gave no such program it
 * passes over the check.
 *
 * Then it checks pages that a program brings itself: 36. a page that is not there is waited for
 * until the program's handler of a signal brings it, and the kernel does not wait for one. The
 * program asks which of its pages were written since it last asked, and is told of those that it
 * wrote and that the kernel wrote for it, once. Pages of shared memory that it brings, one of
 * zeros and one that was there, are the ones that others see.
 *
 * Then it checks connections that leave the computer, where the host gave it the address of a
 * program that sends back what it is sent: 37. one is made, waited for or not, carries much at
 * once and one word, and ends in one direction and then the other. Where nobody takes a
 * connection the program hears so. Where the host gave the address of another computer, that one
 * answers. The host's networks are among the links and the IPv4 addresses the kernel tells of,
 * after its own, and each has a folder in /sys/class/net. It finds a connection and a socket for
 * datagrams among those the kernel tells of, and ends each as one program may another's: the
 * socket for datagrams then has no way out that it had. It sends the host's program an echo
 * request of ICMP as ping does, and the answer comes back. It also listens itself, and is told of who comes from elsewhere as of who comes from
 * within. Where the guest has a route of its own, the kernel goes by that and not by the host: one
 * that says there is no way there is the program's answer, and one over a device gives the socket
 * the address that the route names. A rule of its own that forbids a user every way is the answer
 * too, and the last rule, for everything that no route took, leaves the way to the host. A
 * program's VPN (TUN) carries what an app sends to the VPN app's file and its answer back, a
 * socket the VPN app protected goes to the host, and when the VPN ends its device is gone and the
 * way is the host's. It asks
 * for a name, in a datagram and in a stream, and the host's resolver answers, unless a program of
 * the guest answers names itself.
 * A program of its control group is shown all of that as packets: it finds each byte counted, and
 * when it says no, nothing goes and nothing comes. A connection to a program of the host that runs
 * in the kernel's own process, the sensors, has memory that both share: it reads as zeros, keeps
 * what is written, also after the connection is closed, and is made only once. Where the host has
 * no such program it passes over that.
 *
 * Then it checks memory that comes and goes: 38. again and again it maps a megabyte, shared and
 * then its own by turns, finds every page zeros, writes each, has the kernel free half of them,
 * finds that half zeros and the rest as written, and unmaps it all. Memory the kernel frees goes
 * back to the host, and what the program sees stays what it wrote.
 *
 * Then it checks the guest's data: 39. it mounts an ext4 from a third disk, and over it a file
 * system whose files hold their bytes in files of the host's folder. It adds a key and has a
 * folder encrypted with it. A file it wrote and synced the last time the kernel ran is there with
 * what it holds; the first time, it writes and syncs one, and the kernel ends without unmounting
 * anything. It writes 8 MiB to a file and reads them again, and the kernel has no page of it, not
 * of the file, not of the ext4's file below it, not where the ext4 would have put it on the disk,
 * and not in memory that is no file's. The ext4 may grow meanwhile, which reads what it adds to the
 * disk's end. A page it maps holds the file, and what it writes there
 * is in the file after it unmaps it. Mapped whole and read in order, the file is read from the
 * host many pages at a time: an eighth as many reads as pages at most, as /proc/self/mountstats
 * counts them. The host's file of that file holds none of what it wrote, only cipher text. A file
 * it removes leaves its host's file, empty, for the next file of the number. It writes a page far
 * past the end of a new file, and what is before it takes no room of the host's disk, as whoever
 * started the kernel sees in the host's folder. The ext4 is mounted
 * as Android's is, so that the mount starts no thread that reads the bitmaps of all its groups, which
 * would stay in memory. With `discard`: a block of the disk that held a file reads as zeros once the
 * file is removed, as the host has its room again. tests/disk.sh makes the disk; a kernel that was
 * given none passes over the check. That disk is as a crash leaves it while its ext4 grew: the ext4
 * has the room of all of its groups, also of those that only its journal had.
 * Last, a program of the disk (tests/checkpoint.c) lays dm-bow under that ext4, as Android does for the
 * first starts after an update, and changes what files hold in each way there is. Once the ext4 went
 * back, each file holds what it did before, also when the kernel ended in the middle; and once the
 * checkpoint is committed each holds what was written.
 *
 * Given the word "full" by the kernel's command line, it is on a host's volume that is full, and
 * ends with the thirty-ninth check, with status 8: it makes folders until it is told that there is
 * no room, takes each away again, has all of it written to the disk, and unmounts it.
 * With the word "near" the volume has little more left than the kernel keeps for the host: it ends
 * there too, with status 9. What files let go of in parts smaller than 64 KiB is the host's again
 * before that, once nothing of the 64 KiB is left. It writes a file until it is told that there is no
 * room, and is told so at once of room it asks for beyond that, while what the file has already is
 * written again. Before that, a checkpoint takes all the room there is: a change that has to keep what
 * was there is refused, nothing waits, and /data goes back to what it was.
 * With the word "ended" or "left" the host ends the kernel once it said that a file was synced. It does
 * nothing more then, however late that is: what it had done by then would be on the disk of the next
 * kernel, such as a file with fs-verity, which cannot be emptied. With "left" it removes files first, and
 * tests/checkpoint.c leaves others with pages that the host was not given yet, which it looks for as it runs
 * in the next kernel.
 *
 * Then it checks that the kernel's own code takes interrupts: 40. two threads on two processors
 * each have the kernel make the other pass a barrier, again and again, at the same time, so that
 * each waits in the kernel for the other while the other asks it for the same. Without a second
 * processor it passes over the check.
 *
 * Then it checks that the kernel's own code gives way: 41. on one processor, a thread has the
 * kernel fill a gigabyte with zeros while a thread of the highest priority sleeps two
 * milliseconds, and the sleeper runs before the filling ends.
 *
 * Then it checks what anyone may ask of a thread that waits: 42. a thread that nobody traces waits
 * on a word, and /proc says the call it waits in, the call's arguments, its stack pointer and the
 * instruction after the call.
 *
 * Then it checks what a sample says of a program: 43. a probe at the start of a function of its
 * own takes one of the registers it is asked for and of the top of the stack, and they are the
 * stack pointer, the instruction and a register as the function had them, and the address the
 * function returns to.
 *
 * Then it checks that the kernel describes its own types: 44. /sys/kernel/btf/vmlinux starts with
 * the header of BTF's format, read and mapped.
 *
 * Then it checks a child that shares its memory until it runs a program: 45. a child made by vfork
 * writes the program's memory and runs this program again, which ends at once, and the program
 * finds what the child wrote, the child's status, and says what such a child cost.
 *
 * Then it checks large folios of a process's memory: 46. an app's worth of memory is written as
 * the kernel starts, with every size of them off, and again with folios of 64 KiB, which are then
 * off again. With them the written pages are in large folios, and where processes have memory of
 * their own, none of those pages is in the kernel's memory either way. It says how much memory
 * the app's took each time, and where.
 *
 * Then it checks the processor's breakpoints, which a debugger sets through the registers
 * of NT_ARM_HW_WATCH and NT_ARM_HW_BREAK of the child it traces: 47. a watchpoint on a word stops
 * the child at the store to the word, the signal's information says which address it was, and
 * the word is written once the child goes on; 48. a breakpoint on an instruction stops the child
 * before it runs it, and once the child goes on, it runs the instruction and ends as it should.
 *
 * Then it checks a program of the host that starts again: 49. the program of the thirty-fifth
 * check, asked to, lets the connection go and makes its pipe anew. The device opened before says
 * that the program went away, and one opened after says when it listens again, where it is
 * reached. Nobody tries on a timer meanwhile. Where the host gave no such program it passes over
 * the check.
 *
 * Then it checks the host's memory pressure: 50. /proc/pressure/memory opens, says how long
 * programs stalled, and takes a trigger, which the host watches for; where the host tells no
 * pressure, the trigger is refused as not supported, and the check passes over the rest.
 *
 * Then it checks the host's GPU: 51. the first render node, where the host shows one, answers
 * which driver it is, through the host's kernel; where it shows none, the check passes over it.
 *
 * Then it checks the size of its pages, which is 4 KiB on every host, the Mac's 16 KiB pages
 * included: 52. AT_PAGESZ says 4096, and code put at a 4 KiB boundary that is no 16 KiB boundary
 * runs while the page beside it is still written, as an app's native code aligned to 4 KiB does.
 *
 * Then it checks the time that is read without a call: 54. the kernel put its vDSO into the
 * program, with the names this processor's Linux has there, and /proc/self/maps shows it. The
 * program may not write the kernel's page of the time, nor have the kernel write there. What the
 * vDSO says lies between what a system call says before and after, and never goes back from one
 * process to another, four of which look in turn, some by a call. The vDSO may be moved, where the
 * kernel lets it, and works from there, also for the handler of a signal that names no way back.
 * In a time namespace that began a thousand seconds later, the vDSO and the system call both say
 * so. The program says what each way to read the time took.
 *
 * Then it checks memory a driver gives: 55. the kernel puts all pages of a packet socket's ring in
 * the program's tables when it is mapped. The program reads and writes each, and they come to it
 * many at a time: an eighth as many faults as pages at most.
 *
 * Then it checks a file system in a file of the disk: 56. an ext4 there, a page into its file, is
 * mounted through a loop device and uses the host's own pages, as /proc/mounts says. Two of its
 * files hold the numbers of the disk's long file, so the disk keeps the pages of all three once,
 * and each is found right while both are mapped. Touching a page of a file that is only read
 * brings the pages around it, so a file takes a quarter as many faults as pages at most.
 * A third file has a page of zeros, which the disk leaves out: it reads as zeros, mapped and by a
 * read, a program that writes to its own copy of it changes nobody else's, and the file cannot be
 * opened to be written. The numbers read whole are, byte for byte, what a mapping of them shows,
 * in this program and in another process that opens and maps the file itself. The same ext4 in a
 * file with holes from the start does all of it too, and so does an EROFS there. That EROFS is also
 * mounted from its file itself, without a loop device,
 * told where in it it begins, as Android mounts one in an APEX: it has the host's pages too.
 * Copies of the ext4 and the EROFS in files of /data are mounted with the host's pages too, and a
 * copy in a folder of /data that is encrypted without them. One behind dm-verity, as an updated
 * APEX is, has them as well, in a file of /data and in one of the disk that has holes, and is read
 * right. When a page of it was changed, or is a hole and was none, that page alone is an error to
 * a read and SIGBUS to a program that maps it. Without the disk it passes over the check, and
 * without /data over its part.
 *
 * Then it checks what the kernel's memory manager starts with: 57. the lists of free pages that
 * each processor keeps have their least size, and no thread looks for memory to compact by itself.
 *
 * Then it checks the fences a program signals itself, as the driver of a GPU of the host's does:
 * 58. a fence is not signalled when it is made. Another process signals the second of three, and
 * the first is signalled before it, and the third is not. A number that was not given is refused.
 * When the last process that has the timeline is killed, who waits for the third wakes up and is
 * told an error, and so it is for a timeline that is closed. A kernel without them has no such
 * device, and the check passes over it.
 *
 * Then it checks pages of the program that the kernel holds for a while: 59. pages sent over a
 * connection without a copy (MSG_ZEROCOPY) to an end that reads nothing stay held after the call,
 * and the call returns to the program all the same. So does the read of a request of a FUSE file
 * system into two parts of one page, which holds the page twice. The bytes are right after both.
 *
 * Then it checks what a C library asks of each thread as it starts: 60. rseq, with which a thread
 * gives the kernel an area to keep its processor's number in, says that number until the thread takes
 * the area back (tests/sequences.c has the rest of it). A host that lets threads run by themselves does
 * not have the call, and nothing is written to the area. The number is what getcpu says too. Such a host's
 * kernel, had it the area, would write there whenever the thread runs again, and end the process once a
 * fork had made the page read-only.
 *
 * Then it checks what the host keeps no place for: 61. the host's folder is mounted again with a
 * folder of the guest's for records. A file there is given to root with a mode of its own, and
 * both are there; a setuid bit is not kept. Once another file has its name, which the host put
 * there, that one has the mode and is the mount's owner's.
 *
 * Then it checks that the host can take a folder back: 62. that mount is shut down while a file
 * of it is open and in the program's memory. Reading the file and opening it again give EIO,
 * the memory is not there any more, and the host's other mount goes on.
 *
 * Then it writes one line and ends with status 7. A kernel that runs it has started a guest
 * process, given it memory, taken its system calls, entered handlers and returned from them,
 * and ended the process, and says so when it reports that its first program ended with that
 * status. Any other status names the check that failed; from the fortieth check on, which
 * reuse the first checks' statuses, a line says the check's number first. The line goes to the
 * console the kernel opened for the program, which the host process shows.
 */
/* The fifty-ninth check: what it sends at once, and what linux/socket.h and FUSE have. */
#define HELD_SIZE	(16 * PAGE)
#define SO_RCVBUF	8
#define SO_ZEROCOPY	60
#define SEND_HELD	0x4000040	/* MSG_ZEROCOPY, MSG_DONTWAIT */
#define FUSE_DEVICE	0x0ae5		/* 10:229 */
#define FUSE_FD		99
#define FUSE_HEADER	40		/* struct fuse_in_header */
#define FUSE_LEAST	8192		/* FUSE_MIN_READ_BUFFER */
#define UMOUNT_NOW	3		/* MNT_FORCE, MNT_DETACH */

/* The sixtieth check: a thread's area for rseq, as glibc registers it, and where its fields are. */
#define RSEQ_SIZE	32
#define RSEQ_CPU	4
#define RSEQ_SIGNATURE	0xd428bc00

/* The requests of asm/hosted_fence.h, and SYNC_IOC_FILE_INFO with where two of its fields are. */
#define FENCE_CREATE	0xc0104460
#define FENCE_SIGNAL	0x40104461
#define FENCE_INFO	0xc0383e04
#define FENCE_INFO_SIZE	56
#define FENCE_STATUS	32
#define FENCE_COUNT	40
/* Shuts a file system down: _IOR('X', 125, __u32). */
#define FS_IOC_SHUTDOWN	0x8004587d
#define SIGKILL		9
#define SIGUSR1		10
#define SIGSEGV		11
#define SIGALRM		14
#define SIGCHLD		17
#define SA_SIGINFO	0x4
#define SA_RESTORER	0x04000000
#define SA_ONSTACK	0x08000000
#define SA_RESTART	0x10000000
#define EINTR		4
#define VALUE		0x1122334455667788
/* An address the program has nothing at. */
#define NOWHERE		0x10000000
/* A directory's file number for "here", for the calls that take a folder and a path. */
#define AT_FDCWD	-100
#define AT_REMOVEDIR	0x200

/*
 * The system calls, by the numbers every ARM64 kernel gives them. ARM64 has none of the
 * calls that only name a path or only make a process (open, stat, fork, pipe, poll): those
 * are openat, newfstatat, clone, pipe2 and ppoll. They are the assembler's symbols, not the
 * preprocessor's names: call_kernel joins SYS_ to its argument when the assembler expands it,
 * after the preprocessor has run, so a #define would leave an unknown symbol to relocate.
 */
.equ	SYS_getcwd, 17
.equ	SYS_epoll_create1, 20
.equ	SYS_epoll_ctl, 21
.equ	SYS_epoll_pwait, 22
.equ	SYS_dup, 23
.equ	SYS_dup3, 24
.equ	SYS_fcntl, 25
.equ	SYS_ioctl, 29
.equ	SYS_mknodat, 33
.equ	SYS_mkdirat, 34
.equ	SYS_unlinkat, 35
.equ	SYS_symlinkat, 36
.equ	SYS_umount2, 39
.equ	SYS_mount, 40
.equ	SYS_fstatfs, 44
.equ	SYS_truncate, 45
.equ	SYS_ftruncate, 46
.equ	SYS_fallocate, 47
.equ	SYS_faccessat, 48
.equ	SYS_chdir, 49
.equ	SYS_fchmodat, 53
.equ	SYS_fchownat, 54
.equ	SYS_openat, 56
.equ	SYS_close, 57
.equ	SYS_pipe2, 59
.equ	SYS_getdents64, 61
.equ	SYS_lseek, 62
.equ	SYS_read, 63
.equ	SYS_write, 64
.equ	SYS_readv, 65
.equ	SYS_writev, 66
.equ	SYS_statfs, 43
.equ	SYS_pread64, 67
.equ	SYS_pwrite64, 68
.equ	SYS_sendfile, 71
.equ	SYS_ppoll, 73
.equ	SYS_newfstatat, 79
.equ	SYS_fstat, 80
.equ	SYS_sync, 81
.equ	SYS_fsync, 82
.equ	SYS_fdatasync, 83
.equ	SYS_timerfd_create, 85
.equ	SYS_timerfd_settime, 86
.equ	SYS_exit, 93
.equ	SYS_exit_group, 94
.equ	SYS_unshare, 97
.equ	SYS_futex, 98
.equ	SYS_nanosleep, 101
.equ	SYS_setitimer, 103
.equ	SYS_clock_gettime, 113
.equ	SYS_ptrace, 117
.equ	SYS_sched_setscheduler, 119
.equ	SYS_sched_setaffinity, 122
.equ	SYS_sched_getaffinity, 123
.equ	SYS_sched_yield, 124
.equ	SYS_kill, 129
.equ	SYS_tgkill, 131
.equ	SYS_sigaltstack, 132
.equ	SYS_rt_sigaction, 134
.equ	SYS_rt_sigprocmask, 135
.equ	SYS_rt_sigreturn, 139
.equ	SYS_uname, 160
.equ	SYS_getrusage, 165
.equ	SYS_prctl, 167
.equ	SYS_getcpu, 168
.equ	SYS_getpid, 172
.equ	SYS_getppid, 173
.equ	SYS_getuid, 174
.equ	SYS_gettid, 178
.equ	SYS_sysinfo, 179
.equ	SYS_socket, 198
.equ	SYS_socketpair, 199
.equ	SYS_bind, 200
.equ	SYS_listen, 201
.equ	SYS_accept, 202
.equ	SYS_connect, 203
.equ	SYS_getsockname, 204
.equ	SYS_getpeername, 205
.equ	SYS_sendto, 206
.equ	SYS_recvfrom, 207
.equ	SYS_setsockopt, 208
.equ	SYS_getsockopt, 209
.equ	SYS_shutdown, 210
.equ	SYS_sendmsg, 211
.equ	SYS_recvmsg, 212
.equ	SYS_munmap, 215
.equ	SYS_mremap, 216
.equ	SYS_add_key, 217
.equ	SYS_keyctl, 219
.equ	SYS_clone, 220
.equ	SYS_cachestat, 451
.equ	SYS_execve, 221
.equ	SYS_mmap, 222
.equ	SYS_mprotect, 226
.equ	SYS_msync, 227
.equ	SYS_mincore, 232
.equ	SYS_madvise, 233
.equ	SYS_perf_event_open, 241
.equ	SYS_accept4, 242
.equ	SYS_wait4, 260
.equ	SYS_syncfs, 267
.equ	SYS_process_vm_readv, 270
.equ	SYS_renameat2, 276
.equ	SYS_seccomp, 277
.equ	SYS_memfd_create, 279
.equ	SYS_bpf, 280
.equ	SYS_userfaultfd, 282
.equ	SYS_membarrier, 283
.equ	SYS_rseq, 293

/*
 * In a handler's context (struct ucontext): the saved registers of struct sigcontext, which
 * starts 16 bytes into it at 176, its records after them, and the records' magic numbers.
 */
#define UC_FAULT_ADDRESS	176
#define UC_REGS			184	/* x0 to x30, 8 bytes each */
#define UC_X(n)			(UC_REGS + (n) * 8)
#define UC_SP			432
#define UC_PC			440
#define UC_PSTATE		448
#define UC_RECORDS		464
#define FPSIMD_MAGIC		0x46508001
#define ESR_MAGIC		0x45535201
/* Where a vector register is in the fpsimd record, which is the first record. */
#define UC_V(n)			(UC_RECORDS + 16 + (n) * 16)
/* A data abort from a lower level, its write bit, and the bits of a fault of translation. */
#define ESR_DATA_ABORT		0x24
#define ESR_WRITE		0x40
#define ESR_FAULT_KIND		0x3c
#define ESR_TRANSLATION		0x04
/* What a disk is asked to forget: where it begins, and how many bytes. */
#define BLKDISCARD	0x1277
/* The thirty-third check: what a kind of event asks for, and how it is given a BPF program. */
#define PERF_EVENT_OPEN	SYS_perf_event_open
#define EVENT_SIZE	72
#define SET_BPF		0x40042408
#define BPF_PROBE	2
#define BPF_EVENT	5
#define PROBE_VALUE	0x5a6b7c8d
#define ALTERNATE_SIZE	16384
/* A thread of the same process, as a threads library makes one. */
#define CLONE_THREADS	0x50f00	/* VM, FS, FILES, SIGHAND, THREAD, SYSVSEM */
/* A process that shares the program's memory until it runs a program, as vfork makes one. */
#define CLONE_VFORK_CHILD	0x4111	/* VM, VFORK, and SIGCHLD at its end */
#define THREAD_STACK	4096
#define MOST_THREADS	64
/*
 * How many times the token goes round all the threads. A host with other work has some of them
 * wait for a processor of its own meanwhile, for a millisecond or so at each turn. Threads that
 * the kernel does not run at once need a time slice of it, ten times as long.
 */
#define ROUNDS		1000
/* The seconds the token may take. On a host with nothing else to do it is far less than one. */
#define AT_ONCE_SECONDS	10
/* The thirty-second check: how many elements the map gets, and the bytes of each. */
#define LARGE_ELEMENTS	64
#define LARGE_SIZE	4000
#define CLOCK_REALTIME	0
#define CLOCK_MONOTONIC	1
/* The seconds that may pass between a file's last change and a look at the clock. */
#define JUST_NOW	120
/* Room for all of /proc/cpuinfo. */
#define TEXT_SIZE	65536
/* The blocks of a group of the data's ext4. */
#define META_GROUP	32768
#define HOSTED_LINK_CONNECT	0x48d0	/* asm/hosted_link.h */
/* The memory a connection shares with a program of the host, and a word to write there. */
#define SHARED_SIZE	(128 << 10)
#define SHARED_WORD	0x6465726168732121
#define EBUSY		16
#define EOPNOTSUPP	95
/* DRM_IOWR(0x00, struct drm_version), whose 64 bytes are the same on every 64-bit processor. */
#define DRM_IOCTL_VERSION	0xc0406400
/* The thirty-seventh check. */
#define AF_INET6	10
#define O_NONBLOCK	0x800
#define SO_ERROR	4
#define EISCONN		106
#define ECONNREFUSED	111
#define EINPROGRESS	115
#define O_RDWR		2
#define O_NOCTTY	0x100
/* Unlock a pseudo terminal's other end, and ask for its number. */
#define TIOCSPTLCK	0x40045431
#define TIOCGPTN	0x80045430
#define FUTEX_WAIT	0
#define FUTEX_WAKE	1
#define FUTEX_WAIT_BITSET 9
#define FUTEX_REQUEUE	3
#define FUTEX_WAKE_OP	5
#define FUTEX_PRIVATE	128
/* For FUTEX_WAKE_OP: add 1 to the word. */
#define FUTEX_ADD_ONE	0x10001000
/* An address no program can have. */
#define NO_ADDRESS	-4096
#define EAGAIN		11
/* As CLONE_THREADS, and the kernel keeps the thread's id in a word until the thread ends. */
#define CLONE_JOINABLE	(CLONE_THREADS | 0x300000)	/* PARENT_SETTID, CHILD_CLEARTID */
/* How many times each thread adds to the sum by itself, and as many through the kernel. */
#define ADDS		2000
/* The eleventh check: what the child ends with. */
#define CHILD_STATUS	42
/* The twelfth check: what a debugger asks, and what it waits for. */
#define SIGSTOP		19
#define SIGTRAP		5
#define TRACEME		0
#define PEEKTEXT	1
#define POKETEXT	4
#define CONT		7
#define SINGLESTEP	9
#define GETREGSET	0x4204
#define SETREGSET	0x4205
/* The sets of registers a debugger reads and writes on ARM64. */
#define NT_PRSTATUS	1
#define NT_PRFPREG	2
#define NT_ARM_TLS	0x401
#define NT_ARM_HW_BREAK	0x402
#define NT_ARM_HW_WATCH	0x403
#define NT_ARM_SYSTEM_CALL	0x404
#define STOPPED_BY_STOP	0x137f	/* SIGSTOP */
#define STOPPED_BY_TRAP	0x057f	/* SIGTRAP */
/* struct user_pt_regs: x0 to x30, then sp, pc and pstate; and struct user_fpsimd_state. */
#define REGS_X(n)	((n) * 8)
#define REGS_SP		248
#define REGS_PC		256
#define REGS_PSTATE	264
#define REGS_SIZE	272
#define FP_V(n)		((n) * 16)
#define FP_FPSR		512
#define FP_FPCR		516
#define FP_SIZE		528
/* A software breakpoint, as a debugger writes it into the code it traces. */
#define BRK_0		0xd4200000
#define WATCHED_STATUS	43
#define AF_UNIX		1
#define AF_NETLINK	16
#define SOCK_RAW	3
#define RTM_NEWLINK	16
#define RTM_NEWADDR	20
#define RTM_NEWROUTE	24
#define EHOSTUNREACH	113
#define ECONNABORTED	103
#define SOCK_DIAG_BY_FAMILY	20
#define SOCK_DESTROY	21
#define RTM_NEWRULE	32
#define RTM_DELRULE	33
#define FR_ACT_UNREACHABLE	7
#define FRA_PRIORITY	6
#define FRA_UID_RANGE	20
#define ENETUNREACH	101
#define EDESTADDRREQ	89
#define EEXIST		17
#define ENODEV		19
#define TUNSETIFF	0x400454ca
#define IFF_TUN		0x0001
#define IFF_NO_PI	0x1000
#define SIOCSIFADDR	0x8916
#define SOL_SOCKET	1
#define SO_MARK		36
#define FR_ACT_TO_TBL	1
#define FIB_RULE_INVERT	2
#define FRA_FWMARK	10
#define FRA_FWMASK	16
/* The table of a program's VPN, and the mark that protect() puts on the VPN app's own sockets. */
#define VPN_TABLE	50
#define PROTECTED	0x20000
#define NLMSG_ERROR	2
#define NLMSG_DONE	3
#define IFA_LOCAL	2
#define IP_ADD_MEMBERSHIP	35
#define HOSTS_NETWORKS	0x100000	/* the numbers above are those of the host's networks */
#define SIOCGIFNAME	0x8910
#define SIOCGIFCONF	0x8912
#define SIOCGIFFLAGS	0x8913
#define SIOCGIFADDR	0x8915
#define SIOCGIFINDEX	0x8933
#define SOCK_STREAM	1
#define SOCK_DGRAM	2
/* The fourteenth check: the fewest functions a task that reads its own stack is in. */
#define LEAST_DEPTH	4
/* The sixteenth check: how often each thing is done to say what one time costs. */
#define CALLS		20000
#define MAPPINGS	2000
#define PROCESSES	50
/* The one letter that tells this program it was run again. */
#define AGAIN		'='
/*
 * The sixteenth check's long argument, of one sign, with which no word that the kernel hands on
 * begins (given_word). It is longer than the 64 KiB of pages that
 * the kernel attaches together, and shorter than the longest a program may be given (128 KiB).
 */
#define LONG_ARGUMENT	(72 << 10)
#define LONG_LETTER	'+'
/* And for saying where its memory is, to an open file of this number. */
#define PLACES		'?'
#define PLACES_FILE	100
#define PLACES_RUNS	8
#define PAGE		4096
/* The forty-sixth check's app: its memory, of which it writes the first half whole. */
#define APP_SIZE	(32 << 20)
#define APP_DENSE_PAGES	(APP_SIZE / 2 / PAGE)
/* What /proc/hosted_anon reads as: five words. */
#define ANON_SIZE	40
/* The seventeenth check: the pages a child inherits, and the most faults it may take. */
#define INHERITED	1024
#define MOST_FAULTS	(INHERITED / 4)
/* How long the thirty-fourth check runs code of its own: how often, and the turns of each. */
#define OWN_TIMES	1024
#define OWN_TURNS	0x100000
/* The microseconds of it that are counted as its own then. */
#define OWN_LEAST	50000

/* Where a process's own count of faults is in what getrusage writes. */
#define USAGE_FAULTS	64
/* The fifty-sixth check: the device that makes loop devices, the first of them, their calls. */
#define A_CONTROL	0020600
#define LOOP_CONTROL	0xaed		/* 10:237 */
#define FIRST_LOOP	0x700		/* 7:0 */
#define LOOP_CTL_ADD	0x4c80
#define LOOP_CONFIGURE	0x4c0a
#define LOOP_ONCE	5		/* to read only, and gone with its last user */
/* And the device mapper's: its device, its calls (struct dm_ioctl) and the target it is told. */
#define MAPPER_CONTROL	0xaec		/* 10:236 */
#define DM_DEV_CREATE	0xc138fd03
#define DM_DEV_REMOVE	0xc138fd04
#define DM_DEV_RESUME	0xc138fd06	/* DM_DEV_SUSPEND, without the flag to suspend */
#define DM_TABLE_LOAD	0xc138fd09
#define DM_READONLY	1
#define DM_IOCTL_SIZE	312
#define DM_TARGET_SIZE	40		/* struct dm_target_spec */
#define VERITY_TABLE	256		/* the most bytes of a table, with the zero that ends it */
/* The page that is not as it was, in the second file of the file system. */
#define CHANGED		(40 * PAGE)
#define VERITY_SECTORS	(4 << 11)	/* the 4 MiB of the file system */
/* The fifty-fifth check: a packet socket, how it is asked for a ring, and the ring's pages. */
#define AF_PACKET	17
#define SOL_PACKET	263
#define PACKET_RX_RING	5
#define RING_FRAME	2048
#define RING_PAGES	64
#define RING_SIZE	(RING_PAGES * PAGE)
#define MOST_RING_FAULTS	(RING_PAGES / 8)
#define USAGE_SIZE	144
#define READ_WRITE	3
/* The thirty-eighth check: how often memory comes and goes, and how much each time. */
#define CYCLES		64
#define CYCLE_PAGES	256
#define CYCLE_SIZE	(CYCLE_PAGES * PAGE)
/* The fortieth check: how often each thread has the kernel pass the barrier. */
#define MEMBARRIER			SYS_membarrier
#define MEMBARRIER_PRIVATE_EXPEDITED	8
#define MEMBARRIER_REGISTER		16
#define BARRIERS			10000
/* The forty-first check: what the kernel fills, as many pieces of one mapping. */
#define FILL_PIECE	(1 << 20)
#define FILL_PIECES	1024
#define A_CHARACTER_DEVICE	0020666
#define ZERO_DEVICE	0x105		/* 1:5 */
#define SCHED_FIFO	1
/* The forty-fourth check: the start of BTF's header, its magic number and its version. */
#define BTF_MAGIC_AND_VERSION	0x0001eb9f	/* and no flags */
/* The eighteenth check: how often each thing is done, and where struct stat has what. */
#define LOOKS		500
/* ARM64 numbers the flags of open after O_APPEND otherwise than x86-64 does. */
#define O_DIRECTORY	0x4000
#define EPERM		1
#define ENOENT		2
#define EPIPE		32
#define EROFS		30
#define EACCES		13
#define O_CREAT		0x40
#define O_TRUNC		0x200
#define O_APPEND	0x400
#define MS_RDONLY	1
#define MS_REMOUNT	32
/* ARM64's struct stat is the 128 bytes of the kernel's generic one. */
#define STAT_MODE	16
#define STAT_UID	24
#define STAT_SIZE	48
#define STAT_CHANGED	88
#define STAT_ROOM	128
#define FILE_MODE	0100660
#define OWNER		1000
/* A word and a half: what is left of the file that is made. */
#define CUT		21
/* The fifty-fourth check. */
#define AT_SYSINFO_EHDR	33
#define PT_DYNAMIC	2
#define DT_HASH		4
#define DT_STRTAB	5
#define DT_SYMTAB	6
#define VVAR_PAGES	4		/* [vvar], right before the vDSO */
#define LOOKERS		4
#define TIME_LOOKS	2000
#define CLONE_NEWTIME	0x80
/* How much later the time namespace's clock is: a thousand seconds, in nanoseconds. */
#define NAMESPACE_LATER	1000000000000
/* In the memory the processes share: the lock, the last time any saw, and the namespace's. */
#define TIME_LOCK	0
#define TIME_LAST	8
#define TIME_BEFORE	16
#define TIME_WORD	24		/* a futex, which stays 0 */
#define TIME_ALONE	32		/* another, which nobody wakes */
#define MAP_SHARED	0x1
#define MAP_PRIVATE	0x2
/* The nineteenth check's long file, how much of it the host shows at once, and its rounds. */
#define LONG		(40 << 20)
#define PIECE		(64 << 10)
#define LONG_ROUNDS	2
#define MAP_OWN		0x22		/* MAP_PRIVATE, MAP_ANONYMOUS */
/* The twenty-first check: what it maps, and how often it looks whether the file is lost. */
#define LOST		(6 * PIECE)
#define LOOKS_LOST	500
#define SIGBUS		7
#define EIO		5
#define EFAULT		14
/* The twenty-fourth check: the filter's answers, and the errors it gives. */
#define SIGSYS		31
#define SECCOMP_ALLOW	0x7fff0000
#define SECCOMP_ERRNO	0x00050000
#define SECCOMP_TRAP	0x00030000
#define SECCOMP_KILL	0x80000000
#define REFUSED		99
#define AARCH64_CALLS	0xc00000b7	/* AUDIT_ARCH_AARCH64 */
/* The twenty-sixth check: the first disk there is, its long file, and a place in that. */
#define A_DISK		0060600
#define FIRST_DISK	0x10300		/* 259:0 */
#define SECOND_DISK	0x10301
/* The large writes of the thirtieth check: from the first length to the last, each twice the one
 * before, and each to the place that is as far into the disk as it is long. */
#define LARGE_FIRST	0x20000
#define LARGE_LAST	0x200000
#define ENXIO		6
/* The thirty-ninth check: the disk of the guest's data, its ioctls, and what it writes. */
#define META_DISK	0x10302		/* 259:2 */
#define DATA_EEXIST	17
#define DATA_ENOSPC	28
#define DATA_EUCLEAN	117
/* More folders than the ext4 makes where its disk has room already. */
#define FULL_MOST	8192
/* More than the host's volume has left for the guest, and a place no file has got to. */
#define NEAR_MOST	(256 << 20)
/* The bytes of a file whose blocks are given back one at a time, and the pages that have to be free on
   the host's volume after: a piece at either end of it is shared, and it may be in two parts. */
#define PIECES_SIZE	(1 << 20)
#define PIECES_BACK	160
/* How often a page is written while the rest of its 64 KiB is looked at. */
#define HOLES_WRITTEN	500
/*
 * Files of TEXT_SIZE whose first half is a hole and whose second is cut off then, and the pages the
 * host's volume has more after both: half of them all is not enough.
 */
#define CUT_FILES	64
#define CUT_BACK	768
/* How many files are left removed, and what each holds, which the host's list tells them by. */
#define LEFT_FILES	64
#define LEFT_SIZE	28672
/* The length of the file that tests/disk.sh makes, whose host file is longer. */
#define LONGER_SIZE	100
/* How often a file is cut and gets a tree, what it is written in chunks of TEXT_SIZE before. */
#define VERITY_ROUNDS	16
#define VERITY_CHUNKS	64
#define ENABLE_VERITY	0x40806685	/* FS_IOC_ENABLE_VERITY */
#define NEAR_BEYOND	(1 << 30)
#define ADD_KEY		0xc0506617	/* FS_IOC_ADD_ENCRYPTION_KEY */
#define SET_POLICY	0x800c6613	/* FS_IOC_SET_ENCRYPTION_POLICY */
#define DATA_PLAIN	0x4e49414c50585344	/* "DSXPLAIN" */
#define DATA_MARK	0x4b52414d4b52414d	/* "MARKMARK" */
#define DATA_CHUNKS	128
/*
 * The most pages the kernel may have more of after the data's file is written and read, a quarter of
 * the file, of the disk's first groups and of what is no file's: the ext4's own blocks about
 * files, and what the kernel keeps to work with files and disks, are far less.
 */
#define DATA_KEPT	((2 << 20) / PAGE)
/*
 * How much of the disk an ext4 uses first, 16 groups of 128 MiB: what it writes for a file of a new
 * disk is there, and of what it reads to grow only the little about those groups is.
 */
#define DISK_FIRST	(2 << 30)
/* Where the page is that is written far past the end of a file. */
#define DATA_APART_AT	0x800000
/* Where in this file a check is, for what it says when it fails there. */
#define DATA_STEP	mov w16, #__LINE__; adrp x17, data_step; add x17, x17, :lo12:data_step; str w16, [x17]
#define DATA_KEPT_AT	5000
#define NUMBERS		(80 * PAGE)
/* The faults that touching each page of them may take: the pages around one come with it. */
#define MOST_NUMBERS_FAULTS	(NUMBERS / PAGE / 4)
#define IN_NUMBERS	217096
/*
 * The thirty-sixth check: what is asked of a userfaultfd, what it is asked for, and what
 * /proc/self/pagemap is asked.
 */
#define UFFDIO_API		0xc018aa3f
#define UFFDIO_REGISTER		0xc020aa00
#define UFFDIO_COPY		0xc028aa03
#define UFFDIO_ZEROPAGE		0xc020aa04
#define UFFDIO_WRITEPROTECT	0xc018aa06
#define UFFDIO_CONTINUE		0xc020aa07
#define UFFD_FEATURES		0x9420	/* MISSING_SHMEM, MINOR_SHMEM, _SHMEM and _ASYNC of WP */
#define MODE_MISSING		1
#define MODE_WP			2
#define MODE_MINOR		4
#define USER_MODE_ONLY		0x80001	/* and O_CLOEXEC */
#define PAGEMAP_SCAN		0xc0606610
#define SCAN_AND_PROTECT	3
#define IS_WRITTEN		2
#define BROUGHT			0x62726f74
/* The twenty-seventh check. */
#define AF_INET		2
#define SIOCSIFFLAGS	0x8914

/* The address of a symbol, without a table of addresses: the program may be loaded anywhere. */
.macro	addr reg, sym
	adrp	\reg, \sym
	add	\reg, \reg, :lo12:\sym
.endm
/* A word at a symbol, loaded or stored as wide as the register; x16 is spent on the address. */
.macro	ldr_at reg, sym
	adrp	x16, \sym
	add	x16, x16, :lo12:\sym
	ldr	\reg, [x16]
.endm
.macro	str_at reg, sym
	adrp	x16, \sym
	add	x16, x16, :lo12:\sym
	str	\reg, [x16]
.endm
.macro	ldrb_at reg, sym
	adrp	x16, \sym
	add	x16, x16, :lo12:\sym
	ldrb	\reg, [x16]
.endm
.macro	strb_at reg, sym
	adrp	x16, \sym
	add	x16, x16, :lo12:\sym
	strb	\reg, [x16]
.endm
/* A system call by its name: the number in x8, the arguments already in x0 to x5. */
.macro	call_kernel name
	mov	x8, #SYS_\name
	svc	#0
.endm

/*
 * Puts a value of its own in each register a signal must not change: x19 to x29, the vector
 * registers v8 to v15 that a call keeps, and v0, which the handlers spoil. The stack pointer
 * goes to was_sp. all_whole checks them all.
 */
.macro	fill_registers
	ldr	x19, =VALUE
	add	x20, x19, #1
	add	x21, x19, #2
	add	x22, x19, #3
	add	x23, x19, #4
	add	x24, x19, #5
	add	x25, x19, #6
	add	x26, x19, #7
	add	x27, x19, #8
	add	x28, x19, #9
	add	x29, x19, #10
	fmov	d0, x19
	add	x9, x19, #8
	fmov	d8, x9
	add	x9, x19, #9
	fmov	d9, x9
	add	x9, x19, #10
	fmov	d10, x9
	add	x9, x19, #11
	fmov	d11, x9
	add	x9, x19, #12
	fmov	d12, x9
	add	x9, x19, #13
	fmov	d13, x9
	add	x9, x19, #14
	fmov	d14, x9
	add	x9, x19, #15
	fmov	d15, x9
	mov	x9, sp
	str_at	x9, was_sp
.endm

	.text
	.globl	_start
	.balign	4
_start:
	/* Run again by its own sixteenth check: there is nothing to do but to end. */
	ldr	x9, [sp]
	cmp	x9, #2
	b.ne	1f
	ldr	x9, [sp, #16]
	ldrb	w9, [x9]
	strb_at	w9, given_word
	cmp	w9, #AGAIN
	b.ne	1f
	mov	x0, #7
	call_kernel exit_group
	udf	#0
1:
	/* The same, but its argument is a part of the long one before it. */
	ldr	x9, [sp]
	cmp	x9, #2
	b.ne	1f
	ldr	x9, [sp, #16]
	ldrb	w9, [x9]
	cmp	w9, #LONG_LETTER
	b.ne	1f
	mov	x0, #8
	call_kernel exit_group
	udf	#0
1:
	/* Run again by its twenty-third check: it says where a new mapping and its stack are. */
	ldr	x9, [sp]
	cmp	x9, #2
	b.ne	1f
	ldr	x9, [sp, #16]
	ldrb	w9, [x9]
	cmp	w9, #PLACES
	b.ne	1f
	mov	x0, #0
	mov	x1, #4096
	mov	x2, #1			/* to read */
	mov	x3, #0x22		/* PRIVATE, ANONYMOUS */
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	str_at	x0, places
	mov	x9, sp
	str_at	x9, places+8
	mov	x0, #PLACES_FILE
	addr	x1, places
	mov	x2, #16
	call_kernel write
	mov	w19, #7
	b	failed
1:
	/*
	 * The handler, with the way back from it that the program names itself. ARM64 does not
	 * require one: the third case goes without it.
	 */
	addr	x9, handler
	str_at	x9, action
	ldr	x9, =(SA_SIGINFO | SA_RESTORER)
	str_at	x9, action+8
	addr	x9, restorer
	str_at	x9, action+16
	mov	x0, #SIGUSR1
	bl	act
	mov	w19, #21
	cbnz	x0, failed
	mov	x0, #SIGALRM
	bl	act
	mov	w19, #31
	cbnz	x0, failed

	/* 1. A value in every register a call keeps, and in a vector register a call spoils. */
	call_kernel getpid
	mov	x1, #SIGUSR1
	fill_registers
	call_kernel kill
	/* The handler has run by now: the signal is taken before kill returns. */
	bl	all_whole
	mov	w19, #22
	cbnz	x0, failed
	mov	w19, #23
	ldr_at	w10, seen
	cmp	w10, #SIGUSR1
	b.ne	failed
	mov	w19, #24
	cbnz	x9, failed

	/*
	 * 2. The timer fires while the program sleeps: the sleep ends early, with EINTR. The timer
	 * goes on until then: the host may keep the program from its sleep for longer than any one
	 * wait of the timer, and a signal that came before the sleep would not end it.
	 */
	str_at	wzr, seen
	addr	x1, often
	bl	timer_as
	mov	w19, #32
	cbnz	x0, failed
	addr	x0, long_sleep
	mov	x1, #0
	fill_registers
	call_kernel nanosleep
	bl	all_whole
	mov	w19, #33
	cmn	x0, #EINTR
	b.ne	failed
	mov	w19, #34
	ldr_at	w10, seen
	cmp	w10, #SIGALRM
	b.ne	failed
	mov	w19, #35
	cbnz	x9, failed
	addr	x1, not_any_more
	bl	timer_as
	mov	w19, #32
	cbnz	x0, failed

	/*
	 * 3. The timer fires while the code runs: only the handler ends this loop. The handler names
	 * no way back of its own this time, so it returns to the kernel's, which ends the signal as
	 * sa_restorer does.
	 */
	str_at	wzr, seen
	mov	x9, #SA_SIGINFO
	str_at	x9, action+8
	str_at	xzr, action+16
	mov	x0, #SIGALRM
	bl	act
	mov	w19, #31
	cbnz	x0, failed
	bl	timer
	mov	w19, #41
	cbnz	x0, failed
	fill_registers
1:	yield
	ldr_at	w9, seen
	cmp	w9, #SIGALRM
	b.ne	1b
	bl	all_whole
	mov	w19, #42
	cbnz	x9, failed

	/* 4. A write to nowhere, handled on a stack of its own. */
	addr	x9, alternate
	str_at	x9, stack
	str_at	xzr, stack+8
	mov	x9, #ALTERNATE_SIZE
	str_at	x9, stack+16
	addr	x0, stack
	mov	x1, #0
	call_kernel sigaltstack
	mov	w19, #51
	cbnz	x0, failed
	addr	x9, fault_handler
	str_at	x9, action
	ldr	x9, =(SA_SIGINFO | SA_RESTORER | SA_ONSTACK)
	str_at	x9, action+8
	addr	x9, restorer
	str_at	x9, action+16
	addr	x9, fault_after
	str_at	x9, fault_goes_on
	mov	x0, #SIGSEGV
	bl	act
	mov	w19, #52
	cbnz	x0, failed
	str_at	wzr, seen
	fill_registers
	mov	x9, #NOWHERE
	ldr	x10, =VALUE
fault_at:
	str	x10, [x9]
fault_after:
	bl	all_whole
	mov	w19, #53
	ldr_at	w10, seen
	cmp	w10, #SIGSEGV
	b.ne	failed
	mov	w19, #54
	cbnz	x9, failed

	/*
	 * 5. The timer fires while the program waits to read a pipe nothing was written to.
	 * The handler writes the byte, and the read, made again, returns it: had the kernel
	 * not made the call again, the read would have failed with EINTR.
	 */
	addr	x0, pipe
	mov	x1, #0
	call_kernel pipe2
	mov	w19, #61
	cbnz	x0, failed
	addr	x9, pipe_handler
	str_at	x9, action
	ldr	x9, =(SA_SIGINFO | SA_RESTORER | SA_RESTART)
	str_at	x9, action+8
	mov	x0, #SIGALRM
	bl	act
	mov	w19, #62
	cbnz	x0, failed
	str_at	wzr, seen
	bl	timer
	mov	w19, #63
	cbnz	x0, failed
	ldr_at	w0, pipe
	addr	x1, byte
	mov	x2, #1
	fill_registers
	call_kernel read
	bl	all_whole
	mov	w19, #64
	cmp	x0, #1
	b.ne	failed
	mov	w19, #65
	ldrb_at	w10, byte
	cmp	w10, #'x'
	b.ne	failed
	mov	w19, #66
	ldr_at	w10, seen
	cmp	w10, #SIGALRM
	b.ne	failed
	mov	w19, #67
	cbnz	x9, failed
	b	checks_6
/* The eleventh check's rounding mode: toward zero, which no thread starts with (FPCR.RMode). */
#define B1_TOWARD_ZERO	0xc00000

	.text
	.balign	4
checks_6:
	/*
	 * 6. A thread for every processor, this one included, all running at once. A token goes
	 * round them ROUNDS times, and each waits for its turn in a loop that asks the kernel for
	 * nothing. Threads that run at the same time pass it on at once. Threads that took turns
	 * on fewer processors would pass it only when the kernel's timer moved them, once per
	 * time slice, and would take far longer.
	 */
	mov	x0, #0
	mov	x1, #8
	addr	x2, cpus
	call_kernel sched_getaffinity
	mov	w19, #71
	cmp	x0, #0
	b.le	failed
	/* How many processors: the bits of the mask, counted by the vector unit. */
	ldr_at	x0, cpus
	fmov	d1, x0
	cnt	v1.8b, v1.8b
	addv	b1, v1.8b
	fmov	w0, s1
	str_at	x0, threads
	mov	x0, #CLOCK_MONOTONIC
	addr	x1, began
	call_kernel clock_gettime
	mov	x23, #1			/* the next thread's number; this one is 0 */
2:	ldr_at	x0, threads
	cmp	x23, x0
	b.hs	3f
	/*
	 * Thread n's stack ends where the nth of the stacks begins, and it starts with n in x23
	 * too: a new thread has every register of the one that made it.
	 */
	ldr	x0, =CLONE_THREADS
	addr	x1, stacks
	mov	x9, #THREAD_STACK
	madd	x1, x23, x9, x1
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, thread
	mov	w19, #72
	cmp	x0, #0
	b.lt	failed
	add	x23, x23, #1
	b	2b
3:	mov	x23, #0
	bl	turns
	mov	x0, #CLOCK_MONOTONIC
	addr	x1, ended
	call_kernel clock_gettime
	ldr_at	x0, ended
	ldr_at	x1, began
	sub	x0, x0, x1
	mov	w19, #73
	cmp	x0, #AT_ONCE_SECONDS
	b.ge	failed

	/*
	 * 7. /proc/cpuinfo, read whole: one processor line for each thread of the sixth check,
	 * and as many entries that name the processor MIDR_EL1 names. A program's read of
	 * MIDR_EL1 is one the kernel answers for it, with the host's own value, and an ARM64
	 * kernel's /proc/cpuinfo gives each processor's implementer, variant, part and revision
	 * from that register.
	 */
	addr	x0, proc_name
	addr	x1, proc_dir
	addr	x2, proc_name
	mov	x3, #0
	mov	x4, #0
	call_kernel mount
	mov	w19, #81
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, cpuinfo_path
	mov	x2, #0			/* to read */
	mov	x3, #0
	call_kernel openat
	mov	w19, #82
	cmp	x0, #0
	b.lt	failed
	mov	x24, x0
	mov	x25, #0			/* the bytes read so far */
4:	mov	x0, x24
	addr	x1, text
	add	x1, x1, x25
	mov	x2, #TEXT_SIZE
	sub	x2, x2, x25
	call_kernel read
	mov	w19, #83
	cmp	x0, #0
	b.lt	failed
	b.eq	5f
	add	x25, x25, x0
	mov	w19, #84
	mov	x9, #TEXT_SIZE
	cmp	x25, x9
	b.hs	failed
	b	4b
5:	addr	x1, processor_line
	ldr	x2, =(processor_line_end - processor_line)
	bl	count
	mov	w19, #85
	ldr_at	x1, threads
	cmp	x0, x1
	b.ne	failed
	/*
	 * The entry MIDR_EL1 makes, as an ARM64 kernel writes it for each processor after its
	 * BogoMIPS and Features: implementer (bits 31 to 24), the architecture, which is always
	 * 8, variant (23 to 20), part (15 to 4) and revision (3 to 0), and a blank line.
	 */
	mrs	x21, midr_el1
	mov	w19, #86
	lsr	x0, x21, #24
	and	x0, x0, #0xff
	cbz	x0, failed		/* no implementer: the register says nothing */
	addr	x7, b1_entry
	addr	x1, b1_implementer
	ldr	x2, =(b1_implementer_end - b1_implementer)
	bl	copy
	lsr	x0, x21, #24
	and	x0, x0, #0xff
	mov	x1, #2
	bl	b1_hex_digits
	addr	x1, b1_variant
	ldr	x2, =(b1_variant_end - b1_variant)
	bl	copy
	ubfx	x0, x21, #20, #4
	mov	x1, #1
	bl	b1_hex_digits
	addr	x1, b1_part
	ldr	x2, =(b1_part_end - b1_part)
	bl	copy
	ubfx	x0, x21, #4, #12
	mov	x1, #3
	bl	b1_hex_digits
	addr	x1, b1_revision
	ldr	x2, =(b1_revision_end - b1_revision)
	bl	copy
	and	x0, x21, #0xf
	mov	x1, #10
	bl	put_number
	addr	x1, b1_entry_end
	ldr	x2, =(b1_entry_end_end - b1_entry_end)
	bl	copy
	addr	x1, b1_entry
	sub	x2, x7, x1
	bl	count
	mov	w19, #87
	ldr_at	x1, threads
	cmp	x0, x1
	b.ne	failed

	/*
	 * 8. The line typed for the console: the host process passes what it is given on its
	 * input to the kernel, and the console hands the program the line.
	 */
	mov	x0, #0
	addr	x1, typed
	mov	x2, #16
	call_kernel read
	mov	w19, #91
	ldr	x9, =(expected_end - expected)
	cmp	x0, x9
	b.ne	failed
	ldr_at	w0, typed
	ldr_at	w1, expected
	mov	w19, #92
	cmp	w0, w1
	b.ne	failed

	/*
	 * 9. A pseudo terminal: mount /dev/pts, open its master end, unlock the other end and
	 * open it by its number, write a line to the master and read it from the other end.
	 */
	addr	x0, devpts_name
	addr	x1, pts_dir
	addr	x2, devpts_name
	mov	x3, #0
	addr	x4, devpts_options
	call_kernel mount
	mov	w19, #101
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, ptmx_path
	mov	x2, #(O_RDWR | O_NOCTTY)
	mov	x3, #0
	call_kernel openat
	mov	w19, #102
	cmp	x0, #0
	b.lt	failed
	mov	x24, x0			/* the master end */
	ldr	x1, =TIOCSPTLCK
	addr	x2, unlocked
	call_kernel ioctl
	mov	w19, #103
	cbnz	x0, failed
	mov	x0, x24
	ldr	x1, =TIOCGPTN
	addr	x2, pty_number
	call_kernel ioctl
	mov	w19, #104
	cbnz	x0, failed
	/* The first pseudo terminal is number 0, /dev/pts/0. */
	mov	w19, #105
	ldr_at	w0, pty_number
	cbnz	w0, failed
	mov	x0, #AT_FDCWD
	addr	x1, pts0_path
	mov	x2, #(O_RDWR | O_NOCTTY)
	mov	x3, #0
	call_kernel openat
	mov	w19, #106
	cmp	x0, #0
	b.lt	failed
	mov	x25, x0			/* the other end */
	mov	x0, x24
	addr	x1, pty_line
	ldr	x2, =(pty_line_end - pty_line)
	call_kernel write
	mov	w19, #107
	ldr	x9, =(pty_line_end - pty_line)
	cmp	x0, x9
	b.ne	failed
	mov	x0, x25
	addr	x1, typed
	mov	x2, #16
	call_kernel read
	mov	w19, #108
	ldr	x9, =(pty_line_end - pty_line)
	cmp	x0, x9
	b.ne	failed
	ldr_at	w0, typed
	ldr_at	w1, pty_line
	mov	w19, #109
	cmp	w0, w1
	b.ne	failed

	/*
	 * 10. A wait for a word that has changed already is refused. Then a thread for every
	 * processor, two at least, this one included. The first one started sleeps on the gate,
	 * which holds 0 throughout, so only a wake that finds it asleep lets it on. All of them
	 * add to the sum at once. The kernel clears a thread's id and wakes whoever waits for
	 * that when the thread ends. The first one started ends only once this one sleeps on its
	 * id, so nothing but that wake lets this one on.
	 */
	addr	x0, gate
	mov	x1, #(FUTEX_WAIT | FUTEX_PRIVATE)
	mov	x2, #1
	mov	x3, #0
	call_kernel futex
	mov	w19, #111
	cmn	x0, #EAGAIN
	b.ne	failed
	/*
	 * An address that is no program's ends the call, whatever else it names is there: the first
	 * word of a wake that changes another, and where mincore writes nothing. So does one with a
	 * tag, as this program did not say that it passes those (PR_TAGGED_ADDR_ENABLE).
	 */
	mov	x0, #NO_ADDRESS
	mov	x1, #(FUTEX_WAKE_OP | FUTEX_PRIVATE)
	mov	x2, #0
	mov	x3, #0
	addr	x4, sum
	ldr	x5, =FUTEX_ADD_ONE
	call_kernel futex
	mov	w19, #74
	cmn	x0, #EFAULT
	b.ne	failed
	mov	x0, #0
	mov	x1, #0
	mov	x2, #NO_ADDRESS
	call_kernel mincore
	cmn	x0, #EFAULT
	b.ne	failed
	addr	x0, gate
	orr	x0, x0, #(1 << 56)
	mov	x1, #(FUTEX_WAIT | FUTEX_PRIVATE)
	mov	x2, #1
	mov	x3, #0
	call_kernel futex
	cmn	x0, #EFAULT
	b.ne	failed
	/*
	 * The timer breaks off a wait that nothing else ends, and the handler changes the word: the
	 * wait, made again, finds that. It has to be made with all it was given: of another word it
	 * would fail with EFAULT. The handler changes nothing until the signal finds the program at
	 * the wait, so one that comes early is not the last. It is installed as the fifth check's.
	 */
	addr	x9, wait_handler
	str_at	x9, action
	mov	x0, #SIGALRM
	bl	act
	mov	w19, #172
	cbnz	x0, failed
	addr	x1, often
	bl	timer_as
	cbnz	x0, failed
	addr	x0, broken_word
	mov	x1, #(FUTEX_WAIT | FUTEX_PRIVATE)
	mov	x2, #0
	mov	x3, #0
	mov	x8, #SYS_futex
broken_wait:
	svc	#0
	cmn	x0, #EAGAIN
	b.ne	failed
	addr	x1, not_any_more
	bl	timer_as
	cbnz	x0, failed
	ldr_at	x22, threads
	cmp	x22, #2
	b.hs	1f
	mov	x22, #2
1:	mov	x23, #1			/* the next thread's number; this one is 0 */
2:	cmp	x23, x22
	b.hs	3f
	/* ARM64's clone: flags, stack, where the parent's copy of the id goes, tls, the child's. */
	ldr	x0, =CLONE_JOINABLE
	addr	x1, adder_stacks
	mov	x9, #THREAD_STACK
	madd	x1, x23, x9, x1
	addr	x2, ids
	add	x2, x2, x23, lsl #2
	mov	x3, #0
	mov	x4, x2
	call_kernel clone
	cbz	x0, adder
	mov	w19, #112
	cmp	x0, #0
	b.lt	failed
	add	x23, x23, #1
	b	2b
3:	addr	x0, gate
	mov	x1, #(FUTEX_WAKE | FUTEX_PRIVATE)
	mov	x2, #1
	call_kernel futex
	mov	w19, #113
	cmp	x0, #0
	b.lt	failed
	b.ne	4f
	call_kernel sched_yield		/* it does not sleep yet */
	b	3b
4:	bl	adds
	mov	x23, #1
5:	cmp	x23, x22
	b.hs	7f
6:	addr	x0, ids
	add	x0, x0, x23, lsl #2
	ldr	w2, [x0]
	cbz	w2, 8f
	mov	x1, #FUTEX_WAIT		/* the kernel's wake at a thread's end is not private */
	mov	x3, #0
	call_kernel futex
	mov	w19, #115
	cbz	x0, 6b
	cmn	x0, #EAGAIN
	b.eq	6b
	b	failed
8:	add	x23, x23, #1
	b	5b
7:	mov	x1, #(2 * ADDS)
	mul	x1, x22, x1
	ldr_at	w0, sum
	mov	w19, #117
	cmp	w0, w1
	b.ne	failed

	/*
	 * 11. The child waits at a pipe until the program has changed the word both had when
	 * it was made, so it can only find the old value in memory of its own. It also finds the
	 * registers a call keeps, the stack pointer and the rounding mode of FPCR as they were.
	 */
	addr	x0, family
	mov	x1, #0
	call_kernel pipe2
	mov	w19, #121
	cbnz	x0, failed
	mov	w0, #1
	str_at	w0, own
	mov	x0, #B1_TOWARD_ZERO
	msr	fpcr, x0
	ldr	x22, =VALUE
	fmov	d0, x22
	fmov	d8, x22
	mov	x21, x22
	mov	x26, x22
	mov	x27, x22
	mov	x28, x22
	fmov	d15, x22
	mov	x20, sp
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, child
	mov	w19, #122
	cmp	x0, #0
	b.lt	failed
	mov	x24, x0
	mov	w0, #2
	str_at	w0, own
	ldr_at	w0, family+4
	addr	x1, line
	mov	x2, #1
	call_kernel write
	mov	w19, #123
	cmp	x0, #1
	b.ne	failed
	mov	x0, x24
	addr	x1, child_status
	mov	x2, #0
	mov	x3, #0
	call_kernel wait4
	mov	w19, #124
	cmp	x0, x24
	b.ne	failed
	/* A check of the child's that failed is the program's status too. */
	ldr_at	w19, child_status
	mov	w9, #(CHILD_STATUS << 8)
	cmp	w19, w9
	b.eq	1f
	lsr	w19, w19, #8
	cbnz	w19, failed
	mov	w19, #125
	b	failed
1:	mov	w19, #126
	ldr_at	w0, own
	cmp	w0, #2
	b.ne	failed
	b	checks_12

/* A thread the sixth check started takes its turns, then ends, alone. */
thread:
	bl	turns
	mov	x0, #0
	call_kernel exit
	udf	#0

/*
 * The eleventh check's child: what it finds of its maker's registers, its rounding mode and
 * its memory.
 */
child:
	bl	whole
	mov	w19, #131
	b.ne	failed
	cmp	x21, x22
	b.ne	failed
	cmp	x26, x22
	b.ne	failed
	cmp	x27, x22
	b.ne	failed
	cmp	x28, x22
	b.ne	failed
	fmov	x9, d15
	cmp	x9, x22
	b.ne	failed
	mov	x9, sp
	cmp	x9, x20
	b.ne	failed
	mrs	x0, fpcr
	mov	w19, #132
	cmp	x0, #B1_TOWARD_ZERO
	b.ne	failed
	ldr_at	w0, family
	addr	x1, byte
	mov	x2, #1
	call_kernel read
	mov	w19, #133
	cmp	x0, #1
	b.ne	failed
	mov	w19, #134
	ldr_at	w0, own
	cmp	w0, #1
	b.ne	failed
	mov	w0, #3
	str_at	w0, own
	call_kernel getppid
	mov	w19, #135
	cmp	x0, #1
	b.ne	failed
	mov	w19, #136
	ldr_at	w0, own
	cmp	w0, #3
	b.ne	failed
	mov	w19, #CHILD_STATUS
	b	failed

/*
 * A thread the tenth check started. The first one sleeps until it is woken, and ends once the
 * program sleeps on its id.
 */
adder:
	cmp	x23, #1
	b.ne	1f
	addr	x0, gate
	mov	x1, #(FUTEX_WAIT | FUTEX_PRIVATE)
	mov	x2, #0
	mov	x3, #0
	call_kernel futex
	mov	w19, #114
	cbnz	x0, failed
1:	bl	adds
	cmp	x23, #1
	b.ne	3f
	/*
	 * Moving who waits on the id to the same word moves nobody, and says how many they are.
	 * It is not private, as the wait is, and wakes nobody.
	 */
2:	addr	x0, ids+4
	mov	x1, #FUTEX_REQUEUE
	mov	x2, #0
	mov	x3, #1
	mov	x4, x0
	call_kernel futex
	mov	w19, #118
	cmp	x0, #0
	b.lt	failed
	b.ne	3f
	call_kernel sched_yield		/* it does not sleep yet */
	b	2b
3:	mov	x0, #0
	call_kernel exit
	udf	#0

/*
 * Adds 1 to the sum 2 * ADDS times, by this code and by the kernel in turn. This code adds
 * with an exclusive load and store; the kernel adds through FUTEX_WAKE_OP.
 */
adds:
	mov	x25, #ADDS
	addr	x6, sum
1:	ldxr	w0, [x6]
	add	w0, w0, #1
	stxr	w1, w0, [x6]
	cbnz	w1, 1b
	mov	x0, x6
	mov	x1, #(FUTEX_WAKE_OP | FUTEX_PRIVATE)
	mov	x2, #0
	mov	x3, #0
	mov	x4, x6
	ldr	x5, =FUTEX_ADD_ONE
	call_kernel futex
	mov	w19, #116
	cbnz	x0, failed
	subs	x25, x25, #1
	b.ne	1b
	ret

/*
 * Thread x23's turns: the token's values x23, x23 + threads and so on, each passed on by
 * adding one. Only the thread whose turn it is writes the token. Returns when the token has
 * gone round ROUNDS times, whoever had the last turn.
 */
turns:
	ldr_at	x2, threads
	mov	x9, #ROUNDS
	mul	x4, x2, x9
	mov	x3, x23
	addr	x6, token
1:	cmp	x3, x4
	b.hs	3f
2:	ldar	x5, [x6]
	cmp	x5, x3
	b.eq	4f
	yield
	b	2b
4:	add	x5, x3, #1
	stlr	x5, [x6]
	add	x3, x3, x2
	b	1b
3:	ldar	x5, [x6]
	cmp	x5, x4
	b.eq	5f
	yield
	b	3b
5:	ret

/* Writes the low x1 hexadecimal digits of x0 at x7, with zeros before, and leaves x7 after. */
b1_hex_digits:
	addr	x2, hex_digits
	lsl	x3, x1, #2		/* the bits still to write */
1:	sub	x3, x3, #4
	lsr	x4, x0, x3
	and	x4, x4, #0xf
	ldrb	w4, [x2, x4]
	strb	w4, [x7], #1
	cbnz	x3, 1b
	ret

	.section .rodata
/* The lines of an ARM64 kernel's /proc/cpuinfo entry around the fields of MIDR_EL1. */
b1_implementer:
	.ascii	"CPU implementer\t: 0x"
b1_implementer_end:
b1_variant:
	.ascii	"\nCPU architecture: 8\nCPU variant\t: 0x"
b1_variant_end:
b1_part:
	.ascii	"\nCPU part\t: 0x"
b1_part_end:
b1_revision:
	.ascii	"\nCPU revision\t: "
b1_revision_end:
b1_entry_end:
	.ascii	"\n\n"
b1_entry_end_end:

	.bss
/* The seventh check's entry for a processor, as MIDR_EL1 says it is to read. */
b1_entry:
	.skip	128
/* x22 in struct user_pt_regs, written without spaces for the macros. */
#define B2_X22	176
	.text
	.balign	4
checks_12:
	/*
	 * 12. The child stops itself, in the call that sends it the signal. Its debugger reads
	 * its registers as ARM64's debuggers do, by sets: the general ones (NT_PRSTATUS), the
	 * vector ones (NT_PRFPREG), the thread's pointer (NT_ARM_TLS) and the number of the call
	 * it stopped in (NT_ARM_SYSTEM_CALL).
	 */
	ldr	x22, =VALUE
	fmov	d0, x22
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, tracee
	mov	w19, #141
	cmp	x0, #0
	b.mi	failed
	mov	x24, x0
	bl	await
	mov	w19, #142
	mov	w9, #STOPPED_BY_STOP
	cmp	w0, w9
	b.ne	failed
	bl	look
	mov	w19, #143
	b.ne	failed
	/* The call it stopped in is kill. */
	mov	x0, #GETREGSET
	mov	x2, #NT_ARM_SYSTEM_CALL
	addr	x4, b2_call
	mov	x5, #4
	bl	b2_regset
	mov	w19, #144
	b.ne	failed
	ldr_at	w9, b2_call
	cmp	w9, #SYS_kill
	b.ne	failed
	/* x22 and the thread's pointer hold what the child put there before it stopped. */
	mov	w19, #145
	ldr	x10, =VALUE
	ldr_at	x9, seen_regs+B2_X22
	cmp	x9, x10
	b.ne	failed
	mov	x0, #GETREGSET
	mov	x2, #NT_ARM_TLS
	addr	x4, b2_tls
	mov	x5, #8
	bl	b2_regset
	b.ne	failed
	ldr	x10, =VALUE
	ldr_at	x9, b2_tls
	cmp	x9, x10
	b.ne	failed
	mov	x0, #GETREGSET
	mov	x2, #NT_PRFPREG
	addr	x4, seen_fp
	mov	x5, #FP_SIZE
	bl	b2_regset
	mov	w19, #146
	b.ne	failed
	mov	w19, #147
	ldr	x10, =VALUE
	ldr_at	x9, seen_fp
	cmp	x9, x10
	b.ne	failed
	/* One instruction: the one behind the call. */
	mov	x0, #SINGLESTEP
	mov	x2, #0
	mov	x3, #0
	bl	ask
	mov	w19, #148
	b.ne	failed
	bl	await
	mov	w19, #149
	cmp	w0, #STOPPED_BY_TRAP
	b.ne	failed
	bl	look
	mov	w19, #150
	addr	x10, stepped
	ldr_at	x9, seen_regs+REGS_PC
	cmp	x9, x10
	b.ne	failed
	mov	w19, #151
	ldr_at	x9, seen_regs+B2_X22
	cmp	x9, #1
	b.ne	failed
	/*
	 * A breakpoint over the next instruction but one, and another value in x22. The word
	 * written is the child's own eight bytes there, which are the program's, with brk #0
	 * over the first four.
	 */
	addr	x2, break_at
	ldr	x3, [x2]
	and	x3, x3, #0xffffffff00000000
	ldr	w9, =BRK_0
	orr	x3, x3, x9
	mov	x0, #POKETEXT
	bl	ask
	mov	w19, #152
	b.ne	failed
	mov	x9, #2
	str_at	x9, seen_regs+B2_X22
	mov	x0, #SETREGSET
	mov	x2, #NT_PRSTATUS
	addr	x4, seen_regs
	mov	x5, #REGS_SIZE
	bl	b2_regset
	mov	w19, #153
	b.ne	failed
	mov	x0, #CONT
	mov	x2, #0
	mov	x3, #0
	bl	ask
	mov	w19, #154
	b.ne	failed
	bl	await
	mov	w19, #155
	cmp	w0, #STOPPED_BY_TRAP
	b.ne	failed
	bl	look
	/* ARM64's brk stops before it: the pc is the breakpoint's own. */
	mov	w19, #156
	addr	x10, break_at
	ldr_at	x9, seen_regs+REGS_PC
	cmp	x9, x10
	b.ne	failed
	mov	w19, #157
	ldr_at	x9, seen_regs+B2_X22
	cmp	x9, #2
	b.ne	failed
	/* The child ends with the sum of these two. */
	mov	x9, #2
	str_at	x9, seen_fp
	mov	x0, #SETREGSET
	mov	x2, #NT_PRFPREG
	addr	x4, seen_fp
	mov	x5, #FP_SIZE
	bl	b2_regset
	mov	w19, #158
	b.ne	failed
	/* x22, and the pc past the breakpoint, as a debugger moves it on. */
	mov	x9, #(CHILD_STATUS - 2)
	str_at	x9, seen_regs+B2_X22
	addr	x9, break_at+4
	str_at	x9, seen_regs+REGS_PC
	mov	x0, #SETREGSET
	mov	x2, #NT_PRSTATUS
	addr	x4, seen_regs
	mov	x5, #REGS_SIZE
	bl	b2_regset
	mov	w19, #159
	b.ne	failed
	mov	x0, #CONT
	mov	x2, #0
	mov	x3, #0
	bl	ask
	mov	w19, #160
	b.ne	failed
	bl	await
	mov	w19, #161
	mov	w9, #(CHILD_STATUS << 8)
	cmp	w0, w9
	b.ne	failed

	/* 13. A line through a pair of sockets. */
	mov	x0, #AF_UNIX
	mov	x1, #SOCK_STREAM
	mov	x2, #0
	addr	x3, family
	call_kernel socketpair
	mov	w19, #181
	cbnz	x0, failed
	ldr_at	w0, family
	addr	x1, pty_line
	mov	x2, #(pty_line_end - pty_line)
	call_kernel write
	mov	w19, #182
	cmp	x0, #(pty_line_end - pty_line)
	b.ne	failed
	str_at	wzr, typed
	ldr_at	w0, family+4
	addr	x1, typed
	mov	x2, #16
	call_kernel read
	mov	w19, #183
	cmp	x0, #(pty_line_end - pty_line)
	b.ne	failed
	ldr_at	w9, typed
	ldr_at	w10, pty_line
	mov	w19, #184
	cmp	w9, w10
	b.ne	failed

	/*
	 * 14. One line for each function between this program and the read itself: the kernel's
	 * own stack of the task, as /proc/self/stack tells it.
	 */
	addr	x0, stack_path
	bl	read_whole
	mov	w19, #191
	b.mi	failed
	addr	x1, stack_entry
	mov	x2, #(stack_entry_end - stack_entry)
	bl	count
	mov	w19, #192
	cmp	x0, #LEAST_DEPTH
	b.lo	failed
	/* The event of a processor going from one task to another, which a sleep makes happen. */
	mov	x0, #AT_FDCWD
	addr	x1, tracing_dir
	mov	x2, #0700
	call_kernel mkdirat
	addr	x0, tracefs_name
	addr	x1, tracing_dir
	addr	x2, tracefs_name
	mov	x3, #0
	mov	x4, #0
	call_kernel mount
	mov	w19, #193
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, event_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #194
	cmp	x0, #0
	b.mi	failed
	mov	x24, x0
	mov	x0, x24
	addr	x1, event_on
	mov	x2, #1
	call_kernel write
	mov	w19, #195
	cmp	x0, #1
	b.ne	failed
	addr	x0, short_sleep
	mov	x1, #0
	call_kernel nanosleep
	mov	x0, x24
	addr	x1, event_off
	mov	x2, #1
	call_kernel write
	mov	w19, #196
	cmp	x0, #1
	b.ne	failed
	addr	x0, trace_path
	bl	read_whole
	mov	w19, #197
	b.mi	failed
	addr	x1, event_name
	mov	x2, #(event_name_end - event_name)
	bl	count
	mov	w19, #198
	cbz	x0, failed

	/* 15. A few times, as the two threads might still run in the other order. */
	mov	w22, #4
1:	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #201
	cmp	x0, #0
	b.mi	failed
	b.eq	leaver
	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #202
	cmp	w0, #0x700
	b.ne	failed
	subs	w22, w22, #1
	b.ne	1b

	/* 16. */
	addr	x1, began
	bl	now
	mov	w22, #CALLS
1:	call_kernel getppid
	subs	w22, w22, #1
	b.ne	1b
	mov	x3, #CALLS
	addr	x1, call_cost
	mov	x2, #(call_cost_end - call_cost)
	addr	x7, call_digits_end
	bl	say_cost
	addr	x1, began
	bl	now
	mov	w22, #MAPPINGS
2:	mov	x0, #0
	mov	x1, #PAGE
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #211
	cmp	x0, #0
	b.mi	failed
	mov	w19, #212
	ldr	x9, [x0]
	cbnz	x9, failed
	str	x0, [x0]
	mov	x1, #PAGE
	call_kernel munmap
	mov	w19, #213
	cbnz	x0, failed
	subs	w22, w22, #1
	b.ne	2b
	mov	x3, #MAPPINGS
	addr	x1, page_cost
	mov	x2, #(page_cost_end - page_cost)
	addr	x7, page_digits_end
	bl	say_cost
	addr	x1, began
	bl	now
	mov	w22, #PROCESSES
3:	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #214
	cmp	x0, #0
	b.mi	failed
	b.ne	4f
	mov	x0, #7
	call_kernel exit_group
	udf	#0
4:	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #215
	cmp	w0, #0x700
	b.ne	failed
	subs	w22, w22, #1
	b.ne	3b
	mov	x3, #PROCESSES
	addr	x1, fork_cost
	mov	x2, #(fork_cost_end - fork_cost)
	addr	x7, fork_digits_end
	bl	say_cost
	addr	x1, began
	bl	now
	mov	w22, #PROCESSES
	addr	x9, own_path
	str_at	x9, own_arguments
	addr	x9, again
	str_at	x9, own_arguments+8
5:	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #216
	cmp	x0, #0
	b.mi	failed
	b.ne	6f
	addr	x0, own_path
	addr	x1, own_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #217
	b	failed
6:	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #218
	cmp	w0, #0x700
	b.ne	failed
	subs	w22, w22, #1
	b.ne	5b
	mov	x3, #PROCESSES
	addr	x1, exec_cost
	mov	x2, #(exec_cost_end - exec_cost)
	addr	x7, exec_digits_end
	bl	say_cost
	/*
	 * The kernel moves the arguments to their place on the new program's stack, and reads each
	 * there to find where the next begins. One that it reads as zeros ends early, and the next
	 * begins among the long one's letters.
	 */
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #216
	cmp	x0, #0
	b.mi	failed
	b.ne	8f
	addr	x9, long_argument
	str_at	x9, own_arguments
	mov	w10, #LONG_LETTER
	ldr	x11, =LONG_ARGUMENT
7:	strb	w10, [x9], #1
	subs	x11, x11, #1
	b.ne	7b
	addr	x0, own_path
	addr	x1, own_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #217
	b	failed
8:	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #218
	cmp	w0, #0x700
	b.ne	failed

	/* 17. Each page holds its number, counted down to 1. */
	mov	x0, #0
	mov	x1, #(INHERITED * PAGE)
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #221
	cmp	x0, #0
	b.mi	failed
	mov	x23, x0
	mov	x9, #INHERITED
1:	str	x9, [x0]
	add	x0, x0, #PAGE
	subs	x9, x9, #1
	b.ne	1b
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #222
	cmp	x0, #0
	b.mi	failed
	b.eq	heir
	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	lsr	w19, w0, #8		/* a child that failed says where */
	cmp	w0, #0x700
	b.ne	failed
	/* What the child changed is its own. */
	mov	w19, #223
	ldr	x9, [x23]
	cmp	x9, #INHERITED
	b.ne	failed
	b	checks_18

/*
 * Asks request x0 of process x24 for the set of registers x2, through the x5 bytes at x4.
 * Flags and x0 as ask leaves them.
 */
b2_regset:
	addr	x3, b2_iov
	stp	x4, x5, [x3]
	b	ask

/* The seventeenth check's child: the pages at x23 are its maker's. */
heir:
	bl	faults
	mov	x25, x22
	addr	x1, began
	bl	now
	mov	w19, #224
	mov	x0, x23
	mov	x9, #INHERITED
1:	ldr	x10, [x0]
	cmp	x10, x9
	b.ne	failed
	add	x0, x0, #PAGE
	subs	x9, x9, #1
	b.ne	1b
	str	xzr, [x23]
	bl	faults
	sub	x22, x22, x25
	mov	w19, #225
	cmp	x22, #MOST_FAULTS
	b.hi	failed
	mov	x3, #INHERITED
	addr	x1, heir_cost
	mov	x2, #(heir_cost_end - heir_cost)
	addr	x7, heir_digits_end
	bl	say_cost
	mov	w19, #7
	b	failed

/*
 * The process of the fifteenth check: on one processor only, where the thread it starts waits
 * until its first thread has ended. The new thread ends the process, with status 7.
 */
leaver:
	mov	x0, #0
	mov	x1, #8
	addr	x2, one_processor
	call_kernel sched_setaffinity
	mov	w19, #203
	cmp	x0, #0
	b.mi	failed
	ldr	x0, =CLONE_THREADS
	addr	x1, stacks+THREAD_STACK
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #204
	cmp	x0, #0
	b.mi	failed
	b.eq	1f
	mov	x0, #5			/* exit: this thread alone */
	call_kernel exit
	udf	#0
1:	mov	x0, #7
	call_kernel exit_group
	udf	#0

/*
 * The process the twelfth check traces. It leaves VALUE in x22, in v0 and in its thread's
 * pointer, stops itself, and ends with the sum of what its debugger left in v0 and x22.
 */
tracee:
	mov	x0, #TRACEME
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	call_kernel ptrace
	mov	w19, #171
	cbnz	x0, failed
	msr	tpidr_el0, x22
	call_kernel getpid
	mov	x1, #SIGSTOP
	call_kernel kill
	mov	x22, #1
stepped:
	nop
break_at:
	nop
	fmov	x19, d0
	add	w19, w19, w22
	b	failed

	.data
	.balign	8
/* The vector a set of registers is read into or written from: where, and how many bytes. */
b2_iov:
	.quad	0, 0
/* The child's thread pointer, and the number of the call it stopped in. */
b2_tls:
	.quad	0
b2_call:
	.long	0
	.text
/* The length of the bytes from start to end, which the assembler knows only once it lays them out. */
.macro	c1_length reg, start, end
	adrp	\reg, \end
	add	\reg, \reg, :lo12:\end
	adrp	x17, \start
	add	x17, x17, :lo12:\start
	sub	\reg, \reg, x17
.endm
/* A mapping at the address asked for, or none: PRIVATE, ANONYMOUS, FIXED_NOREPLACE. */
#define C1_MAP_AT_FIXED	0x100022
/* mov w0, #42; ret: the code each far page holds. */
#define C1_RETURN_42	0x52800540
#define C1_RET		0xd65f03c0
/* b .: an instruction that goes nowhere, for ever. */
#define C1_FOR_EVER	0x14000000

	.text
	.balign	4
checks_18:
	/* 18. */
	addr	x0, shared_name
	addr	x1, shared_dir
	addr	x2, shared_type
	mov	x3, #MS_RDONLY
	addr	x4, shared_options
	call_kernel mount
	mov	w19, #231
	cbnz	x0, failed
	bl	look_at_word
	mov	w19, #232
	cbnz	x0, failed
	mov	w19, #233
	addr	x9, about_file
	ldr	x0, [x9, #STAT_SIZE]
	c1_length x1, word, word_end
	cmp	x0, x1
	b.ne	failed
	ldr	w0, [x9, #STAT_UID]
	cmp	w0, #OWNER
	b.ne	failed
	ldr	w0, [x9, #STAT_MODE]
	ldr	w1, =FILE_MODE
	cmp	w0, w1
	b.ne	failed
	addr	x0, word_path
	bl	read_whole
	mov	w19, #234
	b.mi	failed
	mov	w19, #235
	c1_length x1, word, word_end
	cmp	x25, x1
	b.ne	failed
	addr	x1, word
	c1_length x2, word, word_end
	bl	count
	mov	w19, #236
	cmp	x0, #1
	b.ne	failed
	mov	x0, #AT_FDCWD		/* open, to write */
	addr	x1, word_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #237
	cmn	x0, #EROFS
	b.ne	failed
	mov	x0, #AT_FDCWD		/* open */
	addr	x1, absent_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #238
	cmn	x0, #ENOENT
	b.ne	failed
	/* The folder's names: both are there, once each. */
	mov	x0, #AT_FDCWD
	addr	x1, shared_dir
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	call_kernel openat
	mov	w19, #239
	cmp	x0, #0
	b.lt	failed
	mov	x24, x0
	mov	x0, x24
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel getdents64
	mov	w19, #240
	cmp	x0, #0
	b.le	failed
	mov	x25, x0
	addr	x1, word_name
	c1_length x2, word_name, word_name_end
	bl	count
	mov	w19, #241
	cmp	x0, #1
	b.ne	failed
	addr	x1, inner_name
	c1_length x2, inner_name, inner_name_end
	bl	count
	mov	w19, #242
	cmp	x0, #1
	b.ne	failed
	mov	x0, x24			/* getdents64, past the last name */
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel getdents64
	mov	w19, #243
	cbnz	x0, failed
	addr	x1, began
	bl	now
	mov	w22, #LOOKS
1:	bl	look_at_word
	mov	w19, #244
	cbnz	x0, failed
	subs	w22, w22, #1
	b.ne	1b
	mov	x3, #LOOKS
	addr	x1, look_cost
	c1_length x2, look_cost, look_cost_end
	addr	x7, look_digits_end
	bl	say_cost
	addr	x1, began
	bl	now
	mov	w22, #LOOKS
1:	addr	x0, word_path
	bl	read_whole
	mov	w19, #245
	b.mi	failed
	subs	w22, w22, #1
	b.ne	1b
	mov	x3, #LOOKS
	addr	x1, read_cost
	c1_length x2, read_cost, read_cost_end
	addr	x7, read_digits_end
	bl	say_cost
	addr	x0, shared_name		/* mount, to be written from now on */
	addr	x1, shared_dir
	addr	x2, shared_type
	mov	x3, #MS_REMOUNT
	addr	x4, shared_options
	call_kernel mount
	mov	w19, #246
	cbnz	x0, failed
	/* The word twice, the second time at the end, then cut to one and a half. */
	mov	w19, #247
	bl	write_made
	b.mi	failed
	mov	x24, x0
	mov	x0, x24			/* write */
	addr	x1, word
	c1_length x2, word, word_end
	mov	x9, x2
	call_kernel write
	mov	w19, #248
	cmp	x0, x9
	b.ne	failed
	mov	x0, x24			/* fallocate */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #PAGE
	call_kernel fallocate
	mov	w19, #255
	cbnz	x0, failed
	mov	x0, x24			/* lseek, to its end */
	mov	x1, #0
	mov	x2, #2
	call_kernel lseek
	cmp	x0, #PAGE
	b.ne	failed
	mov	x0, x24			/* ftruncate */
	mov	x1, #CUT
	call_kernel ftruncate
	mov	w19, #249
	cbnz	x0, failed
	mov	x0, x24			/* fsync */
	call_kernel fsync
	cbnz	x0, failed
	mov	x0, x24			/* close */
	call_kernel close
	mov	x0, #AT_FDCWD		/* rename */
	addr	x1, made_path
	mov	x2, #AT_FDCWD
	addr	x3, moved_path
	mov	x4, #0
	call_kernel renameat2
	mov	w19, #250
	cbnz	x0, failed
	mov	x0, #AT_FDCWD		/* open, by the name it had */
	addr	x1, made_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #251
	cmn	x0, #ENOENT
	b.ne	failed
	addr	x0, moved_path
	bl	read_whole
	mov	w19, #252
	b.mi	failed
	cmp	x25, #CUT
	b.ne	failed
	addr	x1, word
	c1_length x2, word, word_end
	bl	count
	cmp	x0, #1
	b.ne	failed
	mov	x0, #AT_FDCWD		/* stat */
	addr	x1, moved_path
	addr	x2, about_file
	mov	x3, #0
	call_kernel newfstatat
	mov	w19, #93
	cbnz	x0, failed
	mov	x0, #CLOCK_REALTIME
	addr	x1, ended
	call_kernel clock_gettime
	ldr_at	x0, ended
	addr	x9, about_file
	ldr	x1, [x9, #STAT_CHANGED]
	sub	x0, x0, x1
	add	x0, x0, #JUST_NOW	/* either clock may be a little ahead */
	cmp	x0, #(2 * JUST_NOW)
	b.hi	failed
	mov	x0, #AT_FDCWD		/* mkdir */
	addr	x1, box_path
	mov	x2, #0700
	call_kernel mkdirat
	mov	w19, #253
	cbnz	x0, failed
	mov	x0, #AT_FDCWD		/* rmdir */
	addr	x1, box_path
	mov	x2, #AT_REMOVEDIR
	call_kernel unlinkat
	cbnz	x0, failed
	addr	x1, began
	bl	now
	mov	w22, #LOOKS
1:	mov	w19, #254
	bl	write_made
	b.mi	failed
	call_kernel close
	mov	x0, #AT_FDCWD		/* unlink */
	addr	x1, made_path
	mov	x2, #0
	call_kernel unlinkat
	cbnz	x0, failed
	subs	w22, w22, #1
	b.ne	1b
	mov	x3, #LOOKS
	addr	x1, made_cost
	c1_length x2, made_cost, made_cost_end
	addr	x7, made_digits_end
	bl	say_cost

	/* The nineteenth check: x22 is the file, x23 where it is mapped. */
	addr	x0, mapped_path
	bl	open_new
	mov	w19, #226
	b.mi	failed
	mov	x0, x22			/* write */
	addr	x1, word
	c1_length x2, word, word_end
	mov	x9, x2
	call_kernel write
	cmp	x0, x9
	b.ne	failed
	mov	x1, #PAGE
	mov	x3, #MAP_SHARED
	bl	map_file
	mov	w19, #227
	b.mi	failed
	mov	x23, x0
	ldrb	w0, [x23]
	cmp	w0, #'f'
	b.ne	failed
	mov	w0, #'F'
	strb	w0, [x23]
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	mov	w19, #228
	cmp	x0, #0
	b.lt	failed
	cbz	x0, mapper
	mov	x24, x0
	bl	await
	mov	w19, #228
	cmp	w0, #(7 << 8)
	b.ne	failed
	ldrb	w0, [x23, #1]
	cmp	w0, #'R'
	b.ne	failed
	mov	x0, x22			/* pread64 */
	addr	x1, text
	mov	x2, #2
	mov	x3, #0
	call_kernel pread64
	mov	w19, #229
	addr	x9, text
	ldrh	w0, [x9]
	mov	w1, #('F' | ('R' << 8))
	cmp	w0, w1
	b.ne	failed
	mov	x0, x22			/* pwrite64 */
	addr	x1, mapped_path
	mov	x2, #1
	mov	x3, #2
	call_kernel pwrite64
	mov	w19, #230
	ldrb	w0, [x23, #2]
	cmp	w0, #'/'
	b.ne	failed
	mov	x1, #PAGE		/* one of its own */
	mov	x3, #MAP_PRIVATE
	bl	map_file
	mov	w19, #205
	b.mi	failed
	mov	w1, #'x'
	strb	w1, [x0]
	ldrb	w1, [x0, #1]
	cmp	w1, #'R'
	b.ne	failed
	ldrb	w0, [x23]
	cmp	w0, #'F'
	b.ne	failed
	mov	x0, x22			/* fsync */
	call_kernel fsync
	mov	w19, #206
	cbnz	x0, failed
	ldrb	w0, [x23]
	cmp	w0, #'F'
	b.ne	failed
	/* The folder in a second place: x25 is the file there, x24 where that is mapped. */
	mov	x0, #AT_FDCWD		/* mkdir */
	addr	x1, twice_dir
	mov	x2, #0700
	call_kernel mkdirat
	addr	x0, shared_name		/* mount */
	addr	x1, twice_dir
	addr	x2, shared_type
	mov	x3, #MS_RDONLY
	addr	x4, shared_options
	call_kernel mount
	mov	w19, #225
	cbnz	x0, failed
	mov	x0, #AT_FDCWD		/* open */
	addr	x1, twice_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmn	x0, #EROFS
	b.ne	failed
	mov	x0, #AT_FDCWD		/* open */
	addr	x1, twice_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	cmp	x0, #0
	b.lt	failed
	mov	x25, x0
	mov	x0, #0			/* mmap */
	mov	x1, #PAGE
	mov	x2, #1
	mov	x3, #MAP_SHARED
	mov	x4, x25
	mov	x5, #0
	call_kernel mmap
	cmp	x0, #0
	b.lt	failed
	mov	x24, x0
	ldrb	w0, [x24]
	cmp	w0, #'F'
	b.ne	failed
	mov	x0, x22			/* ftruncate */
	mov	x1, #0
	call_kernel ftruncate
	mov	w19, #207
	cbnz	x0, failed
	mov	x0, x22			/* pwrite64 */
	addr	x1, word
	c1_length x2, word, word_end
	mov	x9, x2
	mov	x3, #0
	call_kernel pwrite64
	cmp	x0, x9
	b.ne	failed
	ldrb	w0, [x23]
	cmp	w0, #'f'
	b.ne	failed
	mov	w0, #'F'
	strb	w0, [x23]
	mov	w19, #210
	ldrb	w0, [x24]
	cmp	w0, #'F'
	b.ne	failed
	mov	x0, x24			/* munmap */
	mov	x1, #PAGE
	call_kernel munmap
	mov	x0, x25			/* close */
	call_kernel close
	addr	x0, twice_dir		/* umount2 */
	mov	x1, #0
	call_kernel umount2
	cbnz	x0, failed
	mov	x0, x23			/* munmap */
	mov	x1, #PAGE
	call_kernel munmap
	mov	x0, x22			/* close */
	call_kernel close

	addr	x0, long_path
	bl	open_new
	mov	w19, #208
	b.mi	failed
	mov	x0, x22			/* ftruncate */
	mov	x1, #LONG
	call_kernel ftruncate
	cbnz	x0, failed
	addr	x1, began
	bl	now
	mov	w25, #LONG_ROUNDS
1:	mov	x1, #LONG
	mov	x3, #MAP_SHARED
	bl	map_file
	mov	w19, #208
	b.mi	failed
	mov	w9, #(LONG / PIECE)
	mov	x10, x0
2:	ldrb	w11, [x10]
	add	w11, w11, #1
	strb	w11, [x10]
	add	x10, x10, #(PIECE / 4096), lsl #12
	subs	w9, w9, #1
	b.ne	2b
	mov	x1, #LONG		/* munmap */
	call_kernel munmap
	cbnz	x0, failed
	subs	w25, w25, #1
	b.ne	1b
	mov	x0, x22			/* pread64, of the last byte that was written */
	addr	x1, text
	mov	x2, #1
	mov	x3, #(LONG - PIECE)
	call_kernel pread64
	mov	w19, #209
	ldrb_at	w0, text
	cmp	w0, #LONG_ROUNDS
	b.ne	failed
	mov	x0, x22			/* ftruncate */
	mov	x1, #0
	call_kernel ftruncate
	cbnz	x0, failed
	mov	x0, x22			/* close */
	call_kernel close
	mov	x0, #AT_FDCWD		/* unlink */
	addr	x1, long_path
	mov	x2, #0
	call_kernel unlinkat
	cbnz	x0, failed
	mov	x3, #(LONG / PIECE * LONG_ROUNDS)
	addr	x1, piece_cost
	c1_length x2, piece_cost, piece_cost_end
	addr	x7, piece_digits_end
	bl	say_cost

	/* The twentieth check. */
	addr	x19, jumper
	bl	forked
	mov	w19, #10
	cmp	w0, #SIGSEGV
	b.ne	failed

	/* The twenty-first check: x22 is the file, x23 and x25 where it is mapped. */
	mov	x0, #AT_FDCWD		/* open */
	addr	x1, lost_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmn	x0, #ENOENT
	b.eq	3f
	mov	w19, #11
	mov	x22, x0
	cmp	x0, #0
	b.lt	failed
	mov	x1, #LOST
	mov	x3, #MAP_PRIVATE
	bl	map_file
	mov	w19, #12
	b.mi	failed
	mov	x25, x0
	mov	x1, #LOST
	mov	x3, #MAP_SHARED
	bl	map_file
	b.mi	failed
	mov	x23, x0
	mov	w19, #13
	ldrb	w0, [x23]
	cmp	w0, #'d'
	b.ne	failed
	addr	x0, lose_path
	mov	x24, x22
	bl	open_new
	mov	x22, x24
	mov	w19, #14
	b.mi	failed
	mov	w24, #LOOKS_LOST
1:	mov	x0, #AT_FDCWD		/* access */
	addr	x1, gone_path
	mov	x2, #0
	mov	x3, #0
	call_kernel faccessat
	cbz	x0, 2f
	addr	x0, short_sleep		/* nanosleep */
	mov	x1, #0
	call_kernel nanosleep
	subs	w24, w24, #1
	b.ne	1b
	mov	w19, #15
	b	failed
2:	addr	x19, lost_reader
	bl	forked
	mov	w19, #16
	cmp	w0, #SIGBUS
	b.ne	failed
	addr	x19, lost_writer
	bl	forked
	mov	w19, #17
	cmp	w0, #SIGBUS
	b.ne	failed
	/* The kernel copies from the page as its own. */
	call_kernel getpid
	addr	x9, text
	str_at	x9, lost_to
	add	x9, x23, #(3 * PIECE / 4096), lsl #12
	str_at	x9, lost_from
	addr	x1, lost_to		/* process_vm_readv */
	mov	x2, #1
	addr	x3, lost_from
	mov	x4, #1
	mov	x5, #0
	call_kernel process_vm_readv
	mov	w19, #18
	cmn	x0, #EFAULT
	b.ne	failed
	/* And changes a word of it. */
	addr	x0, nobody		/* futex */
	mov	x1, #FUTEX_WAKE_OP
	mov	x2, #1
	mov	x3, #1
	add	x4, x23, #(4 * PIECE / 4096), lsl #12
	mov	x5, #0			/* put 0 in it */
	call_kernel futex
	mov	w19, #19
	cmn	x0, #EIO
	b.ne	failed
	mov	x0, #1			/* write */
	addr	x1, lost_line
	c1_length x2, lost_line, lost_line_end
	call_kernel write
3:
	/*
	 * The twenty-second check: x22 is at the next place to map. Each page gets the two
	 * instructions of a function that returns 42, which runs there once the processor sees
	 * them as instructions: the data cache is cleaned to the point of unification and the
	 * instruction cache's line is dropped, as ARM64 asks of code a program writes.
	 */
	addr	x22, c1_far_places
4:	ldr	x0, [x22]
	cbz	x0, 5f
	mov	x1, #4096		/* mmap */
	mov	x2, #7			/* to read, write and run */
	movz	x3, #(C1_MAP_AT_FIXED & 0xffff)
	movk	x3, #(C1_MAP_AT_FIXED >> 16), lsl #16
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #219
	ldr	x9, [x22]
	cmp	x0, x9
	b.ne	far_place_failed
	ldr	w9, =C1_RETURN_42
	str	w9, [x0]
	ldr	w9, =C1_RET
	str	w9, [x0, #4]
	dc	cvau, x0
	dsb	ish
	ic	ivau, x0
	dsb	ish
	isb
	blr	x0
	mov	w19, #220
	cmp	w0, #42
	b.ne	failed
	add	x22, x22, #8
	b	4b
5:
	/*
	 * 23. Each run's places are held against the first run's: x23 and x25 gather the bits in
	 * which a mapping and a stack were ever elsewhere. A bit that is never among them in
	 * seven runs is one that is not chosen at random, but for one time in 128, so what is
	 * asked for is one of several bits.
	 */
	mov	x0, #AT_FDCWD		/* open, to write */
	addr	x1, random_path
	mov	x2, #1
	mov	x3, #0
	call_kernel openat
	mov	w19, #185
	cmp	x0, #0
	b.lt	failed
	addr	x1, c1_most_random	/* write */
	mov	x2, #2
	call_kernel write
	mov	w19, #186
	cmp	x0, #2
	b.ne	failed
	addr	x0, places_pipe		/* pipe */
	mov	x1, #0
	call_kernel pipe2
	mov	w19, #187
	cbnz	x0, failed
	ldr_at	w0, places_pipe+4	/* dup2 */
	mov	x1, #PLACES_FILE
	mov	x2, #0
	call_kernel dup3
	cmp	x0, #PLACES_FILE
	b.ne	failed
	addr	x9, own_path
	str_at	x9, own_arguments
	addr	x9, tell_places
	str_at	x9, own_arguments+8
	mov	x23, #0
	mov	x25, #0
	mov	w22, #PLACES_RUNS
1:	addr	x19, teller
	bl	forked
	mov	w19, #188
	cmp	w0, #0x700
	b.ne	failed
	ldr_at	w0, places_pipe		/* read */
	addr	x1, places
	mov	x2, #16
	call_kernel read
	mov	w19, #189
	cmp	x0, #16
	b.ne	failed
	addr	x9, places
	ldp	x0, x1, [x9]
	addr	x10, first_places
	cmp	w22, #PLACES_RUNS
	b.ne	2f
	stp	x0, x1, [x10]
2:	ldp	x11, x12, [x10]
	eor	x0, x0, x11
	orr	x23, x23, x0
	eor	x1, x1, x12
	orr	x25, x25, x1
	subs	w22, w22, #1
	b.ne	1b
	mov	w19, #190
	lsr	x23, x23, #40		/* only with more than 28 bits */
	cbz	x23, failed
	mov	w19, #199
	lsr	x25, x25, #26
	cbz	x25, failed
	b	checks_24

/* The nineteenth check's child: it has its maker's mapping of the file at x23. */
mapper:
	mov	w19, #210
	ldrb	w0, [x23]
	cmp	w0, #'F'
	b.ne	failed
	mov	w0, #'R'
	strb	w0, [x23, #1]
	mov	w19, #7
	b	failed

/* The twenty-third check's child runs this program again, to say where its memory is. */
teller:
	addr	x0, own_path
	addr	x1, own_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #200
	b	failed

/*
 * The twentieth check's child: with SIGSEGV's default action back, it goes on in its data,
 * at an instruction that would branch to itself for ever. The data is not to be run, so the
 * child ends with SIGSEGV. The caches are made to agree first, so that only the page's
 * permission stops it.
 */
jumper:
	mov	x0, #SIGSEGV		/* rt_sigaction: the default */
	addr	x1, no_action
	mov	x2, #0
	mov	x3, #8
	call_kernel rt_sigaction
	mov	w19, #20
	addr	x0, text
	ldr	w1, =C1_FOR_EVER	/* if it did: for ever */
	str	w1, [x0]
	dc	cvau, x0
	dsb	ish
	ic	ivau, x0
	dsb	ish
	isb
	br	x0

/* The twenty-first check's children read the lost file, and write a page of their own of it. */
lost_reader:
	mov	w19, #20
	add	x9, x23, #(PIECE / 4096), lsl #12
	ldrb	w0, [x9]
	b	failed
lost_writer:
	mov	w19, #20
	add	x9, x25, #(2 * PIECE / 4096), lsl #12
	mov	w0, #1
	strb	w0, [x9]
	b	failed

/*
 * Makes the file at made_path, or empties it, and writes the word there. The open file's number
 * is in x0, and the flags say "mi" when something failed. Keeps x22.
 */
write_made:
	mov	x0, #AT_FDCWD		/* open */
	addr	x1, made_path
	mov	x2, #(O_RDWR | O_CREAT | O_TRUNC | O_APPEND)
	mov	x3, #0600
	call_kernel openat
	tbnz	x0, #63, 1f
	mov	x9, x0
	addr	x1, word		/* write */
	c1_length x2, word, word_end
	mov	x10, x2
	call_kernel write
	cmp	x0, x10
	mov	x0, #-1
	b.ne	1f
	mov	x0, x9
1:	cmp	x0, #0
	ret

look_at_word:
	mov	x0, #AT_FDCWD		/* stat */
	addr	x1, word_path
	addr	x2, about_file
	mov	x3, #0
	call_kernel newfstatat
	ret

	.section .rodata
/*
 * Where the twenty-second check maps a page: the lowest a program may have, the first beyond
 * 39 bits, one in the middle, and one near the top of ARM64's 48 bits. Nothing else is at the
 * last: a stack begins in the last 1 GiB, and the kernel's own choice of a place for a mapping
 * is at least 9 MiB below that, the most this stack may grow and its guard. What is further
 * down may be taken. The host's pages of a process on Linux go there, and are longer than the
 * memory the kernel has.
 */
	.balign	8
c1_far_places:
	.quad	0x10000, 0x8000000000, 0x555555555000, 0xffffbfc00000, 0
/* The most bits of a mapping's place that ARM64 chooses at random, with 48 bits and 4 KiB pages. */
c1_most_random:
	.ascii	"33"
	.text
	.text
	.balign	4
checks_24:
	/* 24. */
	addr	x19, filtered
	bl	forked
	lsr	w19, w0, #8		/* a child that failed says where */
	cmp	w0, #SIGSYS
	b.ne	failed

	/* 25. x22 is the timer's file, x23 the epoll. */
	mov	x0, #CLOCK_MONOTONIC
	mov	x1, #0
	call_kernel timerfd_create
	mov	w19, #30
	cmp	x0, #0
	b.mi	failed
	mov	x22, x0
	mov	x1, #0
	addr	x2, once_soon
	mov	x3, #0
	call_kernel timerfd_settime
	cbnz	x0, failed
	mov	x0, #0
	call_kernel epoll_create1
	mov	w19, #36
	cmp	x0, #0
	b.mi	failed
	mov	x23, x0
	mov	x1, #1			/* EPOLL_CTL_ADD: to be read */
	mov	x2, x22
	addr	x3, c2_when_read
	call_kernel epoll_ctl
	cbnz	x0, failed
	/* epoll_pwait with no mask of signals is epoll_wait. */
	mov	x0, x23
	addr	x1, text
	mov	x2, #1
	mov	x3, #10000
	mov	x4, #0
	mov	x5, #8
	call_kernel epoll_pwait
	mov	w19, #37
	cmp	x0, #1
	b.ne	failed
	/* ARM64's struct epoll_event is not packed: its data is 8 bytes in. */
	ldr_at	w0, text+8
	cmp	w0, #0x64
	b.ne	failed
	mov	x0, x23
	call_kernel close
	mov	x0, x22
	call_kernel close
	addr	x0, shared_name
	mov	x1, #0
	call_kernel memfd_create
	mov	w19, #38
	cmp	x0, #0
	b.mi	failed
	mov	x22, x0
	mov	x1, #PAGE
	call_kernel ftruncate
	cbnz	x0, failed
	mov	x1, #PAGE
	mov	x3, #MAP_SHARED
	bl	map_file
	b.mi	failed
	mov	x23, x0
	mov	w0, #'a'
	strb	w0, [x23]
	addr	x19, sharer
	bl	forked
	mov	w19, #39
	cmp	w0, #0x700
	b.ne	failed
	ldrb	w0, [x23]
	cmp	w0, #'b'
	b.ne	failed
	mov	x0, x23			/* madvise: not needed. The file has it still. */
	mov	x1, #PAGE
	mov	x2, #4			/* MADV_DONTNEED */
	call_kernel madvise
	mov	w19, #40
	cbnz	x0, failed
	ldrb	w0, [x23]
	cmp	w0, #'b'
	b.ne	failed
	mov	x0, x22
	call_kernel close
	mov	x0, #0			/* mmap, memory of its own */
	mov	x1, #PAGE
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #43
	cmp	x0, #0
	b.mi	failed
	mov	x23, x0
	mov	w0, #'c'
	strb	w0, [x23]
	mov	x0, x23			/* madvise: not needed. Nobody has it any more. */
	mov	x1, #PAGE
	mov	x2, #4			/* MADV_DONTNEED */
	call_kernel madvise
	cbnz	x0, failed
	ldrb	w0, [x23]
	cbnz	w0, failed

	/* 26. */
	mov	x0, #AT_FDCWD
	addr	x1, disk_path
	mov	x2, #A_DISK
	ldr	w3, =FIRST_DISK
	call_kernel mknodat
	mov	w19, #45
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, image_dir
	mov	x2, #0755
	call_kernel mkdirat
	cbnz	x0, failed
	addr	x0, disk_path
	addr	x1, image_dir
	addr	x2, image_type
	mov	x3, #MS_RDONLY
	addr	x4, image_options
	call_kernel mount
	cmn	x0, #ENXIO
	b.eq	5f
	mov	w19, #46
	cbnz	x0, failed
	/* The option goes when the disk cannot do it. */
	addr	x0, mounts_path
	bl	read_whole
	mov	w19, #47
	b.mi	failed
	addr	x1, image_options
	ldr	x2, =(image_options_end - image_options)
	bl	count
	cmp	x0, #1
	b.ne	failed
	mov	x0, #AT_FDCWD		/* open, to read */
	addr	x1, numbers_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #48
	cmp	x0, #0
	b.mi	failed
	mov	x22, x0
	mov	x1, #NUMBERS
	mov	x3, #MAP_PRIVATE
	bl	map_file
	b.mi	failed
	mov	x23, x0
	addr	x1, began
	bl	now
	/* A line of the file is its own number in seven digits: 512 lines are in a page. */
	mov	w19, #49
	mov	x4, #0
1:	add	x1, x23, x4, lsl #12
	mov	w0, #0
	mov	w2, #7
	mov	w5, #10
2:	ldrb	w3, [x1], #1
	sub	w3, w3, #'0'
	madd	w0, w0, w5, w3
	subs	w2, w2, #1
	b.ne	2b
	lsl	w3, w4, #9
	cmp	w0, w3
	b.ne	failed
	add	x4, x4, #1
	cmp	x4, #(NUMBERS / PAGE)
	b.ne	1b
	/* say_cost keeps x22 and x23. */
	mov	x3, #(NUMBERS / PAGE)
	addr	x1, disk_cost
	ldr	x2, =(disk_cost_end - disk_cost)
	addr	x7, disk_digits_end
	bl	say_cost
	ldr	x9, =IN_NUMBERS
	add	x9, x23, x9
	mov	w0, #'x'
	strb	w0, [x9]
	mov	x0, x22			/* pread64 */
	addr	x1, text
	mov	x2, #8
	ldr	x3, =IN_NUMBERS
	call_kernel pread64
	mov	w19, #50
	cmp	x0, #8
	b.ne	failed
	ldr_at	x0, number_there
	ldr_at	x1, text
	cmp	x0, x1
	b.ne	failed
	/* The file's word, with the mapping's own first byte. */
	mov	w1, #'x'
	bfi	x0, x1, #0, #8
	ldr	x9, =IN_NUMBERS
	ldr	x1, [x23, x9]
	cmp	x0, x1
	b.ne	failed
	/*
	 * Its copies of a page it writes at once, and of one it read before, are in its memory and not
	 * in the kernel's. They hold what the file has and what was written, in a child as well, and
	 * neither process sees the other's writes. The file's own pages, mapped at x23, stay.
	 */
	mov	w9, #26
	str_at	w9, check_now
	mov	x1, #NUMBERS
	mov	x3, #MAP_PRIVATE
	bl	map_file
	mov	w19, #1
	b.mi	check_failed
	mov	x25, x0
	bl	count_anon
	mov	w19, #2
	add	x10, x25, #PAGE
	ldrb	w9, [x10]
	cmp	w9, #'0'
	b.ne	check_failed
	mov	w9, #'x'
	strb	w9, [x10]
	strb	w9, [x25]
	mov	x12, #2
	bl	came_to_it
	mov	w19, #3
	b.ne	check_failed
	mov	w2, #'x'
	bl	copies_hold
	mov	w19, #4
	b.ne	check_failed
	addr	x19, copies_child
	bl	forked
	mov	w19, #5
	cmp	w0, #0x700
	b.ne	check_failed
	mov	w2, #'x'
	bl	copies_hold
	mov	w19, #6
	b.ne	check_failed
	mov	w2, #'z'
	strb	w2, [x25]
	add	x10, x25, #PAGE
	strb	w2, [x10]
	bl	copies_hold
	mov	w19, #7
	b.ne	check_failed
	mov	x0, x25
	mov	x1, #NUMBERS
	call_kernel munmap
	mov	w19, #8
	cbnz	x0, check_failed
	addr	x0, again
	str_at	x0, own_arguments+8
	addr	x1, began
	bl	now
	mov	w22, #PROCESSES
3:	addr	x19, from_disk
	bl	forked
	mov	w19, #55
	cmp	w0, #0x700
	b.ne	failed
	subs	w22, w22, #1
	b.ne	3b
	mov	x3, #PROCESSES
	addr	x1, ran_cost
	ldr	x2, =(ran_cost_end - ran_cost)
	addr	x7, ran_digits_end
	bl	say_cost
	/* It says itself what is not in its place. */
	addr	x19, places_from_disk
	bl	forked
	mov	w19, #55
	cmp	w0, #0x700
	b.ne	failed
	/* It says itself what took too long. */
	addr	x19, cost_from_disk
	bl	forked
	mov	w19, #55
	cmp	w0, #0x700
	b.ne	failed
	/* So does this one say what a thread that was stopped did not keep. */
	addr	x19, traced_from_disk
	bl	forked
	mov	w19, #119
	cmp	w0, #0x700
	b.ne	failed
5:
	/* 27. */
	mov	x0, #AF_INET
	mov	x1, #SOCK_STREAM
	mov	x2, #0
	call_kernel socket
	mov	w19, #57
	cmp	x0, #0
	b.mi	failed
	mov	x9, x0
	mov	x1, #SIOCSIFFLAGS
	addr	x2, loopback
	call_kernel ioctl
	mov	w19, #58
	cbnz	x0, failed
	mov	x0, x9
	call_kernel close
	mov	x24, #AF_INET
	addr	x25, at_four
	bl	connected
	mov	x24, #AF_INET6
	addr	x25, at_six
	bl	connected

	/* 28. */
	addr	x0, first_path
	bl	read_whole
	b.mi	1f
	mov	w19, #69
	ldr	x9, =(word_end - word)
	cmp	x25, x9
	b.ne	failed
	addr	x1, word
	ldr	x2, =(word_end - word)
	bl	count
	cmp	x0, #1
	b.ne	failed
	mov	x0, #1
	addr	x1, first_line
	ldr	x2, =(first_line_end - first_line)
	call_kernel write
1:

	/* 29. A page that began as zeros: it is in this process's own memory. */
	mov	x0, #0
	mov	x1, #PAGE
	mov	x2, #3			/* to read and to write */
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #75
	cmp	x0, #0
	b.mi	failed
	mov	x23, x0
	mov	w0, #1
	str	w0, [x23]
	addr	x0, family
	mov	x1, #0
	call_kernel pipe2
	cbnz	x0, failed
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, not_yet
	mov	w19, #75
	cmp	x0, #0
	b.mi	failed
	mov	x24, x0
	mov	w0, #2
	str	w0, [x23]
	ldr_at	w0, family+4		/* write: now the child may look */
	addr	x1, first_line
	mov	x2, #1
	call_kernel write
	bl	await
	mov	w19, #76
	cmp	w0, #(7 << 8)
	b.ne	failed
	ldr	w0, [x23]
	cmp	w0, #2
	b.ne	failed

	/* 30. */
	mov	x0, #AT_FDCWD
	addr	x1, spare_path
	mov	x2, #A_DISK
	ldr	w3, =SECOND_DISK
	call_kernel mknodat
	mov	w19, #78
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, spare_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmn	x0, #ENXIO
	b.eq	1f
	cmp	x0, #0
	b.mi	failed
	mov	x22, x0
	addr	x1, spare_word
	ldr	x2, =(spare_word_end - spare_word)
	mov	x3, #(PAGE + 100)
	call_kernel pwrite64
	mov	w19, #79
	ldr	x9, =(spare_word_end - spare_word)
	cmp	x0, x9
	b.ne	failed
	mov	x0, x22
	mov	x3, #(2 * PAGE + 100)
	call_kernel pwrite64
	ldr	x9, =(spare_word_end - spare_word)
	cmp	x0, x9
	b.ne	failed
	mov	x0, x22
	call_kernel fsync
	cbnz	x0, failed
	mov	x0, x22
	mov	x1, #BLKDISCARD
	addr	x2, spare_range
	call_kernel ioctl
	mov	w19, #90
	cbnz	x0, failed
	addr	x0, spare_file
	bl	read_whole
	mov	w19, #80
	b.mi	failed
	addr	x1, spare_word
	ldr	x2, =(spare_word_end - spare_word)
	bl	count
	cmp	x0, #1
	b.ne	failed
	mov	x0, #0
	mov	x1, #LARGE_LAST
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #79
	cmp	x0, #0
	b.mi	failed
	mov	x24, x0
	mov	x25, #LARGE_FIRST
5:	mov	x9, #0
6:	add	x10, x25, x9
	str	x10, [x24, x9]
	add	x9, x9, #8
	cmp	x9, x25
	b.lo	6b
	mov	x0, x22
	mov	x1, x24
	mov	x2, x25
	mov	x3, x25
	call_kernel pwrite64
	cmp	x0, x25
	b.ne	failed
	add	x25, x25, x25
	cmp	x25, #LARGE_LAST
	b.ls	5b
	mov	x0, x22
	call_kernel fsync
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, spare_file
	mov	x2, #0			/* to read */
	mov	x3, #0
	call_kernel openat
	mov	w19, #80
	cmp	x0, #0
	b.mi	failed
	mov	x26, x0
	mov	x25, #LARGE_FIRST
7:	mov	x0, x26
	mov	x1, x24
	mov	x2, x25
	mov	x3, x25
	call_kernel pread64
	cmp	x0, x25
	b.ne	failed
	mov	x9, #0
8:	add	x10, x25, x9
	ldr	x11, [x24, x9]
	cmp	x10, x11
	b.ne	failed
	add	x9, x9, #8
	cmp	x9, x25
	b.lo	8b
	add	x25, x25, x25
	cmp	x25, #LARGE_LAST
	b.ls	7b
	mov	x0, x26
	call_kernel close
	mov	x0, x24
	mov	x1, #LARGE_LAST
	call_kernel munmap
	mov	x0, #1
	addr	x1, large_line
	ldr	x2, =(large_line_end - large_line)
	call_kernel write
1:
	b	checks_31

/* The twenty-ninth check's child, which waits until its maker has written the page at x23. */
not_yet:
	ldr_at	w0, family		/* read */
	addr	x1, text
	mov	x2, #1
	call_kernel read
	mov	w19, #77
	ldr	w0, [x23]
	cmp	w0, #1
	b.ne	failed
	mov	x0, #7
	call_kernel exit
	udf	#0

/*
 * The twenty-fourth check's child, whose last call ends it. The filter allows getppid only
 * from the instruction after the svc at allowed_here, which is where the kernel says the call
 * was made: on ARM64 that is the address of the svc plus 4.
 */
filtered:
	addr	x0, allowed_here
	str_at	w0, c2_allowed_from
	addr	x0, c2_filter
	str_at	x0, c2_filter_at
	mov	x0, #38			/* prctl: no new privileges */
	mov	x1, #1
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel prctl
	mov	w19, #25
	cbnz	x0, failed
	mov	x0, #22			/* prctl: this filter */
	mov	x1, #2
	addr	x2, c2_filter_length
	call_kernel prctl
	cbnz	x0, failed
	call_kernel getpid		/* refused */
	mov	w19, #26
	cmn	x0, #REFUSED
	b.ne	failed
	mov	x8, #SYS_getppid	/* from where it is allowed */
	svc	#0
allowed_here:
	mov	w19, #27
	cmp	x0, #0
	b.le	failed
	call_kernel getppid		/* from elsewhere */
	mov	w19, #28
	cmn	x0, #REFUSED
	b.ne	failed
	call_kernel sysinfo		/* SIGSYS */
	mov	w19, #29
	b	failed

/* The twenty-fifth check's child shares the page at x23 with its maker. */
sharer:
	mov	w19, #44
	ldrb	w0, [x23]
	cmp	w0, #'a'
	b.ne	failed
	mov	w0, #'b'
	strb	w0, [x23]
	mov	w19, #7
	b	failed

	.data
/* The twenty-fifth check's event: to be read, and its data, 8 bytes into ARM64's struct. */
	.balign	8
c2_when_read:
	.long	1, 0
	.quad	0x64
/*
 * The twenty-fourth check's filter, in the kernel's instructions for them: what to do, how many
 * to pass over if it is so and if it is not, and a number. The calls are ARM64's.
 */
	.balign	8
c2_filter:
	.short	0x20; .byte 0, 0; .long 4			/* the calls' convention */
	.short	0x15; .byte 1, 0; .long AARCH64_CALLS
	.short	0x06; .byte 0, 0; .long SECCOMP_KILL
	.short	0x20; .byte 0, 0; .long 0			/* the call's number */
	.short	0x15; .byte 5, 0; .long SYS_getpid
	.short	0x15; .byte 5, 0; .long SYS_sysinfo
	.short	0x15; .byte 1, 0; .long SYS_getppid
	.short	0x06; .byte 0, 0; .long SECCOMP_ALLOW
	.short	0x20; .byte 0, 0; .long 8			/* where it was made */
	.short	0x15; .byte 2, 0
c2_allowed_from:
	.long	0
	.short	0x06; .byte 0, 0; .long SECCOMP_ERRNO + REFUSED
	.short	0x06; .byte 0, 0; .long SECCOMP_TRAP
	.short	0x06; .byte 0, 0; .long SECCOMP_ALLOW
c2_filter_end:
	.balign	8
c2_filter_length:
	.short	(c2_filter_end - c2_filter) / 8
	.balign	8
c2_filter_at:
	.quad	0
/* The thirty-third check: how many of its instructions have a probe. */
#define PROBES		28
/* BRK #5, the instruction the kernel puts where a program has a probe. */
#define D_UPROBE_BRK	0xd42000a0
#define D_MSG_NOSIGNAL	0x4000
#define D_MSG_WAITALL	0x100

	.text
	.balign	4
checks_31:
	/* 31. */
	addr	x9, packet_load
	addr	x10, packet_program
	str	x10, [x9, #8]
	addr	x10, packet_license
	str	x10, [x9, #16]
	mov	x0, #5			/* BPF_PROG_LOAD */
	mov	x1, x9
	mov	x2, #(packet_load_end - packet_load)
	call_kernel bpf
	mov	w19, #88
	cmp	x0, #0
	b.lt	failed
	addr	x9, packet_ask
	str	w0, [x9]
	addr	x10, packet_told
	str	x10, [x9, #8]
	mov	x0, #15			/* BPF_OBJ_GET_INFO_BY_FD */
	mov	x1, x9
	mov	x2, #16
	call_kernel bpf
	mov	w19, #89
	cbnz	x0, failed
	ldr_at	w9, packet_told+16	/* jited_prog_len */
	cbz	w9, failed

	/* 32. */
	mov	x0, #0			/* BPF_MAP_CREATE */
	addr	x1, large_map
	mov	x2, #(large_map_end - large_map)
	call_kernel bpf
	mov	w19, #94
	cmp	x0, #0
	b.lt	failed
	addr	x21, large_put
	str	w0, [x21]
	addr	x9, large_key
	str	x9, [x21, #8]
	addr	x9, stacks		/* any bytes there are do */
	str	x9, [x21, #16]
1:	mov	x0, #2			/* BPF_MAP_UPDATE_ELEM */
	mov	x1, x21
	mov	x2, #32
	call_kernel bpf
	cbnz	x0, failed
	addr	x9, large_key
	ldr	w10, [x9]
	add	w10, w10, #1
	str	w10, [x9]
	cmp	w10, #LARGE_ELEMENTS
	b.lo	1b

	/* 33. The kernel's programs for events and for probes are taken. */
	mov	x0, #BPF_EVENT
	bl	small_program
	mov	w19, #162
	cmp	x0, #0
	b.lt	failed
	mov	x0, #BPF_PROBE
	bl	small_program
	cmp	x0, #0
	b.lt	failed
	str_at	w0, says_no

	/* The number of the kind of event that a probe is. */
	mov	x0, #AT_FDCWD
	addr	x1, sysfs_dir
	mov	x2, #0700
	call_kernel mkdirat
	addr	x0, sysfs_name
	addr	x1, sysfs_dir
	mov	x2, x0
	mov	x3, #0
	mov	x4, #0
	call_kernel mount
	addr	x0, probe_kind_path
	bl	read_whole
	mov	w19, #163
	b.mi	failed
	addr	x9, text
	mov	w0, #0
	mov	w11, #10
1:	ldrb	w10, [x9]
	sub	w10, w10, #'0'
	cmp	w10, #9
	b.hi	2f
	madd	w0, w0, w11, w10
	add	x9, x9, #1
	b	1b
2:	cbz	w0, failed
	str_at	w0, probe_event

	addr	x9, probe_event
	addr	x10, own_path
	str	x10, [x9, #56]
	mov	w19, #164
	mov	x22, #0
	addr	x23, d_probed_places
	addr	x24, probe_files
1:	ldr	x0, [x23, x22, lsl #3]
	bl	probe_at
	cmp	x0, #0
	b.lt	failed
	str	w0, [x24, x22, lsl #2]
	add	x22, x22, #1
	cmp	x22, #PROBES
	b.lo	1b
	addr	x9, probe_event
	mov	x10, #1			/* the return of the function there */
	str	x10, [x9, #8]
	addr	x0, probed
	bl	probe_at
	cmp	x0, #0
	b.lt	failed
	str_at	w0, return_file
	addr	x9, probe_event
	str	xzr, [x9, #8]
	addr	x0, probed
	bl	probe_at
	cmp	x0, #0
	b.lt	failed
	str_at	w0, refused_file
	ldr_at	w0, refused_file
	ldr	w1, =SET_BPF
	ldr_at	w2, says_no
	call_kernel ioctl
	mov	w19, #165
	cbnz	x0, failed

	/* The function finds what it works with, and keeps the registers it does not write. */
	addr	x20, probe_text
	addr	x0, probe_copy
	mov	x22, #0
	bl	probed
	mov	w19, #166
	cmp	w22, #3
	b.ne	failed
	addr	x9, probe_word
	cmp	x10, x9
	b.ne	failed
	ldr	w11, [x9]
	ldr	w12, =(PROBE_VALUE + 1)
	cmp	w11, w12
	b.ne	failed
	fmov	w11, s1
	cmp	w11, w12
	b.ne	failed
	addr	x9, probe_text+5
	cmp	x14, x9
	b.ne	failed
	addr	x9, probe_copy+5
	cmp	x0, x9
	b.ne	failed
	ldrb_at	w9, probe_copy+4
	cmp	w9, #'e'
	b.ne	failed

	/* A fault of a probed instruction is the instruction's, at its own place. */
	addr	x9, action
	addr	x10, fault_handler
	str	x10, [x9]
	ldr	x10, =(SA_SIGINFO | SA_RESTORER | SA_ONSTACK)
	str	x10, [x9, #8]
	addr	x10, restorer
	str	x10, [x9, #16]
	mov	x0, #SIGSEGV
	bl	act
	addr	x9, probed_fault_after
	str_at	x9, fault_goes_on
	str_at	wzr, seen
	str_at	xzr, fault_told
	ldr	x22, =VALUE
	fmov	d0, x22
	fmov	d8, x22
	mov	x9, #NOWHERE
probed_fault:
	str	x22, [x9]
probed_fault_after:
	addr	x9, fault_told
	fmov	x10, d0
	fmov	x11, d8
	stp	x10, x11, [x9, #40]
	str	x22, [x9, #56]
	mov	w19, #167
	ldr_at	w9, seen
	cmp	w9, #SIGSEGV
	b.ne	probed_fault_failed
	bl	whole
	b.ne	probed_fault_failed
	addr	x9, probed_fault
	ldr_at	x10, fault_was_at
	cmp	x9, x10
	b.ne	probed_fault_failed

	mov	w19, #168
	mov	x22, #0
1:	ldr	w0, [x24, x22, lsl #2]
	bl	counted
	cmp	x0, #1
	b.ne	failed
	add	x22, x22, #1
	cmp	x22, #PROBES
	b.lo	1b
	ldr_at	w0, return_file
	bl	counted
	cmp	x0, #1
	b.ne	failed
	ldr_at	w0, refused_file
	bl	counted
	cbnz	x0, failed
	/* Without its probes the function is what it was. */
	mov	x22, #0
1:	ldr	w0, [x24, x22, lsl #2]
	call_kernel close
	add	x22, x22, #1
	cmp	x22, #(PROBES + 2)	/* the other two files follow */
	b.lo	1b
	mov	w19, #169
	addr	x20, probe_text
	addr	x0, probe_copy
	ldr	w9, =PROBE_VALUE
	str_at	w9, probe_word
	mov	x22, #0
	bl	probed
	cmp	w22, #3
	b.ne	failed
	addr	x9, probed
	ldr	w9, [x9]
	ldr	w10, =D_UPROBE_BRK
	cmp	w9, w10
	b.eq	failed

	/* The program on the disk, whose pages are the host's, where there is one. */
	addr	x9, probe_event
	addr	x10, image_program
	str	x10, [x9, #56]
	mov	x10, #2			/* those this one makes are counted too */
	str	x10, [x9, #40]
	addr	x0, _start
	bl	probe_at
	cmn	x0, #ENOENT
	b.eq	2f
	mov	w19, #170
	cmp	x0, #0
	b.lt	failed
	str_at	w0, return_file
	mov	x22, #2
1:	addr	x19, from_disk
	bl	forked
	mov	w19, #174
	cmp	w0, #0x700
	b.ne	failed
	subs	x22, x22, #1
	b.ne	1b
	ldr_at	w0, return_file
	bl	counted
	mov	w19, #175
	cmp	x0, #2
	b.ne	failed
	/*
	 * The probe goes with its file. A process that inherits one has the kernel read the name of the
	 * probed file again as it forks, at the address where this program has it: a later program of
	 * another file has something else there, and its fork fails with what that leads to.
	 */
	ldr_at	w0, return_file
	mov	x8, #57			/* close */
	svc	#0
	cbnz	x0, failed
2:
	/*
	 * 34. The kernel's clock may see which code ran only when it ticks, so the program's own code
	 * runs until OWN_LEAST of it was counted. In all its turns, about a third of a second, many
	 * ticks come, and all it asks meanwhile takes far less.
	 */
	mov	w19, #176
	mov	w23, #OWN_TIMES
	bl	own_time
	mov	x24, x0
1:	mov	w9, #OWN_TURNS
3:	subs	w9, w9, #1
	b.ne	3b
	bl	own_time
	sub	x0, x0, x24
	mov	w1, #OWN_LEAST
	cmp	x0, x1
	b.ge	4f
	subs	w23, w23, #1
	b.ne	1b
	mov	x20, x24
	add	x21, x24, x0
	DATA_STEP
	b	counts_failed
4:

	/*
	 * 35. The number of the device for the host's program is in /proc/misc, one to a line
	 * before its name. The program sends back what it is sent.
	 */
	addr	x0, misc_path
	bl	read_whole
	mov	w19, #177
	b.mi	failed
	addr	x9, text
	add	x25, x25, x9		/* where what was read ends */
	mov	w13, #10
1:	mov	w10, #0
2:	cmp	x9, x25
	b.hs	9f			/* the host gave no such program */
	ldrb	w11, [x9], #1
	cmp	w11, #'\n'
	b.eq	1b
	sub	w11, w11, #'0'
	cmp	w11, #9
	b.hi	3f
	madd	w10, w10, w13, w11
	b	2b
3:	ldr	w11, [x9]
	ldr	w12, =0x74736f68	/* "host" */
	cmp	w11, w12
	b.ne	2b
	ldr	w11, [x9, #4]
	ldr	w12, =0x6863652d	/* "-ech" */
	cmp	w11, w12
	b.ne	2b
	ldrb	w11, [x9, #8]
	cmp	w11, #'o'
	b.ne	2b
	and	w11, w10, #0xff		/* the minor number, in two parts */
	and	w10, w10, #~0xff
	lsl	w10, w10, #12
	add	w10, w10, w11
	add	w3, w10, #(10 << 8)
	mov	x0, #AT_FDCWD
	addr	x1, link_path
	mov	x2, #(0020000 | 0600)
	call_kernel mknodat
	cbnz	x0, failed
	mov	x0, #AT_FDCWD
	addr	x1, link_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmp	x0, #0
	b.lt	failed
	mov	w19, #178
	mov	w1, #HOSTED_LINK_CONNECT
	mov	x2, #0
	call_kernel ioctl
	cmp	x0, #0
	b.lt	failed
	mov	x22, x0

	/* Nothing came yet, and there is room to send: a look that does not wait. */
	mov	w19, #182
	addr	x0, link_wait
	str	w22, [x0]
	mov	x1, #1
	addr	x2, d_no_time
	mov	x3, #0
	mov	x4, #8
	call_kernel ppoll
	cmp	x0, #1
	b.ne	failed
	addr	x9, link_wait
	ldrh	w10, [x9, #6]
	cmp	w10, #4			/* POLLOUT */
	b.ne	failed

	/* As much as waits on its way at most, and half of that back. */
	addr	x9, text
	mov	w10, #0
	mov	w11, #(TEXT_SIZE / 8)
1:	str	w10, [x9, x10, lsl #2]
	add	w10, w10, #1
	cmp	w10, w11
	b.lo	1b
	mov	w19, #179
	mov	x0, x22
	addr	x1, text
	mov	x2, #(TEXT_SIZE / 2)
	mov	x3, #D_MSG_NOSIGNAL
	mov	x4, #0
	mov	x5, #0
	call_kernel sendto
	mov	x9, #(TEXT_SIZE / 2)
	cmp	x0, x9
	b.ne	failed
	mov	w19, #180
	mov	x0, x22
	addr	x1, text+TEXT_SIZE/2
	mov	x2, #(TEXT_SIZE / 2)
	mov	x3, #D_MSG_WAITALL
	mov	x4, #0
	mov	x5, #0
	call_kernel recvfrom
	mov	x9, #(TEXT_SIZE / 2)
	cmp	x0, x9
	b.ne	failed
	mov	w19, #181
	addr	x9, text
	add	x12, x9, #(TEXT_SIZE / 2)
	mov	w10, #0
	mov	w11, #(TEXT_SIZE / 8)
1:	ldr	w13, [x12, x10, lsl #2]
	cmp	w13, w10
	b.ne	failed
	add	w10, w10, #1
	cmp	w10, w11
	b.lo	1b

	/* A word there and back, again and again. */
	addr	x1, began
	bl	now
	mov	x23, #1000
1:	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel write
	mov	w19, #179
	cmp	x0, #8
	b.ne	failed
	mov	x0, x22
	call_kernel read
	mov	w19, #180
	cmp	x0, #8
	b.ne	failed
	subs	x23, x23, #1
	b.ne	1b
	addr	x1, link_cost
	mov	x2, #(link_cost_end - link_cost)
	addr	x7, link_digits_end
	mov	x3, #1000
	bl	say_cost

	/* This side is done: nothing is read any more, and nothing can be sent. */
	mov	x0, x22
	mov	x1, #2
	call_kernel shutdown
	mov	w19, #183
	cbnz	x0, failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel read
	cbnz	x0, failed
	mov	x0, x22
	mov	x3, #D_MSG_NOSIGNAL
	mov	x4, #0
	mov	x5, #0
	call_kernel sendto
	cmn	x0, #EPIPE
	b.ne	failed
	mov	x0, x22
	call_kernel close
	cbnz	x0, failed

9:
	/* 36. In a child, so that what it has mapped goes with it. */
	addr	x19, bringer
	bl	forked
	lsr	w19, w0, #8		/* the status it ended with names the check */
	cmp	w0, #0x700
	b.eq	1f
	cbnz	w19, failed
	mov	w19, #95
	b	failed
1:
	b	checks_37

/*
 * The function of the thirty-third check, each instruction with a probe: those the kernel runs
 * out of line itself (loads, stores, pairs, arithmetic, a comparison, a vector load), and those
 * it simulates because they count from where they are or go elsewhere (adr, adrp, a load of a
 * literal, b, bl, blr, b.cond, cbz, tbnz, ret). x20 has where it copies from and x0 where to.
 * It counts what it did in x22. It leaves the address of probe_word in x10, the word in v1, and
 * x14 and x0 past the five bytes it copied.
 */
probed:	stp	x29, x30, [sp, #-16]!
at_1:	adr	x10, probe_word
at_2:	ldr	w11, probe_word
at_3:	movz	w12, #0x7c8d
at_4:	movk	w12, #0x5a6b, lsl #16
at_5:	cmp	w11, w12
at_6:	b.ne	not_probed
at_7:	cbz	w11, not_probed
at_8:	tbnz	w11, #0, at_9
	udf	#0
at_9:	bl	probed_inner
at_10:	adrp	x9, probed_to
at_11:	ldr	x9, [x9, :lo12:probed_to]
at_12:	blr	x9
at_13:	ldr	w13, [x10]
at_14:	add	w13, w13, #1
at_15:	str	w13, [x10]
at_16:	ldr	q1, [x10]
at_17:	str	x20, [sp, #-16]!
at_18:	ldr	x14, [sp], #16
at_19:	ldr	w9, [x14], #4
at_20:	str	w9, [x0], #4
at_21:	ldrb	w9, [x14], #1
at_22:	strb	w9, [x0], #1
at_23:	b	at_24
	udf	#0
at_24:	add	w22, w22, #1
at_25:	ldp	x29, x30, [sp], #16
at_26:	ret
not_probed:
	udf	#0
/* Called in two ways: it finds its way back where each call leaves it, in x30. */
probed_inner:
	adr	x9, at_10
	cmp	x30, x9
	b.eq	1f
	adr	x9, at_13
	cmp	x30, x9
	b.ne	not_probed
1:	add	w22, w22, #1
	ret

/* Has the kernel take a program of BPF's of kind x0 that does nothing and says no. */
small_program:
	addr	x1, small_load
	str	w0, [x1]
	addr	x9, packet_program_end-16
	str	x9, [x1, #8]
	addr	x9, packet_license
	str	x9, [x1, #16]
	mov	x0, #5			/* BPF_PROG_LOAD */
	mov	x2, #(small_load_end - small_load)
	call_kernel bpf
	ret

/*
 * Opens a count of how often this program comes to its instruction at x0, in the file that the
 * event names. Where the instruction is in the file, the file's own table says.
 */
probe_at:
	stp	x29, x30, [sp, #-16]!
	bl	in_file
	tbnz	x0, #63, 1f
	addr	x9, probe_event
	str	x0, [x9, #64]
	mov	x0, x9
	mov	x1, #0			/* this thread, on any processor */
	mov	x2, #-1
	mov	x3, #-1
	mov	x4, #0
	call_kernel perf_event_open
1:	ldp	x29, x30, [sp], #16
	ret

/*
 * The process of the thirty-sixth check. x22 is its userfaultfd, x23 the memory it registered,
 * x24 /proc/self/pagemap and x25 a file that is memory.
 */
bringer:
	ldr	x0, =USER_MODE_ONLY
	call_kernel userfaultfd
	mov	w19, #96
	cmp	x0, #0
	b.lt	failed
	mov	x22, x0
	mov	x0, #0xaa
	ldr	w1, =UFFDIO_API
	mov	x2, #UFFD_FEATURES
	mov	x3, #0
	bl	ask_uffd
	mov	w19, #97
	b.ne	failed
	mov	x0, #0
	mov	x1, #(6 * PAGE)
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #98
	cmp	x0, #0
	b.lt	failed
	mov	x23, x0
	ldr	w1, =UFFDIO_REGISTER
	mov	x2, #(6 * PAGE)
	mov	x3, #(MODE_MISSING | MODE_WP)
	bl	ask_uffd
	mov	w19, #99
	b.ne	failed
	/* The kernel has nothing to write to there, and does not wait until it has. */
	add	x0, x23, #PAGE
	call_kernel uname
	mov	w19, #100
	cmn	x0, #EFAULT
	b.ne	failed
	/* The program's own code waits. The timer's handler brings the page meanwhile. */
	ldr	w9, =BROUGHT
	str_at	w9, text
	addr	x9, action
	addr	x10, bring_handler
	str	x10, [x9]
	ldr	x10, =(SA_SIGINFO | SA_RESTORER)
	str	x10, [x9, #8]
	addr	x10, restorer
	str	x10, [x9, #16]
	mov	x0, #SIGALRM
	bl	act
	mov	w19, #110
	cbnz	x0, failed
	str_at	wzr, seen
	bl	timer
	cbnz	x0, failed
	mov	w19, #118
	ldr	w9, [x23]
	ldr	w10, =BROUGHT
	cmp	w9, w10
	b.ne	failed
	mov	w19, #119
	ldr_at	w9, seen
	cmp	w9, #SIGALRM
	b.ne	failed
	/* A page that is brought is in the program's memory: the last one, which nobody waits for. */
	mov	w9, #36
	str_at	w9, check_now
	bl	count_anon
	add	x0, x23, #(4 * PAGE)
	ldr	w1, =UFFDIO_COPY
	addr	x2, text
	mov	x3, #PAGE
	bl	ask_uffd
	mov	w19, #1
	b.ne	check_failed
	mov	x12, #1
	bl	came_to_it
	mov	w19, #2
	b.ne	check_failed
	mov	w19, #3
	add	x10, x23, #(4 * PAGE)
	ldr	w9, [x10]
	ldr	w10, =BROUGHT
	cmp	w9, w10
	b.ne	check_failed
	/* So is a copy of a whole page of the program's own, which the kernel never has. */
	add	x10, x23, #(5 * PAGE)
	str	w9, [x10, #-4]
	bl	count_anon
	add	x0, x23, #(5 * PAGE)
	ldr	w1, =UFFDIO_COPY
	add	x2, x23, #(4 * PAGE)
	mov	x3, #PAGE
	bl	ask_uffd
	mov	w19, #4
	b.ne	check_failed
	mov	x12, #1
	bl	came_to_it
	mov	w19, #5
	b.ne	check_failed
	mov	w19, #6
	add	x10, x23, #(5 * PAGE)
	ldr	w9, [x10]
	ldr	w11, =BROUGHT
	cmp	w9, w11
	b.ne	check_failed
	add	x10, x23, #(6 * PAGE)
	ldr	w9, [x10, #-4]
	cmp	w9, w11
	b.ne	check_failed

	/* The three between are brought as zeros. Two are written before anybody asks. */
	add	x0, x23, #PAGE
	ldr	w1, =UFFDIO_ZEROPAGE
	mov	x2, #(3 * PAGE)
	mov	x3, #0
	bl	ask_uffd
	mov	w19, #120
	b.ne	failed
	mov	w9, #1
	add	x10, x23, #(2 * PAGE)
	str	w9, [x10]
	add	x10, x23, #(3 * PAGE)
	str	w9, [x10]
	mov	x0, x23
	ldr	w1, =UFFDIO_WRITEPROTECT
	mov	x2, #(4 * PAGE)
	mov	x3, #1			/* to hear of the next write */
	bl	ask_uffd
	mov	w19, #127
	b.ne	failed
	mov	x0, #AT_FDCWD
	addr	x1, pagemap_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #128
	cmp	x0, #0
	b.lt	failed
	mov	x24, x0
	/* Written by its own code. */
	mov	w9, #2
	add	x10, x23, #(2 * PAGE)
	str	w9, [x10]
	bl	written
	mov	w19, #129
	cmp	x0, #1
	b.ne	failed
	addr	x9, regions
	ldr	x11, [x9]
	add	x10, x23, #(2 * PAGE)
	cmp	x11, x10
	b.ne	failed
	ldr	x11, [x9, #8]
	add	x10, x10, #PAGE
	cmp	x11, x10
	b.ne	failed
	/* It is told once. */
	bl	written
	mov	w19, #130
	cbnz	x0, failed
	/* Written by the kernel, which then waits for nobody. */
	add	x0, x23, #PAGE
	call_kernel uname
	mov	w19, #137
	cbnz	x0, failed
	/* The processor's name, the fifth of its texts of 65 bytes, is "aarch64". */
	add	x9, x23, #PAGE
	add	x9, x9, #(4 * 65)
	ldr	x9, [x9]
	ldr	x10, =0x0034366863726161
	cmp	x9, x10
	b.ne	failed
	bl	written
	cmp	x0, #1
	b.ne	failed
	ldr_at	x11, regions
	add	x10, x23, #PAGE
	cmp	x11, x10
	b.ne	failed

	/*
	 * Shared memory: the file is x25. Its first and its third page are not there, and its second
	 * is. Where the pages were stays on the stack.
	 */
	str	x23, [sp, #-16]!
	addr	x0, pagemap_name	/* any name */
	mov	x1, #0
	call_kernel memfd_create
	mov	w19, #138
	cmp	x0, #0
	b.lt	failed
	mov	x25, x0
	mov	x1, #(3 * PAGE)
	call_kernel ftruncate
	cbnz	x0, failed
	mov	x0, x25
	addr	x1, text
	mov	x2, #4
	mov	x3, #PAGE
	call_kernel pwrite64
	cmp	x0, #4
	b.ne	failed
	mov	x0, #0
	mov	x1, #(3 * PAGE)
	mov	x2, #READ_WRITE
	mov	x3, #MAP_SHARED
	mov	x4, x25
	mov	x5, #0
	call_kernel mmap
	cmp	x0, #0
	b.lt	failed
	mov	x23, x0
	ldr	w1, =UFFDIO_REGISTER
	mov	x2, #(3 * PAGE)
	mov	x3, #(MODE_MISSING | MODE_MINOR)
	bl	ask_uffd
	b.ne	failed
	/* What the program writes to the page of zeros is what is read from the file. */
	mov	x0, x23
	ldr	w1, =UFFDIO_ZEROPAGE
	mov	x2, #PAGE
	mov	x3, #0
	bl	ask_uffd
	mov	w19, #139
	b.ne	failed
	ldr	w9, [x23]
	cbnz	w9, failed
	ldr	w9, =BROUGHT
	str	w9, [x23, #8]
	mov	x0, x25
	addr	x1, text+64
	mov	x2, #16
	mov	x3, #0
	call_kernel pread64
	cmp	x0, #16
	b.ne	failed
	ldr_at	w9, text+72
	ldr	w10, =BROUGHT
	cmp	w9, w10
	b.ne	failed
	add	x0, x23, #PAGE
	ldr	w1, =UFFDIO_CONTINUE
	mov	x2, #PAGE
	mov	x3, #0
	bl	ask_uffd
	mov	w19, #140
	b.ne	failed
	add	x9, x23, #PAGE
	ldr	w9, [x9]
	ldr	w10, =BROUGHT
	cmp	w9, w10
	b.ne	failed
	/* A page of the program's own that is copied to shared memory is read from the file. */
	add	x0, x23, #(2 * PAGE)
	ldr	w1, =UFFDIO_COPY
	ldr	x2, [sp]
	add	x2, x2, #(4 * PAGE)
	mov	x3, #PAGE
	bl	ask_uffd
	b.ne	failed
	str_at	wzr, text+64
	mov	x0, x25
	addr	x1, text+64
	mov	x2, #4
	ldr	x3, =(3 * PAGE - 4)
	call_kernel pread64
	cmp	x0, #4
	b.ne	failed
	ldr_at	w9, text+64
	ldr	w10, =BROUGHT
	cmp	w9, w10
	b.ne	failed
	mov	w19, #7
	b	failed

/*
 * The handler that brings the page the code waits for. It returns through ask_uffd's ret, to
 * the restorer in x30; the frame gives back every register it spends.
 */
bring_handler:
	str_at	w0, seen
	mov	x0, x23
	ldr	w1, =UFFDIO_COPY
	addr	x2, text
	mov	x3, #PAGE
	/* Falls through. */
/*
 * Asks userfaultfd x22 for x1, with x0, x2, x3 and two zeros. Flags from "cmp x0, #0", which
 * is zero when it was done.
 */
ask_uffd:
	addr	x9, asked
	stp	x0, x2, [x9]
	stp	x3, xzr, [x9, #16]
	str	xzr, [x9, #32]
	mov	x0, x22
	mov	x2, x9
	call_kernel ioctl
	cmp	x0, #0
	ret

/*
 * How many parts of the four pages at x23 were written since this was last asked, to x0, and
 * the parts to regions. The kernel is to say so of the next write as well.
 */
written:
	addr	x9, scan
	str	x23, [x9, #16]
	add	x10, x23, #(4 * PAGE)
	str	x10, [x9, #24]
	addr	x10, regions
	str	x10, [x9, #40]
	mov	x0, x24
	ldr	w1, =PAGEMAP_SCAN
	mov	x2, x9
	call_kernel ioctl
	ret

	.section .rodata
	.balign	8
/* Every instruction of the thirty-third check's function that has a probe, and the fault. */
d_probed_places:
	.quad	probed, at_1, at_2, at_3, at_4, at_5, at_6, at_7, at_8, at_9, at_10, at_11
	.quad	at_12, at_13, at_14, at_15, at_16, at_17, at_18, at_19, at_20, at_21, at_22
	.quad	at_23, at_24, at_25, at_26, probed_fault
/* A wait of no time, for a look at a file that does not wait. */
d_no_time:
	.quad	0, 0
/*
 * The thirty-seventh check: connections that leave the computer.
 * The step a failure names is kept in w21 (init.S keeps it in r15b), because read_whole leaves
 * its count in x25 and the step must not change it. poll is ppoll here, with a timespec.
 * A length that is the difference of two labels is loaded from the literal pool, as the labels
 * are defined further on in the file.
 */
	.text
	.balign	4
checks_37:
	/* 37. In a child as well: it is that one's host process that reaches the network. */
	addr	x19, outsider
	bl	forked
	mov	w19, #70
	cmp	w0, #0x700
	b.ne	failed
	b	checks_38

/* Writes the line at the label to the console. */
.macro	e_say line
	mov	x0, #1
	addr	x1, \line
	ldr	x2, =(\line\()_end - \line)
	call_kernel write
.endm
/* Closes the file in the register. */
.macro	e_close reg
	mov	x0, \reg
	call_kernel close
.endm
/* Sets the word at address_length. */
.macro	e_length value
	mov	w9, #\value
	str_at	w9, address_length
.endm
/* Has the kernel say the address of socket \reg to `address`. */
.macro	e_own_name reg
	mov	x0, \reg
	addr	x1, address
	addr	x2, address_length
	call_kernel getsockname
.endm
/* A socket of the kind \family, \type, to x22; to not_outside when there is none. */
.macro	e_socket family, type, protocol=0
	mov	x0, #\family
	mov	x1, #\type
	mov	x2, #\protocol
	call_kernel socket
.endm

/*
 * The process of the thirty-seventh check. x22 is its socket and w21 the step it is at, which
 * it says when that one fails.
 */
outsider:
	addr	x0, peer_path
	bl	read_whole
	b.mi	echo_elsewhere			/* the host gave no such address */
	cmp	x25, #48
	mov	w21, #'a'
	b.ne	not_outside
	addr	x1, text
	addr	x7, peer
	mov	x2, #48
	bl	copy

	/* Connected, with the other side's address and one of this side. */
	mov	w21, #'b'
	e_socket AF_INET, SOCK_STREAM
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	addr	x1, peer
	mov	x2, #16
	call_kernel connect
	cbnz	x0, not_outside
	mov	w21, #'c'
	e_length 32
	mov	x0, x22
	addr	x1, address
	addr	x2, address_length
	call_kernel getpeername
	cbnz	x0, not_outside
	ldr_at	x0, address
	ldr_at	x9, peer
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'d'
	e_own_name x22
	cbnz	x0, not_outside
	addr	x9, address
	ldrh	w0, [x9, #2]
	cbz	w0, not_outside
	ldr	w0, [x9, #4]
	cbz	w0, not_outside
	mov	w21, #'e'
	mov	x0, x22
	addr	x1, peer
	mov	x2, #16
	call_kernel connect
	cmn	x0, #EISCONN
	b.ne	not_outside

	/* Much at once, and all of it back. */
	addr	x9, text
	mov	w0, #0
1:	str	w0, [x9, x0, lsl #2]
	add	w0, w0, #1
	cmp	w0, #(TEXT_SIZE / 8)
	b.lo	1b
	mov	w21, #'f'
	mov	x0, x22
	addr	x1, text
	mov	x2, #(TEXT_SIZE / 2)
	mov	x3, #0
	mov	x4, #0
	mov	x5, #0
	call_kernel sendto
	cmp	x0, #(TEXT_SIZE / 2)
	b.ne	not_outside
	mov	w21, #'g'
	mov	x0, x22
	addr	x1, text+TEXT_SIZE/2
	mov	x2, #(TEXT_SIZE / 2)
	mov	x3, #0x100			/* MSG_WAITALL */
	mov	x4, #0
	mov	x5, #0
	call_kernel recvfrom
	cmp	x0, #(TEXT_SIZE / 2)
	b.ne	not_outside
	addr	x10, text+TEXT_SIZE/2
	mov	w0, #0
1:	ldr	w11, [x10, x0, lsl #2]
	cmp	w11, w0
	b.ne	not_outside
	add	w0, w0, #1
	cmp	w0, #(TEXT_SIZE / 8)
	b.lo	1b

	/* A word there and back, again and again, each sent at once. */
	mov	w21, #'h'
	mov	x0, x22
	mov	x1, #6				/* IPPROTO_TCP */
	mov	x2, #1				/* TCP_NODELAY */
	addr	x3, probe_one
	mov	x4, #4
	call_kernel setsockopt
	cbnz	x0, not_outside
	addr	x1, began
	bl	now
	mov	w23, #1000
1:	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel write
	cmp	x0, #8
	b.ne	not_outside
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel read
	cmp	x0, #8
	b.ne	not_outside
	subs	w23, w23, #1
	b.ne	1b
	addr	x1, outside_cost
	ldr	x2, =(outside_cost_end - outside_cost)
	addr	x7, outside_digits_end
	mov	x3, #1000
	bl	say_cost

	/* This side sends no more, and what the other side sends still comes, to its end. */
	mov	w21, #'i'
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	mov	x3, #0
	mov	x4, #0
	mov	x5, #0
	call_kernel sendto
	cmp	x0, #8
	b.ne	not_outside
	mov	x0, x22
	mov	x1, #1				/* SHUT_WR */
	call_kernel shutdown
	cbnz	x0, not_outside
	mov	x0, x22
	addr	x1, text
	mov	x2, #16
	mov	x3, #0x100			/* MSG_WAITALL */
	mov	x4, #0
	mov	x5, #0
	call_kernel recvfrom
	cmp	x0, #8
	b.ne	not_outside
	mov	w21, #'j'
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	mov	x3, #0x4000			/* MSG_NOSIGNAL */
	mov	x4, #0
	mov	x5, #0
	call_kernel sendto
	cmn	x0, #EPIPE
	b.ne	not_outside
	e_close	x22
	cbnz	x0, not_outside

	/* A socket for both kinds of addresses, which does not wait for the connection. */
	mov	w21, #'k'
	addr	x9, mapped
	addr	x10, peer
	mov	w0, #AF_INET6
	strh	w0, [x9]
	ldrh	w0, [x10, #2]
	strh	w0, [x9, #2]
	mov	w0, #0xffff
	strh	w0, [x9, #18]
	ldr	w0, [x10, #4]
	str	w0, [x9, #20]
	e_socket AF_INET6, (SOCK_STREAM|O_NONBLOCK)
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	addr	x1, mapped
	mov	x2, #28
	call_kernel connect
	cbz	x0, 1f				/* the other side may have answered already */
	cmn	x0, #EINPROGRESS
	b.ne	not_outside
1:	mov	w21, #'l'
	mov	w0, #4				/* POLLOUT */
	addr	x2, e_ten_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	addr	x9, link_wait
	ldrh	w10, [x9, #6]
	cmp	w10, #4
	b.ne	not_outside
	mov	w21, #'m'
	e_length 4
	mov	x0, x22
	mov	x1, #1				/* SOL_SOCKET */
	mov	x2, #SO_ERROR
	addr	x3, address
	addr	x4, address_length
	call_kernel getsockopt
	cbnz	x0, not_outside
	ldr_at	w10, address
	cbnz	w10, not_outside
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	mov	x3, #0
	mov	x4, #0
	mov	x5, #0
	call_kernel recvfrom
	cmn	x0, #EAGAIN
	b.ne	not_outside
	mov	w21, #'n'
	e_length 32
	mov	x0, x22
	addr	x1, address
	addr	x2, address_length
	call_kernel getpeername
	cbnz	x0, not_outside
	addr	x9, address
	ldr	x0, [x9, #16]
	addr	x10, mapped
	ldr	x11, [x10, #16]
	cmp	x0, x11
	b.ne	not_outside
	e_close	x22
	cbnz	x0, not_outside

	/* Nobody is at the second address, and the socket is as good as new after that. */
	mov	w21, #'o'
	e_socket AF_INET, SOCK_STREAM
	mov	x22, x0
	addr	x1, peer+16
	mov	x2, #16
	call_kernel connect
	cmn	x0, #ECONNREFUSED
	b.ne	not_outside
	mov	w21, #'p'
	mov	x0, x22
	addr	x1, peer
	mov	x2, #16
	call_kernel connect
	cbnz	x0, not_outside
	e_close	x22
	cbnz	x0, not_outside

	/* A datagram there and back: whose it is, and then one of this socket's own in the guest. */
	mov	w21, #'r'
	bl	for_datagrams
	addr	x4, peer
	bl	send_word
	b.ne	not_outside
	mov	w21, #'s'
	bl	take_word
	b.ne	not_outside
	ldr_at	x0, address
	ldr_at	x9, peer
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'t'
	e_own_name x22
	cbnz	x0, not_outside
	addr	x9, address
	ldrh	w0, [x9, #2]
	cbz	w0, not_outside
	ldr	w0, =0x0100007f			/* 127.0.0.1 */
	str	w0, [x9, #4]
	addr	x4, address
	bl	send_word
	b.ne	not_outside
	bl	take_word
	b.ne	not_outside
	addr	x9, address
	ldr	w0, [x9, #4]
	ldr	w10, =0x0100007f
	cmp	w0, w10
	b.ne	not_outside

	/* Connected, so that neither says whom it is for. */
	mov	w21, #'u'
	addr	x1, peer
	bl	connect_datagrams
	b.ne	not_outside
	e_length 32
	e_own_name x22
	cbnz	x0, not_outside
	ldr_at	w0, address+4
	cbz	w0, not_outside
	mov	w21, #'v'
	addr	x1, began
	bl	now
	mov	w23, #1000
1:	mov	x4, #0
	bl	send_word
	b.ne	not_outside
	bl	take_word
	b.ne	not_outside
	subs	w23, w23, #1
	b.ne	1b
	addr	x1, datagram_cost
	ldr	x2, =(datagram_cost_end - datagram_cost)
	addr	x7, datagram_digits_end
	mov	x3, #1000
	bl	say_cost

	/* Nobody is at the second address, which the next call hears. */
	mov	w21, #'w'
	addr	x1, peer+16
	bl	connect_datagrams
	b.ne	not_outside
	mov	x4, #0
	bl	send_word
	b.ne	not_outside
	bl	take_word
	cmn	x0, #ECONNREFUSED
	b.ne	not_outside
	e_close	x22
	cbnz	x0, not_outside

	/*
	 * It listens at a port the kernel chooses, for everybody, and takes datagrams at another that
	 * it has sent none from. x22 is that socket, w20 its port, x23 that of who came and x24 that
	 * by which it asks to be called. The one for datagrams is in called_at, with its port.
	 */
	mov	w21, #'A'
	e_socket AF_INET, SOCK_STREAM
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	addr	x9, address
	stp	xzr, xzr, [x9]
	mov	w10, #AF_INET
	strh	w10, [x9]
	mov	x1, x9
	mov	x2, #16
	call_kernel bind
	cbnz	x0, not_outside
	mov	x0, x22
	mov	x1, #8
	call_kernel listen
	cbnz	x0, not_outside
	mov	w21, #'B'
	e_length 16
	e_own_name x22
	cbnz	x0, not_outside
	addr	x9, address
	ldrh	w20, [x9, #2]
	cbz	w20, not_outside
	mov	w21, #'C'
	mov	w0, #1				/* POLLIN */
	addr	x2, e_no_time
	bl	e_poll
	cbnz	x0, not_outside

	mov	w21, #'M'
	e_socket AF_INET, SOCK_DGRAM
	cmp	x0, #0
	b.mi	not_outside
	str_at	w0, called_at
	addr	x9, address
	str	xzr, [x9]
	mov	w10, #AF_INET
	strh	w10, [x9]
	mov	x1, x9
	mov	x2, #16
	call_kernel bind
	cbnz	x0, not_outside
	e_length 16
	ldr_at	w0, called_at
	addr	x1, address
	addr	x2, address_length
	call_kernel getsockname
	cbnz	x0, not_outside
	addr	x9, address
	ldrh	w0, [x9, #2]
	cbz	w0, not_outside
	addr	x9, called_at
	strh	w0, [x9, #4]

	/* The program of the host that calls back is asked twice, and the second one is waited for. */
	mov	w19, #2
2:	mov	w21, #'D'
	e_socket AF_INET, SOCK_STREAM
	cmp	x0, #0
	b.mi	not_outside
	mov	x24, x0
	addr	x1, peer+32
	mov	x2, #16
	call_kernel connect
	cbnz	x0, not_outside
	addr	x9, text
	strh	w20, [x9]
	addr	x10, called_at
	ldrh	w0, [x10, #4]
	strh	w0, [x9, #2]
	mov	x0, x24
	mov	x1, x9
	mov	x2, #4
	call_kernel write
	cmp	x0, #4
	b.ne	not_outside
	mov	w21, #'N'
	str_at	xzr, text
	e_length 16
	ldr_at	w0, called_at
	addr	x1, text
	mov	x2, #16
	mov	x3, #0
	addr	x4, address
	addr	x5, address_length
	call_kernel recvfrom
	cmp	x0, #8
	b.ne	not_outside
	ldr_at	x0, called
	ldr_at	x9, text
	cmp	x0, x9
	b.ne	not_outside
	ldr_at	w0, address+4
	ldr_at	w9, peer+4
	cmp	w0, w9
	b.ne	not_outside
	mov	w21, #'E'
	cmp	w19, #1
	b.eq	1f
	mov	w0, #1				/* POLLIN */
	addr	x2, e_ten_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	addr	x9, link_wait
	ldrh	w10, [x9, #6]
	cmp	w10, #1
	b.ne	not_outside
1:	mov	w21, #'F'
	e_length 16
	mov	x0, x22
	addr	x1, address
	addr	x2, address_length
	call_kernel accept
	cmp	x0, #0
	b.mi	not_outside
	mov	x23, x0
	ldr_at	w0, address+4
	ldr_at	w9, peer+4
	cmp	w0, w9
	b.ne	not_outside
	mov	w21, #'G'
	e_length 16
	e_own_name x23
	cbnz	x0, not_outside
	addr	x9, address
	ldrh	w0, [x9, #2]
	cmp	w0, w20
	b.ne	not_outside
	mov	w21, #'H'
	mov	x0, x23
	addr	x1, text
	mov	x2, #8
	mov	x3, #256			/* MSG_WAITALL */
	mov	x4, #0
	mov	x5, #0
	call_kernel recvfrom
	cmp	x0, #8
	b.ne	not_outside
	ldr_at	x0, called
	ldr_at	x9, text
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'I'
	mov	x0, x23
	addr	x1, text
	mov	x2, #8
	call_kernel write
	cmp	x0, #8
	b.ne	not_outside
	mov	x0, x23
	addr	x1, text+8
	mov	x2, #8
	mov	x3, #256			/* MSG_WAITALL */
	mov	x4, #0
	mov	x5, #0
	call_kernel recvfrom
	cmp	x0, #8
	b.ne	not_outside
	ldr_at	x0, called
	ldr_at	x9, text+8
	cmp	x0, x9
	b.ne	not_outside
	e_close	x23
	e_close	x24
	subs	w19, w19, #1
	b.ne	2b

	/* One of its own comes to the same socket, and nobody else is there then. */
	mov	w21, #'J'
	e_socket AF_INET, SOCK_STREAM
	cmp	x0, #0
	b.mi	not_outside
	mov	x24, x0
	addr	x9, address
	str	xzr, [x9]
	mov	w10, #AF_INET
	strh	w10, [x9]
	strh	w20, [x9, #2]
	ldr	w10, =0x0100007f
	str	w10, [x9, #4]
	mov	x1, x9
	mov	x2, #16
	call_kernel connect
	cbnz	x0, not_outside
	mov	w21, #'K'
	e_length 16
	mov	x0, x22
	addr	x1, address
	addr	x2, address_length
	call_kernel accept
	cmp	x0, #0
	b.mi	not_outside
	mov	x23, x0
	ldr_at	w9, address+4
	ldr	w10, =0x0100007f
	cmp	w9, w10
	b.ne	not_outside
	e_close	x23
	e_close	x24
	mov	w21, #'L'
	mov	x0, x22
	mov	x1, #4				/* F_SETFL */
	mov	x2, #O_NONBLOCK
	call_kernel fcntl
	cbnz	x0, not_outside
	mov	x0, x22
	mov	x1, #0
	mov	x2, #0
	call_kernel accept
	cmn	x0, #EAGAIN
	b.ne	not_outside
	e_close	x22
	cbnz	x0, not_outside
	e_say	called_line

	/* One more connection, which is then ended by who is told of it. */
	mov	w21, #'w'
	e_socket AF_INET, SOCK_STREAM
	mov	x22, x0
	addr	x1, peer
	bl	connect_datagrams
	b.ne	not_outside
	bl	ask_connections
	addr	x19, text
	addr	x9, peer
	ldrh	w9, [x9, #2]			/* the other side's port */
1:	mov	w21, #'x'
	ldrh	w0, [x19, #4]
	cmp	w0, #SOCK_DIAG_BY_FAMILY
	b.ne	not_outside
	ldrb	w0, [x19, #17]
	cmp	w0, #1				/* established */
	b.ne	not_outside
	ldrh	w0, [x19, #22]
	cmp	w0, w9
	b.eq	2f
	ldr	w0, [x19]
	add	x19, x19, x0
	subs	x24, x24, x0
	b.hi	1b
	b	not_outside
2:	add	x1, x19, #20
	addr	x7, connections+24
	mov	x2, #48
	bl	copy
	addr	x9, connections
	mov	w0, #SOCK_DESTROY
	strh	w0, [x9, #4]
	mov	w0, #5				/* with an answer */
	strh	w0, [x9, #6]
	bl	ask_connections
	mov	w21, #'y'
	addr	x9, text
	ldrsw	x0, [x9, #16]
	ldrh	w10, [x9, #4]
	cmp	w10, #NLMSG_ERROR
	b.ne	not_outside
	cbnz	x0, not_outside
	mov	w21, #'z'
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel read
	cmn	x0, #ECONNABORTED
	b.ne	not_outside
	e_close	x22
	e_say	ended_line

	/* A socket for datagrams that the host connected, found and ended the same way. */
	mov	w21, #0x3c			/* '<' */
	bl	for_datagrams
	addr	x1, peer
	bl	connect_datagrams
	b.ne	not_outside
	addr	x1, datagram_connections
	bl	ask_about
	addr	x19, text
	addr	x9, peer
	ldrh	w9, [x9, #2]			/* the other side's port */
1:	mov	w21, #0x3e			/* '>' */
	ldrh	w0, [x19, #4]
	cmp	w0, #SOCK_DIAG_BY_FAMILY
	b.ne	not_outside
	ldrh	w0, [x19, #22]
	cmp	w0, w9
	b.eq	2f
	ldr	w0, [x19]
	add	x19, x19, x0
	subs	x24, x24, x0
	b.hi	1b
	b	not_outside
2:	add	x1, x19, #20
	addr	x7, datagram_connections+24
	mov	x2, #48
	bl	copy
	addr	x9, datagram_connections
	mov	w0, #SOCK_DESTROY
	strh	w0, [x9, #4]
	mov	w0, #5				/* with an answer */
	strh	w0, [x9, #6]
	mov	x1, x9
	bl	ask_about
	mov	w21, #0x3a			/* ':' */
	addr	x9, text
	ldrsw	x0, [x9, #16]
	ldrh	w10, [x9, #4]
	cmp	w10, #NLMSG_ERROR
	b.ne	not_outside
	cbnz	x0, not_outside
	mov	w21, #0x3b			/* ';' */
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel read
	cmn	x0, #ECONNABORTED
	b.ne	not_outside
	/* The host's socket has no other side any more either: nothing goes without an address. */
	mov	w21, #0x7e			/* '~' */
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	call_kernel write
	cmn	x0, #EDESTADDRREQ
	b.ne	not_outside
	e_close	x22
	e_say	datagrams_ended_line

	/* An echo request of ICMP to the host's program, as ping sends one, and its answer. */
	bl	let_all_ping
	ldr_at	w0, peer+4
	str_at	w0, ping_to+4
	addr	x23, ping_to
	bl	ping
	e_say	echoed_line
	b	far_away

	/*
	 * Without that program, to the two addresses that the host says answer: IPv4, then IPv6. One
	 * more byte behind them says that they are the host's own, which it keeps from the guest.
	 */
echo_elsewhere:
	addr	x0, echo_path
	bl	read_whole
	b.mi	far_away
	cmp	x25, #45
	cset	w0, eq
	addr	x1, ping_kept
	strb	w0, [x1]
	mov	x9, #44
	ccmp	x25, x9, #4, ne
	mov	w21, #0x7b			/* '{' */
	b.ne	not_outside
	ldr_at	w0, text+4
	str_at	w0, ping_to+4
	ldr_at	x0, text+24
	str_at	x0, ping_to6+8
	ldr_at	x0, text+32
	str_at	x0, ping_to6+16
	bl	let_all_ping
	addr	x23, ping_to
	bl	ping
	addr	x0, ping_kept
	ldrb	w0, [x0]
	cbnz	w0, 2f
	e_say	echoed_line
	addr	x23, ping_to6
	bl	ping
	e_say	echoed6_line
	b	far_away
2:	addr	x23, ping_to6
	bl	ping
	e_say	echo_kept_line

	/* Another computer, for a host whose container keeps its programs from each other. */
far_away:
	bl	see_networks
	bl	see_routes
	bl	see_rules
	bl	see_vpn
	bl	ask_names
	bl	count_packets
	bl	connect_seen
	bl	ask_proxy
	bl	share_with_host
	addr	x0, far_path
	bl	read_whole
	b.mi	1f
	mov	w21, #'q'
	e_socket AF_INET, SOCK_STREAM
	mov	x22, x0
	addr	x1, text
	mov	x2, #16
	call_kernel connect
	cbnz	x0, not_outside
	e_say	far_line
	/* A computer that knows the time, asked for it. Either datagram may get lost. */
	mov	w21, #'x'
	bl	for_datagrams
	mov	w23, #5
2:	mov	x0, x22
	addr	x1, what_time
	ldr	x2, =WHAT_TIME
	mov	x3, #0
	addr	x4, text+16
	mov	x5, #16
	call_kernel sendto
	ldr	x9, =WHAT_TIME
	cmp	x0, x9
	b.ne	not_outside
	mov	w0, #1				/* POLLIN */
	addr	x2, e_two_seconds
	bl	e_poll
	cmp	x0, #1
	b.eq	3f
	subs	w23, w23, #1
	b.ne	2b
	b	not_outside
3:	e_say	names_line
1:	mov	w19, #7
	b	failed

/*
 * Waits for what w0 asks of socket x22 (POLLIN, POLLOUT) for the time at x2, as poll does with a
 * timeout: ppoll with no signal mask. The answer is in link_wait and x0.
 */
e_poll:
	addr	x9, link_wait
	str	w22, [x9]
	strh	w0, [x9, #4]
	mov	x0, x9
	mov	x1, #1
	mov	x3, #0
	mov	x4, #8
	call_kernel ppoll
	ret

/* The guest lets everybody send echo requests without privileges, as Android does. */
let_all_ping:
	mov	w21, #0x28			/* '(' */
	mov	x0, #AT_FDCWD
	addr	x1, ping_groups_path
	mov	x2, #1				/* O_WRONLY */
	mov	x3, #0
	call_kernel openat
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	addr	x1, ping_groups
	ldr	x2, =(ping_groups_end - ping_groups)
	call_kernel write
	ldr	x9, =(ping_groups_end - ping_groups)
	cmp	x0, x9
	b.ne	not_outside
	e_close	x22
	ret

/*
 * Sends an echo request of ICMP to the address at x23, of IPv4 or of IPv6, as ping does without
 * privileges, and has its answer.
 */
ping:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #0x29			/* ')' */
	ldrh	w0, [x23]
	addr	x24, echo_request
	mov	x26, #16
	mov	x2, #1				/* IPPROTO_ICMP */
	cmp	w0, #AF_INET
	b.eq	1f
	addr	x24, echo6_request
	mov	x26, #28
	mov	x2, #58				/* IPPROTO_ICMPV6 */
1:	mov	x1, #SOCK_DGRAM
	call_kernel socket
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	mov	w21, #0x3d			/* '=' */
	mov	x1, x24
	mov	x2, #16
	mov	x3, #0
	mov	x4, x23
	mov	x5, x26
	call_kernel sendto
	addr	x1, ping_kept
	ldrb	w1, [x1]
	cbnz	w1, 4f
	cmp	x0, #16
	b.ne	not_outside
	mov	w21, #0x7c			/* '|' */
	mov	w0, #1				/* POLLIN */
	addr	x2, e_ten_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	mov	w21, #0x2f			/* '/' */
	e_length 32
	mov	x0, x22
	addr	x1, text
	mov	x2, #64
	mov	x3, #0
	addr	x4, address
	addr	x5, address_length
	call_kernel recvfrom
	cmp	x0, #16
	b.ne	not_outside
	/* An echo reply with the request's number and bytes, from where the request went. */
	mov	w21, #0x2c			/* ',' */
	addr	x9, text
	addr	x11, address
	ldrh	w10, [x9, #6]
	cmp	w10, #0x100
	b.ne	not_outside
	ldr	x10, [x9, #8]
	ldr	x12, [x24, #8]
	cmp	x10, x12
	b.ne	not_outside
	ldrh	w10, [x9]
	ldrh	w12, [x23]
	cmp	w12, #AF_INET
	b.ne	2f
	cbnz	w10, not_outside
	ldr	w10, [x23, #4]
	ldr	w12, [x11, #4]
	cmp	w10, w12
	b.ne	not_outside
	b	3f
2:	cmp	w10, #129
	b.ne	not_outside
	ldp	x10, x12, [x23, #8]
	ldp	x13, x14, [x11, #8]
	cmp	x10, x13
	ccmp	x12, x14, #0, eq
	b.ne	not_outside
3:	e_close	x22
	ldp	x29, x30, [sp], #16
	ret
4:	cmn	x0, #EPERM
	b.ne	not_outside
	b	3b

/*
 * Asks for this computer's addresses as a C library does: all there are, and then what the network
 * of the first one that is the host's is called and what it is like. A host on no network has none,
 * and nothing is said then. Others are to reach this computer by that address, so a socket can have
 * it: that is tried only where somebody is there to ask for it.
 */
see_networks:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #'1'
	e_socket AF_NETLINK, SOCK_RAW
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	addr	x1, which_addresses
	mov	x2, #24
	call_kernel write
	cmp	x0, #24
	b.ne	not_outside
	mov	w19, #0
1:	mov	w21, #'2'
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	cmp	x0, #0
	b.le	not_outside
	mov	x24, x0
	addr	x23, text
2:	ldrh	w0, [x23, #4]			/* what the message is */
	cmp	w0, #NLMSG_DONE
	b.eq	6f
	cmp	w0, #RTM_NEWADDR
	b.ne	not_outside
	cbnz	w19, 5f
	ldrb	w0, [x23, #16]
	cmp	w0, #AF_INET
	b.ne	5f
	ldr	w0, [x23, #20]
	cmp	w0, #HOSTS_NETWORKS
	b.ls	5f
	mov	w19, w0
	mov	w9, #24
3:	add	x10, x23, x9
	ldrh	w0, [x10, #2]
	cmp	w0, #IFA_LOCAL
	b.eq	4f
	ldrh	w0, [x10]
	add	w0, w0, #3
	ands	w0, w0, #0xfffffffc
	b.eq	not_outside
	add	w9, w9, w0
	ldr	w11, [x23]
	cmp	w9, w11
	b.lo	3b
	b	not_outside
4:	ldr	w0, [x10, #4]
	str_at	w0, hosts_address
5:	ldr	w0, [x23]
	add	w0, w0, #3
	and	w0, w0, #0xfffffffc
	add	x23, x23, x0
	subs	x24, x24, x0
	b.hi	2b
	b	1b
6:	e_close	x22
	cbnz	w19, 7f
	ldp	x29, x30, [sp], #16
	ret

7:	mov	w21, #'3'
	bl	for_datagrams
	str_at	w19, network+16
	mov	w1, #SIOCGIFNAME
	bl	ask_network
	ldrb_at	w0, network
	cbz	w0, not_outside
	mov	w21, #'4'
	str_at	wzr, network+16
	mov	w1, #SIOCGIFINDEX
	bl	ask_network
	ldr_at	w0, network+16
	cmp	w0, w19
	b.ne	not_outside
	mov	w21, #'5'
	mov	w1, #SIOCGIFADDR
	bl	ask_network
	ldr_at	w0, hosts_address
	ldr_at	w9, network+20
	cmp	w0, w9
	b.ne	not_outside
	mov	w21, #'6'
	mov	w1, #SIOCGIFFLAGS
	bl	ask_network
	ldrb_at	w0, network+16
	tbz	w0, #0, not_outside		/* IFF_UP */
	mov	w21, #'i'
	addr	x23, text
	addr	x9, address
	mov	x0, #TEXT_SIZE
	str	x0, [x9]
	str	x23, [x9, #8]
	mov	x0, x22
	mov	x1, #SIOCGIFCONF
	mov	x2, x9
	call_kernel ioctl
	cbnz	x0, not_outside
	ldr_at	w0, hosts_address
	addr	x9, address
8:	ldr	w10, [x9]
	subs	w10, w10, #40
	str	w10, [x9]
	b.mi	not_outside
	ldr	w11, [x23, #20]
	cmp	w11, w0
	b.eq	9f
	add	x23, x23, #40
	b	8b
9:
	/*
	 * The same network among the kernel's answers to who asks for IPv4's addresses alone, and
	 * for the links, after the kernel's own loopback device. It has a folder in /sys/class/net,
	 * whose ifindex is its number.
	 */
	mov	w21, #0x5b			/* '[' */
	addr	x1, which_v4
	mov	w11, #RTM_NEWADDR
	bl	find_network
	cbz	w12, not_outside
	mov	w21, #0x5d			/* ']' */
	addr	x1, which_links
	mov	w11, #RTM_NEWLINK
	bl	find_network
	cbz	w12, not_outside
	cbz	w13, not_outside
	mov	w21, #0x7b			/* '{' */
	addr	x7, class_net_file
	addr	x1, class_net_path
	ldr	x2, =(class_net_path_end - class_net_path)
	bl	copy
	addr	x1, network
	mov	w2, #16
1:	ldrb	w0, [x1], #1
	cbz	w0, 2f
	strb	w0, [x7], #1
	subs	w2, w2, #1
	b.ne	1b
2:	addr	x1, ifindex_name
	ldr	x2, =(ifindex_name_end - ifindex_name)
	bl	copy
	addr	x0, class_net_file
	bl	read_whole
	mov	w21, #0x7b			/* '{' */
	b.mi	not_outside
	mov	w21, #0x7d			/* '}' */
	addr	x1, text
	mov	w0, #0
	mov	w3, #10
3:	ldrb	w2, [x1], #1
	cmp	w2, #10				/* '\n' */
	b.eq	4f
	sub	w2, w2, #'0'
	cmp	w2, #9
	b.hi	not_outside
	madd	w0, w0, w3, w2
	b	3b
4:	cmp	w0, w19
	b.ne	not_outside
	e_say	links_line
	addr	x9, peer
	ldrh	w0, [x9]
	cbz	w0, 8f
	mov	w21, #'7'
	addr	x9, address
	str	xzr, [x9]
	mov	w10, #AF_INET
	strh	w10, [x9]
	ldr_at	w10, hosts_address
	str	w10, [x9, #4]
	mov	x0, x22
	mov	x1, x9
	mov	x2, #16
	call_kernel bind
	cbnz	x0, not_outside
	e_close	x22

	/*
	 * A group on that network, as programs find other devices by: what is sent to it comes to
	 * its members, and this one is of them.
	 */
	mov	w21, #'8'
	bl	for_datagrams
	mov	x0, x22
	mov	x1, #0				/* SOL_IP */
	mov	x2, #IP_ADD_MEMBERSHIP
	addr	x3, group+4
	mov	x4, #8
	call_kernel setsockopt
	cbnz	x0, not_outside
	mov	w21, #'9'
	addr	x9, address
	str	xzr, [x9]
	mov	w10, #AF_INET
	strh	w10, [x9]
	mov	x0, x22
	mov	x1, x9
	mov	x2, #16
	call_kernel bind
	cbnz	x0, not_outside
	e_length 16
	e_own_name x22
	addr	x9, address
	ldrh	w0, [x9, #2]
	addr	x9, group
	strh	w0, [x9, #2]
	mov	w21, #'0'
	ldr	w0, =0x5a5a5a5a
	str_at	w0, text
	addr	x4, group
	bl	send_word
	b.ne	not_outside
	str_at	wzr, text
	mov	w0, #1				/* POLLIN */
	addr	x2, e_ten_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	bl	take_word
	b.ne	not_outside
	ldr_at	w0, text
	ldr	w9, =0x5a5a5a5a
	cmp	w0, w9
	b.ne	not_outside
	ldr_at	w0, hosts_address
	ldr_at	w9, address+4
	cmp	w0, w9
	b.ne	not_outside
	e_say	group_line
8:	e_close	x22
	e_say	networks_line
	ldp	x29, x30, [sp], #16
	ret

/*
 * Routes of the guest's own, to addresses that are nobody's: there is no way to the first and to
 * the third, and the second one's is the loopback device, with 127.0.0.1 as this side's address.
 */
see_routes:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #'r'
	addr	x1, route_closed
	ldr	x2, =(route_closed_end - route_closed)
	bl	add_route
	addr	x1, route_open
	ldr	x2, =(route_open_end - route_open)
	bl	add_route
	addr	x1, route_closed6
	ldr	x2, =(route_closed6_end - route_closed6)
	bl	add_route
	mov	w21, #'s'
	bl	for_datagrams
	addr	x1, closed
	bl	connect_datagrams
	cmn	x0, #EHOSTUNREACH
	b.ne	not_outside
	mov	w21, #'t'
	addr	x1, open
	bl	connect_datagrams
	b.ne	not_outside
	e_length 16
	e_own_name x22
	ldr_at	w9, address+4
	ldr	w10, =0x0100007f		/* 127.0.0.1 */
	cmp	w9, w10
	b.ne	not_outside
	e_close	x22
	mov	w21, #'u'
	e_socket AF_INET, SOCK_STREAM
	mov	x22, x0
	addr	x1, closed
	bl	connect_datagrams
	cmn	x0, #EHOSTUNREACH
	b.ne	not_outside
	e_close	x22
	mov	w21, #'v'
	e_socket AF_INET6, SOCK_DGRAM
	mov	x22, x0
	addr	x1, closed6
	mov	x2, #28
	call_kernel connect
	cmn	x0, #EHOSTUNREACH
	b.ne	not_outside
	e_close	x22
	e_say	routes_line
	ldp	x29, x30, [sp], #16
	ret

/*
 * Rules of the guest's own, as Android's netd has them. One that says a user's programs reach
 * nothing is the program's answer, as the kernel gives it, for IPv4 and IPv6. One that says so of
 * everything no route of the guest took, as netd's last rule does, leaves the way to the host.
 */
see_rules:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #0x25			/* '%' */
	addr	x1, rule_closed
	ldr	x2, =(rule_closed_end - rule_closed)
	bl	add_route
	addr	x1, rule_closed6
	ldr	x2, =(rule_closed6_end - rule_closed6)
	bl	add_route
	mov	w21, #0x26			/* '&' */
	bl	for_datagrams
	addr	x1, elsewhere
	bl	connect_datagrams
	cmn	x0, #ENETUNREACH
	b.ne	not_outside
	e_close	x22
	mov	w21, #0x2a			/* '*' */
	e_socket AF_INET6, SOCK_DGRAM
	mov	x22, x0
	addr	x1, elsewhere6
	mov	x2, #28
	call_kernel connect
	cmn	x0, #ENETUNREACH
	b.ne	not_outside
	e_close	x22
	/* The last rule alone. */
	mov	w21, #0x2d			/* '-' */
	addr	x1, rule_last
	ldr	x2, =(rule_last_end - rule_last)
	bl	add_route
	addr	x9, rule_closed
	mov	w10, #RTM_DELRULE
	strh	w10, [x9, #4]
	mov	w10, #5				/* with an answer */
	strh	w10, [x9, #6]
	mov	x1, x9
	ldr	x2, =(rule_closed_end - rule_closed)
	bl	add_route
	mov	w21, #0x40			/* '@' */
	bl	for_datagrams
	addr	x1, elsewhere
	bl	connect_datagrams
	b.ne	not_outside
	e_close	x22
	mov	w21, #0x5e			/* '^' */
	addr	x9, rule_last
	mov	w10, #RTM_DELRULE
	strh	w10, [x9, #4]
	mov	w10, #5
	strh	w10, [x9, #6]
	mov	x1, x9
	ldr	x2, =(rule_last_end - rule_last)
	bl	add_route
	addr	x9, rule_closed6
	mov	w10, #RTM_DELRULE
	strh	w10, [x9, #4]
	mov	w10, #5
	strh	w10, [x9, #6]
	mov	x1, x9
	ldr	x2, =(rule_closed6_end - rule_closed6)
	bl	add_route
	e_say	rules_line
	ldp	x29, x30, [sp], #16
	ret

/*
 * A program's VPN, as in init.S: a TUN device, a table with the way through it, and a rule that
 * sends there what is not marked as protected. A kernel without TUN has no such device, and this
 * is passed over.
 */
see_vpn:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #0x24			/* '$' */
	mov	x0, #AT_FDCWD
	addr	x1, tun_path
	mov	x2, #(0020000 | 0600)
	mov	x3, #((10 << 8) | 200)
	call_kernel mknodat
	cbz	x0, 1f
	cmn	x0, #EEXIST
	b.ne	not_outside
1:	mov	x0, #AT_FDCWD
	addr	x1, tun_path
	mov	x2, #(O_RDWR | O_NONBLOCK)
	mov	x3, #0
	call_kernel openat
	cmn	x0, #ENODEV
	b.eq	9f
	cmn	x0, #ENXIO
	b.eq	9f
	tbnz	x0, #63, not_outside
	str_at	x0, tun_file
	ldr	x1, =TUNSETIFF
	addr	x2, tun_device
	call_kernel ioctl
	cbnz	x0, not_outside
	/* Its address, up, and its number for the route. */
	bl	for_datagrams
	mov	x0, x22
	ldr	x1, =SIOCSIFADDR
	addr	x2, tun_address
	call_kernel ioctl
	cbnz	x0, not_outside
	mov	x0, x22
	ldr	x1, =SIOCSIFFLAGS
	addr	x2, tun_up
	call_kernel ioctl
	cbnz	x0, not_outside
	mov	x0, x22
	ldr	x1, =SIOCGIFINDEX
	addr	x2, tun_device
	call_kernel ioctl
	cbnz	x0, not_outside
	ldr_at	w9, tun_device+16
	str_at	w9, tun_route_device
	e_close	x22
	addr	x1, tun_route
	ldr	x2, =(tun_route_end - tun_route)
	bl	add_route
	addr	x1, tun_rule
	ldr	x2, =(tun_rule_end - tun_rule)
	bl	add_route
	addr	x1, tun_rule_last
	ldr	x2, =(tun_rule_last_end - tun_rule_last)
	bl	add_route

	/* What the app sends is a packet in the VPN app's file. */
	mov	w21, #0x2e			/* '.' */
	bl	for_datagrams
	addr	x1, elsewhere
	bl	connect_datagrams
	b.ne	not_outside
	ldr	x9, =0x6e7574206e707676		/* "vvpn tun" */
	str_at	x9, text
	mov	x4, #0
	bl	send_word
	b.ne	not_outside
	bl	take_packet
	cmp	x0, #36				/* IPv4 20, UDP 8, the word 8 */
	b.ne	not_outside
	addr	x9, tun_packet
	ldrb	w10, [x9]
	cmp	w10, #0x45
	b.ne	not_outside
	ldrb	w10, [x9, #9]
	cmp	w10, #17			/* UDP */
	b.ne	not_outside
	ldr	w10, [x9, #16]
	ldr_at	w11, elsewhere+4
	cmp	w10, w11
	b.ne	not_outside
	ldr	x10, [x9, #28]
	ldr_at	x11, text
	cmp	x10, x11
	b.ne	not_outside

	/*
	 * The VPN app's answer: the same packet the other way. Swapping the addresses leaves the
	 * header's sum as it was, and a UDP sum of 0 is none.
	 */
	mov	w21, #0x3f			/* '?' */
	addr	x9, tun_packet
	ldr	w10, [x9, #12]
	ldr	w11, [x9, #16]
	str	w11, [x9, #12]
	str	w10, [x9, #16]
	ldr	w10, [x9, #20]			/* the ports */
	ror	w10, w10, #16
	str	w10, [x9, #20]
	strh	wzr, [x9, #26]
	ldr_at	x0, tun_file
	mov	x1, x9
	mov	x2, #36
	call_kernel write
	cmp	x0, #36
	b.ne	not_outside
	mov	w0, #1				/* POLLIN */
	addr	x2, e_two_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	str_at	xzr, text
	bl	take_word
	b.ne	not_outside
	addr	x9, tun_packet
	ldr	x10, [x9, #28]
	ldr_at	x11, text
	cmp	x10, x11
	b.ne	not_outside
	ldr_at	w10, elsewhere+4
	ldr_at	w11, address+4
	cmp	w10, w11
	b.ne	not_outside
	e_close	x22

	/* A protected socket goes to the host, and nothing comes into the file. */
	mov	w21, #0x5f			/* '_' */
	bl	for_datagrams
	mov	x0, x22
	mov	x1, #SOL_SOCKET
	mov	x2, #SO_MARK
	addr	x3, protected_mark
	mov	x4, #4
	call_kernel setsockopt
	cbnz	x0, not_outside
	addr	x1, elsewhere
	bl	connect_datagrams
	b.ne	not_outside
	ldr	x9, =0x746365746f727070		/* "pprotect" */
	str_at	x9, text
	mov	x4, #0
	bl	send_word
	b.ne	not_outside
	bl	take_packet
	cmn	x0, #EAGAIN
	b.ne	not_outside
	e_close	x22

	/* The VPN ends: its device is gone, and the app's way is the host's again. */
	mov	w21, #0x22			/* '"' */
	ldr_at	x0, tun_file
	call_kernel close
	bl	for_datagrams
	mov	x0, x22
	ldr	x1, =SIOCGIFINDEX
	addr	x2, tun_device
	call_kernel ioctl
	cmn	x0, #ENODEV
	b.ne	not_outside
	addr	x1, elsewhere
	bl	connect_datagrams
	b.ne	not_outside
	e_close	x22
	addr	x9, tun_rule
	mov	w10, #RTM_DELRULE
	strh	w10, [x9, #4]
	mov	w10, #5				/* with an answer */
	strh	w10, [x9, #6]
	mov	x1, x9
	ldr	x2, =(tun_rule_end - tun_rule)
	bl	add_route
	addr	x9, tun_rule_last
	mov	w10, #RTM_DELRULE
	strh	w10, [x9, #4]
	mov	w10, #5
	strh	w10, [x9, #6]
	mov	x1, x9
	ldr	x2, =(tun_rule_last_end - tun_rule_last)
	bl	add_route
	e_say	vpn_line
9:	ldp	x29, x30, [sp], #16
	ret

/*
 * Names, which the host's resolver answers: in a datagram, in a stream whose program says that it
 * asks no more, and not where a program of the guest answers them itself.
 */
ask_names:
	stp	x29, x30, [sp, #-16]!
	/*
	 * As a program picks among addresses: a new datagram socket connected far away at once, only
	 * to learn which address of its own would be used.
	 */
	mov	w21, #'Y'
	bl	for_datagrams
	addr	x1, far_names
	bl	connect_datagrams
	b.ne	not_outside
	mov	w21, #'Z'
	e_length 32
	e_own_name x22
	cbnz	x0, not_outside
	ldr_at	w0, address+4
	cbz	w0, not_outside
	e_close	x22
	mov	w21, #'A'
	bl	for_datagrams
	mov	x0, x22
	addr	x1, question
	ldr	x2, =(question_end - question)
	mov	x3, #0
	addr	x4, names_here
	mov	x5, #16
	call_kernel sendto
	ldr	x9, =(question_end - question)
	cmp	x0, x9
	b.ne	not_outside
	mov	w0, #1				/* POLLIN */
	addr	x2, e_thirty_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	mov	w21, #'B'
	e_length 32
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	mov	x3, #0
	addr	x4, address
	addr	x5, address_length
	call_kernel recvfrom
	ldr_at	x9, address
	ldr_at	x10, names_here
	cmp	x9, x10
	b.ne	not_outside
	addr	x1, text
	bl	is_answer
	e_close	x22

	mov	w21, #'C'
	e_socket AF_INET, SOCK_STREAM
	mov	x22, x0
	addr	x1, names_here
	bl	connect_datagrams
	b.ne	not_outside
	mov	x0, x22
	addr	x1, question_length
	ldr	x2, =(question_end - question_length)
	call_kernel write
	ldr	x9, =(question_end - question_length)
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'D'
	mov	x0, x22
	mov	x1, #1				/* SHUT_WR */
	call_kernel shutdown
	cbnz	x0, not_outside
	mov	x19, #0
1:	mov	x0, x22
	addr	x1, text
	add	x1, x1, x19
	mov	x2, #(TEXT_SIZE / 2)
	call_kernel read
	cmp	x0, #0
	b.mi	not_outside
	b.eq	2f
	add	x19, x19, x0
	b	1b
2:	mov	w21, #'E'
	addr	x9, text
	ldrh	w0, [x9]
	rev16	w0, w0				/* the length, in the network's order */
	add	w0, w0, #2
	cmp	w0, w19
	b.ne	not_outside
	sub	x0, x19, #2
	addr	x1, text+2
	bl	is_answer
	e_close	x22

	/*
	 * As a resolver asks: a datagram socket connected to the name server, then send and poll
	 * without an address.
	 */
	mov	w21, #'W'
	bl	for_datagrams
	addr	x1, names_here
	bl	connect_datagrams
	b.ne	not_outside
	mov	x0, x22
	addr	x1, question
	ldr	x2, =(question_end - question)
	call_kernel write
	ldr	x9, =(question_end - question)
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'X'
	mov	w0, #1				/* POLLIN */
	addr	x2, e_thirty_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	addr	x1, text
	bl	is_answer
	e_close	x22
	/* Not where a program of the guest's own is asked. */
	mov	w21, #'F'
	bl	for_datagrams
	mov	x19, x22
	mov	x0, x22
	addr	x1, names_here
	mov	x2, #16
	call_kernel bind
	cbnz	x0, not_outside
	bl	for_datagrams
	ldr	w0, =0x5a5a5a5a
	str_at	w0, text
	addr	x4, names_here
	bl	send_word
	b.ne	not_outside
	e_close	x22
	mov	x22, x19
	str_at	wzr, text
	bl	take_word
	b.ne	not_outside
	ldr_at	w0, text
	ldr	w9, =0x5a5a5a5a
	cmp	w0, w9
	b.ne	not_outside
	e_close	x22
	e_say	asked_line
	ldp	x29, x30, [sp], #16
	ret

/*
 * The host's proxy, where the guest itself has none: the process of the program that connects
 * finds the way. It refuses one to the host itself, which needs no network to say.
 */
ask_proxy:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #'S'
	e_socket AF_INET, SOCK_STREAM
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	addr	x1, proxy_here
	bl	connect_datagrams
	b.ne	not_outside
	mov	w21, #'T'
	mov	x0, x22
	addr	x1, proxy_request
	ldr	x2, =(proxy_request_end - proxy_request)
	call_kernel write
	ldr	x9, =(proxy_request_end - proxy_request)
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'U'
	mov	x19, #0
1:	mov	x0, x22
	addr	x1, text
	add	x1, x1, x19
	mov	x2, #(TEXT_SIZE / 2)
	call_kernel read
	cmp	x0, #0
	b.mi	not_outside
	b.eq	2f
	add	x19, x19, x0
	cmp	x19, #(TEXT_SIZE / 2)
	b.lo	1b
2:	mov	w21, #'V'
	ldr	x9, =(proxy_refused_end - proxy_refused)
	cmp	x19, x9
	b.lo	not_outside
	addr	x1, text
	addr	x2, proxy_refused
3:	ldrb	w10, [x1], #1
	ldrb	w11, [x2], #1
	cmp	w10, w11
	b.ne	not_outside
	subs	x9, x9, #1
	b.ne	3b
	e_close	x22
	e_say	proxy_line
	ldp	x29, x30, [sp], #16
	ret

/*
 * The programs of a control group, which are shown a packet for what goes through the host: one
 * that adds up the lengths, keeps the number of the network, and says no when it is told to.
 */
count_packets:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #'G'
	mov	x0, #AT_FDCWD
	addr	x1, group_dir
	mov	x2, #0700
	call_kernel mkdirat
	addr	x0, group_type
	addr	x1, group_dir
	addr	x2, group_type
	mov	x3, #0
	mov	x4, #0
	call_kernel mount
	cbnz	x0, not_outside
	mov	x0, #AT_FDCWD
	addr	x1, group_dir
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	call_kernel openat
	cmp	x0, #0
	b.mi	not_outside
	str_at	w0, counter_attach
	mov	w21, #'H'
	mov	x0, #0				/* BPF_MAP_CREATE */
	addr	x1, counter_map
	ldr	x2, =(counter_map_end - counter_map)
	call_kernel bpf
	cmp	x0, #0
	b.mi	not_outside
	str_at	w0, counter_at
	addr	x9, counter_value
	str	w0, [x9]
	addr	x10, counter_key
	str	x10, [x9, #8]
	addr	x10, counted_packets
	str	x10, [x9, #16]
	mov	w21, #'I'
	addr	x9, counter_load
	addr	x10, counter_program
	str	x10, [x9, #8]
	addr	x10, packet_license
	str	x10, [x9, #16]
	mov	x0, #5				/* BPF_PROG_LOAD */
	mov	x1, x9
	ldr	x2, =(counter_load_end - counter_load)
	call_kernel bpf
	cmp	x0, #0
	b.mi	not_outside
	str_at	w0, counter_attach+4
	mov	w0, #8				/* BPF_PROG_ATTACH */
	bl	for_both_ways

	/* All that goes out and comes in for one question, with its headers. */
	mov	w21, #'J'
	bl	for_datagrams
	bl	ask_once
	ldr	x9, =(question_end - question)
	cmp	x0, x9
	b.ne	not_outside
	mov	w0, #1				/* POLLIN */
	addr	x2, e_thirty_seconds
	bl	e_poll
	cmp	x0, #1
	b.ne	not_outside
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	ldr	x9, =(question_end - question + 2 * (20 + 8))
	add	x19, x0, x9
	mov	w21, #'K'
	mov	w0, #1				/* BPF_MAP_LOOKUP_ELEM */
	bl	ask_counter
	ldr_at	x0, counted_packets
	cmp	x0, x19
	b.ne	not_outside
	mov	w21, #'L'
	ldr_at	x0, counted_packets+8
	cmp	x0, #1				/* lo: who answers is on this computer */
	b.ne	not_outside

	/* And nothing does when it says no. */
	mov	w21, #'M'
	mov	x0, #1
	str_at	x0, counted_packets+16
	mov	w0, #2				/* BPF_MAP_UPDATE_ELEM */
	bl	ask_counter
	bl	ask_once
	cmn	x0, #EPERM
	b.ne	not_outside
	e_close	x22
	mov	w21, #'N'
	e_socket AF_INET, SOCK_STREAM
	mov	x22, x0
	addr	x1, names_here
	bl	connect_datagrams
	cmn	x0, #EPERM
	b.ne	not_outside
	/* The very same socket may, as soon as it says yes again, and hears what it was not to. */
	mov	w21, #'O'
	str_at	xzr, counted_packets+16
	mov	w0, #2				/* BPF_MAP_UPDATE_ELEM */
	bl	ask_counter
	addr	x1, names_here
	bl	connect_datagrams
	b.ne	not_outside
	mov	x0, x22
	addr	x1, question_length
	ldr	x2, =(question_end - question_length)
	call_kernel write
	ldr	x9, =(question_end - question_length)
	cmp	x0, x9
	b.ne	not_outside
	mov	w21, #'P'
	mov	x0, #1
	str_at	x0, counted_packets+16
	mov	w0, #2				/* BPF_MAP_UPDATE_ELEM */
	bl	ask_counter
	bl	read_some
	cmn	x0, #EPERM
	b.ne	not_outside
	mov	w21, #'Q'
	str_at	xzr, counted_packets+16
	mov	w0, #2				/* BPF_MAP_UPDATE_ELEM */
	bl	ask_counter
	bl	read_some
	cmp	x0, #2
	b.lt	not_outside
	e_close	x22
	/* What goes to another computer is on one of the host's networks. Whether it goes is not asked. */
	mov	w21, #'L'
	bl	for_datagrams
	addr	x4, elsewhere
	bl	send_word
	mov	w0, #1				/* BPF_MAP_LOOKUP_ELEM */
	bl	ask_counter
	ldr_at	x0, counted_packets+8
	cmp	x0, #HOSTS_NETWORKS
	b.lo	not_outside
	e_close	x22
	mov	w21, #'R'
	mov	w0, #9				/* BPF_PROG_DETACH */
	bl	for_both_ways
	e_say	packets_line
	ldp	x29, x30, [sp], #16
	ret

/*
 * A program of the control group that sees where datagrams are connected, as Android has one: the
 * kernel's function for it locks the socket itself.
 */
connect_seen:
	stp	x29, x30, [sp, #-16]!
	mov	w21, #0x21			/* '!' */
	addr	x9, connect_load
	addr	x10, connect_program
	str	x10, [x9, #8]
	addr	x10, packet_license
	str	x10, [x9, #16]
	mov	x0, #5				/* BPF_PROG_LOAD */
	mov	x1, x9
	ldr	x2, =(connect_load_end - connect_load)
	call_kernel bpf
	cmp	x0, #0
	b.mi	not_outside
	addr	x9, connect_attach
	str	w0, [x9, #4]
	ldr_at	w10, counter_attach
	str	w10, [x9]
	mov	x0, #8				/* BPF_PROG_ATTACH */
	mov	x1, x9
	mov	x2, #16
	call_kernel bpf
	cbnz	x0, not_outside
	mov	w21, #0x23			/* '#' */
	bl	for_datagrams
	addr	x1, far_names
	bl	connect_datagrams
	b.ne	not_outside
	e_close	x22
	mov	w21, #0x2b			/* '+' */
	mov	x0, #9				/* BPF_PROG_DETACH */
	addr	x1, connect_attach
	mov	x2, #16
	call_kernel bpf
	cbnz	x0, not_outside
	ldr_at	w0, connect_attach+4
	call_kernel close
	ldp	x29, x30, [sp], #16
	ret

/*
 * Memory a connection shares with the host's sensors, a program of the host in the kernel's own
 * process. The number of its device is in /proc/misc, as in the thirty-fifth check.
 */
share_with_host:
	stp	x29, x30, [sp, #-16]!
	addr	x0, misc_path
	bl	read_whole
	b.mi	9f
	addr	x9, text
	add	x23, x9, x25			/* where what was read ends */
	mov	w21, #0x25			/* '%' */
	mov	w3, #10
1:	mov	w2, #0
2:	cmp	x9, x23
	b.hs	9f				/* the host has no such program */
	ldrb	w0, [x9], #1
	cmp	w0, #10				/* '\n' */
	b.eq	1b
	sub	w0, w0, #'0'
	cmp	w0, #9
	b.hi	3f
	madd	w2, w2, w3, w0
	b	2b
3:	ldr	w10, [x9]
	ldr	w11, =0x74736f68		/* "host" */
	cmp	w10, w11
	b.ne	2b
	ldr	w10, [x9, #4]
	ldr	w11, =0x6e65732d		/* "-sen" */
	cmp	w10, w11
	b.ne	2b
	ldr	w10, [x9, #8]
	ldr	w11, =0x73726f73		/* "sors" */
	cmp	w10, w11
	b.ne	2b
	and	w0, w2, #0xff			/* the minor number, in two parts */
	and	w2, w2, #0xffffff00
	lsl	w2, w2, #12
	add	w3, w2, w0
	add	w3, w3, #(10 << 8)
	mov	x0, #AT_FDCWD
	addr	x1, sensors_path
	mov	x2, #(0020000 | 0600)
	call_kernel mknodat
	cbnz	x0, not_outside
	mov	x0, #AT_FDCWD
	addr	x1, sensors_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmp	x0, #0
	b.mi	not_outside
	mov	x19, x0
	mov	x1, #HOSTED_LINK_CONNECT
	mov	x2, #0
	call_kernel ioctl
	cmp	x0, #0
	b.mi	not_outside
	mov	x22, x0
	e_close	x19				/* the device */

	/* Mapped, it reads as zeros, and what is written stays. */
	mov	w21, #0x26			/* '&' */
	bl	map_shared
	cmn	x0, #4095
	b.hs	not_outside
	mov	x24, x0
	ldr	x0, [x24]
	cbnz	x0, not_outside
	add	x9, x24, #SHARED_SIZE
	ldur	x0, [x9, #-8]
	cbnz	x0, not_outside
	ldr	x0, =SHARED_WORD
	str	x0, [x24]
	stur	x0, [x9, #-8]

	/* A connection has it once. */
	mov	w21, #0x2a			/* '*' */
	bl	map_shared
	cmn	x0, #EBUSY
	b.ne	not_outside

	/* It stays as long as it is mapped, also once the connection is closed. */
	mov	w21, #0x3d			/* '=' */
	e_close	x22
	cbnz	x0, not_outside
	ldr	x0, =SHARED_WORD
	ldr	x10, [x24]
	cmp	x10, x0
	b.ne	not_outside
	add	x9, x24, #SHARED_SIZE
	ldur	x10, [x9, #-8]
	cmp	x10, x0
	b.ne	not_outside
	mov	x0, x24
	mov	x1, #SHARED_SIZE
	call_kernel munmap
	cbnz	x0, not_outside
9:	ldp	x29, x30, [sp], #16
	ret

/* Maps SHARED_SIZE bytes of the connection x22, shared. x0: where, or the error. */
map_shared:
	mov	x0, #0
	mov	x1, #SHARED_SIZE
	mov	x2, #3				/* PROT_READ | PROT_WRITE */
	mov	x3, #1				/* MAP_SHARED */
	mov	x4, x22
	mov	x5, #0
	call_kernel mmap
	ret

/* Does what w0 says with the program, for what comes to the group and for what it sends. */
for_both_ways:
	mov	w9, w0
	addr	x10, counter_attach
	str	wzr, [x10, #8]			/* BPF_CGROUP_INET_INGRESS */
1:	mov	w0, w9
	mov	x1, x10
	mov	x2, #16
	call_kernel bpf
	cbnz	x0, not_outside
	ldr	w11, [x10, #8]			/* and then BPF_CGROUP_INET_EGRESS */
	add	w11, w11, #1
	str	w11, [x10, #8]
	cmp	w11, #1
	b.ls	1b
	ret

/* Reads what the program keeps to `counted_packets`, or writes it from there, as w0 says. */
ask_counter:
	addr	x1, counter_value
	mov	x2, #32
	call_kernel bpf
	cbnz	x0, not_outside
	ret

/* Sends the question in a datagram. */
ask_once:
	mov	x0, x22
	addr	x1, question
	ldr	x2, =(question_end - question)
	mov	x3, #0
	addr	x4, names_here
	mov	x5, #16
	call_kernel sendto
	ret

read_some:
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	ret

/* Whether the x0 bytes at x1 answer the question, with 127.0.0.1 among what they say. */
is_answer:
	ldr	x9, =(question_end - question + 4)
	cmp	x0, x9
	b.lt	not_outside
	addr	x10, question
	ldrh	w10, [x10]
	ldrh	w11, [x1]
	cmp	w10, w11
	b.ne	not_outside
	ldrb	w11, [x1, #3]
	ands	w11, w11, #0x0f			/* what went wrong */
	b.ne	not_outside
	ldr	w12, =0x0100007f
	sub	x0, x0, #4
1:	ldr	w11, [x1, x0]
	cmp	w11, w12
	b.eq	2f
	subs	x0, x0, #1
	b.pl	1b
	b	not_outside
2:	ret

/*
 * Sends the question of rtnetlink at x1, whose length is its first word, and reads the answer to
 * its end. Each message of it is of the kind w11, with a network's number in the place where
 * ifaddrmsg and ifinfomsg have it. w12: the number w19 is among them, w13: the loopback's is.
 */
find_network:
	mov	x10, x1
	mov	w12, #0
	mov	w13, #0
	e_socket AF_NETLINK, SOCK_RAW
	cmp	x0, #0
	b.mi	not_outside
	mov	x23, x0
	mov	x1, x10
	ldr	w2, [x10]
	call_kernel write
	ldr	w2, [x10]
	cmp	x0, x2
	b.ne	not_outside
1:	mov	x0, x23
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	cmp	x0, #0
	b.le	not_outside
	mov	x24, x0
	addr	x14, text
2:	ldrh	w0, [x14, #4]			/* what the message is */
	cmp	w0, #NLMSG_DONE
	b.eq	5f
	cmp	w0, w11
	b.ne	not_outside
	ldr	w0, [x14, #20]			/* ifa_index, ifi_index */
	cmp	w0, w19
	b.ne	3f
	mov	w12, #1
3:	cmp	w0, #1
	b.ne	4f
	mov	w13, #1
4:	ldr	w0, [x14]
	add	w0, w0, #3
	ands	w0, w0, #0xfffffffc
	b.eq	not_outside
	add	x14, x14, x0
	subs	x24, x24, x0
	b.hi	2b
	b	1b
5:	e_close	x23
	ret

/* Asks what `connections` says. The answer goes to `text`, and its length to x24. */
ask_connections:
	addr	x1, connections
/* Asks what the 72 bytes at x1 say, as above. */
ask_about:
	mov	x10, x1
	e_socket AF_NETLINK, SOCK_RAW, 4	/* NETLINK_SOCK_DIAG */
	mov	x23, x0
	mov	x1, x10
	mov	x2, #72
	call_kernel write
	cmp	x0, #72
	b.ne	not_outside
	mov	x0, x23
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	cmp	x0, #0
	b.le	not_outside
	mov	x24, x0
	e_close	x23
	ret

/* Has the kernel take the route that the x2 bytes at x1 ask for. */
add_route:
	mov	x23, x1
	mov	w24, w2
	e_socket AF_NETLINK, SOCK_RAW
	mov	x22, x0
	mov	x1, x23
	mov	x2, x24
	call_kernel write
	cmp	x0, x24
	b.ne	not_outside
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel read
	addr	x9, text
	ldrsw	x0, [x9, #16]
	ldrh	w10, [x9, #4]
	cmp	w10, #NLMSG_ERROR
	b.ne	not_outside
	cbnz	x0, not_outside
	e_close	x22
	ret

/* Asks the socket x22 what w1 is for, of and to `network`. */
ask_network:
	mov	x0, x22
	addr	x2, network
	call_kernel ioctl
	cbnz	x0, not_outside
	ret

/* A socket for datagrams goes to x22. */
for_datagrams:
	e_socket AF_INET, SOCK_DGRAM
	mov	x22, x0
	ret

/* Connects it to what is at x1. Not equal: it failed. */
connect_datagrams:
	mov	x0, x22
	mov	x2, #16
	call_kernel connect
	cmp	x0, #0
	ret

/* Sends eight bytes to the address at x4, or to the one it is connected to. Equal: it did. */
send_word:
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	mov	x3, #0
	mov	x5, #0
	cbz	x4, 1f
	mov	x5, #16
1:	call_kernel sendto
	cmp	x0, #8
	ret

/*
 * Takes the next IPv4 packet from the VPN app's file into `tun_packet`. The device is up for IPv6
 * too, so the kernel may send packets of its own there at any time, such as those that say which
 * groups it listens to. A VPN app gets those as well, and here they are passed over.
 */
take_packet:
	ldr_at	x0, tun_file
	addr	x1, tun_packet
	mov	x2, #64
	call_kernel read
	cmp	x0, #0
	b.le	1f
	addr	x9, tun_packet
	ldrb	w10, [x9]
	lsr	w10, w10, #4
	cmp	w10, #6
	b.eq	take_packet
1:	ret

/* Takes a datagram, whose goes to `address`. Equal: it has eight bytes. */
take_word:
	e_length 32
	mov	x0, x22
	addr	x1, text
	mov	x2, #16
	mov	x3, #0
	addr	x4, address
	addr	x5, address_length
	call_kernel recvfrom
	cmp	x0, #8
	ret

not_outside:
	strb_at	w21, step_failed
	neg	x0, x0				/* the error number, if it was one, in two digits */
	mov	x9, #100
	udiv	x10, x0, x9
	msub	x0, x10, x9, x0
	mov	w9, #10
	udiv	w10, w0, w9
	msub	w11, w10, w9, w0
	add	w10, w10, #'0'
	add	w11, w11, #'0'
	addr	x9, error_failed
	strb	w10, [x9]
	strb	w11, [x9, #1]
	e_say	step_line
	mov	w19, #70
	b	failed

/* The times that ppoll waits for, as poll's timeouts in init.S: 10 s, nothing, 2 s, 30 s. */
	.section .rodata
	.balign	8
e_ten_seconds:
	.quad	10, 0
e_no_time:
	.quad	0, 0
e_two_seconds:
	.quad	2, 0
e_thirty_seconds:
	.quad	30, 0
	.text
	.text
	.balign	4
checks_38:
	/* 38. Memory that is mapped, written, freed and unmapped, round after round. */
	mov	x22, #0
2:
	mov	x23, #0x21		/* SHARED, ANONYMOUS */
	tbz	x22, #0, 3f
	mov	x23, #0x22		/* PRIVATE, ANONYMOUS */
3:
	mov	x0, #0
	mov	x1, #CYCLE_SIZE
	mov	x2, #READ_WRITE
	mov	x3, x23
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #3
	cmn	x0, #4095
	b.hs	failed
	mov	x24, x0
	/* Each page is zeros at first, and then holds the round and its own number. */
	mov	x25, #0
4:
	add	x9, x24, x25, lsl #12
	mov	w19, #4
	ldr	x10, [x9]
	cbnz	x10, failed
	ldr	x10, [x9, #(PAGE - 8)]
	cbnz	x10, failed
	orr	x11, x25, x22, lsl #32
	str	x11, [x9]
	str	x11, [x9, #(PAGE - 8)]
	add	x25, x25, #1
	cmp	x25, #CYCLE_PAGES
	b.lo	4b
	/* The kernel frees the first half: shared memory is removed, its own let go. */
	mov	x0, x24
	mov	x1, #(CYCLE_SIZE / 2)
	mov	x2, #4			/* DONTNEED */
	cmp	x23, #0x21
	b.ne	3f
	mov	x2, #9			/* REMOVE */
3:
	call_kernel madvise
	mov	w19, #5
	cbnz	x0, failed
	/* That half is zeros again, and the other half holds what was written. */
	mov	x25, #0
5:
	add	x9, x24, x25, lsl #12
	orr	x11, x25, x22, lsl #32
	cmp	x25, #(CYCLE_PAGES / 2)
	b.hs	6f
	mov	x11, #0
6:
	mov	w19, #6
	ldr	x10, [x9]
	cmp	x10, x11
	b.ne	failed
	ldr	x10, [x9, #(PAGE - 8)]
	cmp	x10, x11
	b.ne	failed
	add	x25, x25, #1
	cmp	x25, #CYCLE_PAGES
	b.lo	5b
	mov	x0, x24
	mov	x1, #CYCLE_SIZE
	call_kernel munmap
	mov	w19, #8
	cbnz	x0, failed
	add	x22, x22, #1
	cmp	x22, #CYCLES
	b.lo	2b

	/* 39. */
	mov	x0, #AT_FDCWD
	addr	x1, meta_path
	mov	x2, #A_DISK
	ldr	x3, =META_DISK
	DATA_STEP
	call_kernel mknodat
	mov	w19, #9
	cbnz	x0, data_failed
	mov	x0, #AT_FDCWD
	addr	x1, meta_path
	mov	x2, #O_RDWR
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	cmn	x0, #ENXIO
	b.eq	data_done
	tbnz	x0, #63, data_failed
	DATA_STEP
	call_kernel close
	mov	x0, #AT_FDCWD
	addr	x1, meta_root
	mov	x2, #0755
	DATA_STEP
	call_kernel mkdirat
	cbnz	x0, data_failed
	addr	x0, meta_path
	addr	x1, meta_root
	addr	x2, ext4_name
	mov	x3, #0
	addr	x4, meta_options
	DATA_STEP
	call_kernel mount
	cbnz	x0, data_failed
	DATA_STEP
	bl	lazy_threads
	cbnz	x0, data_failed
	/* It has more free than the one group had that it began with. */
	addr	x0, meta_root
	addr	x1, text
	DATA_STEP
	call_kernel statfs
	cbnz	x0, data_failed
	DATA_STEP
	addr	x9, text
	ldr	x9, [x9, #24]		/* f_bfree */
	mov	x10, #META_GROUP
	cmp	x9, x10
	b.ls	data_failed
	mov	x0, #AT_FDCWD
	addr	x1, data_root
	mov	x2, #0755
	DATA_STEP
	call_kernel mkdirat
	cbnz	x0, data_failed
	addr	x0, meta_root
	addr	x1, data_root
	addr	x2, data_name
	mov	x3, #0
	addr	x4, data_options
	DATA_STEP
	call_kernel mount
	cbnz	x0, data_failed
	mov	x0, #AT_FDCWD
	addr	x1, data_root
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	str_at	x0, data_fd
	/* The kernel looks at the host's disk here, and has the ext4 grow to it when it is to. */
	addr	x1, text
	DATA_STEP
	call_kernel fstatfs
	cbnz	x0, data_failed
	ldr_at	x0, data_fd
	/* The key, which the folder is encrypted with: the same each time the kernel runs. */
	ldr	x1, =ADD_KEY
	addr	x2, add_key
	DATA_STEP
	call_kernel ioctl
	cbnz	x0, data_failed
	addr	x9, add_key
	ldp	x10, x11, [x9, #8]
	addr	x9, policy
	stp	x10, x11, [x9, #8]
	mov	x0, #AT_FDCWD
	addr	x1, data_folder
	mov	x2, #0700
	DATA_STEP
	call_kernel mkdirat
	cmn	x0, #DATA_EEXIST
	b.eq	1f
	cbnz	x0, data_failed
	mov	x0, #AT_FDCWD
	addr	x1, data_folder
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	mov	x22, x0
	ldr	x1, =SET_POLICY
	addr	x2, policy
	DATA_STEP
	call_kernel ioctl
	cbnz	x0, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
1:
	/* What it synced the last time the kernel ran, or what it syncs now for the next. */
	mov	x0, #AT_FDCWD
	addr	x1, kept_path
	mov	x2, #O_RDWR
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	mov	w19, #173
	cmn	x0, #ENOENT
	b.eq	2f
	tbnz	x0, #63, data_failed
	mov	x22, x0
	addr	x1, text
	ldr	x2, =(spare_word_end - spare_word)
	mov	x3, #DATA_KEPT_AT
	DATA_STEP
	call_kernel pread64
	ldr	x9, =(spare_word_end - spare_word)
	cmp	x0, x9
	b.ne	data_failed
	mov	x25, x0
	addr	x1, spare_word
	ldr	x2, =(spare_word_end - spare_word)
	bl	count
	mov	w19, #173
	cmp	x0, #1
	b.ne	data_failed
	addr	x1, survived_line
	ldr	x2, =(survived_line_end - survived_line)
	/* On a host's volume that is full, or nearly, there is another check to do. */
	ldrb_at	w9, given_word
	cmp	w9, #'f'
	b.eq	data_full
	cmp	w9, #'n'
	b.eq	data_near
	b	3f
	/*
	 * Files that are removed when the host ends the kernel, half of them still open. Their host
	 * files are as long as they were then, and empty once the kernel ran again.
	 */
2:	ldrb_at	w9, given_word
	cmp	w9, #'l'
	b.ne	5f
	/* And files with pages that the host was not given yet, by a program that leaves a process with them. */
	addr	x19, unwritten_from_disk
	DATA_STEP
	bl	forked
	mov	w19, #173
	DATA_STEP
	cmp	w0, #0x700
	b.ne	data_failed
	mov	w23, #LEFT_FILES
4:	addr	x0, left_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #LEFT_SIZE
	DATA_STEP
	call_kernel write
	mov	x9, #LEFT_SIZE
	cmp	x0, x9
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	mov	x0, #AT_FDCWD
	addr	x1, left_path
	mov	x2, #0
	DATA_STEP
	call_kernel unlinkat
	cbnz	x0, data_failed
	tbz	w23, #0, 6f
	mov	x0, x22
	call_kernel close
6:	subs	w23, w23, #1
	b.ne	4b
5:	addr	x0, kept_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, spare_word
	ldr	x2, =(spare_word_end - spare_word)
	mov	x3, #DATA_KEPT_AT
	DATA_STEP
	call_kernel pwrite64
	ldr	x9, =(spare_word_end - spare_word)
	cmp	x0, x9
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	addr	x1, synced_line
	ldr	x2, =(synced_line_end - synced_line)
3:	mov	x0, #1
	DATA_STEP
	call_kernel write
	/* The host ends the kernel here: nothing is done that the next one would find half done. */
	ldrb_at	w9, given_word
	cmp	w9, #'e'
	b.eq	7f
	cmp	w9, #'l'
	b.ne	8f
7:	mov	x0, #0
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel ppoll
	b	7b
8:	mov	x0, x22
	DATA_STEP
	call_kernel close

	/* 8 MiB written and read again, which the kernel keeps none of. */
	mov	w19, #172
	DATA_STEP
	bl	disk_pages
	cmp	x0, #0
	b.lt	data_failed
	str_at	x0, disk_before
	DATA_STEP
	bl	free_or_files
	cmp	x0, #0
	b.lt	data_failed
	str_at	x0, free_before
	addr	x9, text
	ldr	x10, =DATA_PLAIN
	mov	x11, #(TEXT_SIZE / 8)
7:	str	x10, [x9], #8
	subs	x11, x11, #1
	b.ne	7b
	addr	x0, big_path
	DATA_STEP
	bl	open_new
	mov	w19, #74
	b.mi	data_failed
	mov	x23, #0
4:	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	mov	x9, #TEXT_SIZE
	cmp	x0, x9
	b.ne	data_failed
	add	x23, x23, #1
	cmp	x23, #DATA_CHUNKS
	b.lo	4b
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	mov	x23, #0
5:	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	lsl	x3, x23, #16
	DATA_STEP
	call_kernel pread64
	mov	w19, #172
	mov	x9, #TEXT_SIZE
	cmp	x0, x9
	b.ne	data_failed
	add	x23, x23, #1
	cmp	x23, #DATA_CHUNKS
	b.lo	5b
	/* All the memory there is, is what the kernel was given, not what the host has. */
	addr	x0, usage
	DATA_STEP
	call_kernel sysinfo
	addr	x9, usage
	ldr	x0, [x9, #32]		/* totalram */
	ldr	w10, [x9, #104]		/* mem_unit */
	mul	x0, x0, x10
	mov	x9, #(8 << 30)		/* the most a kernel is given that runs this program */
	cmp	x0, x9
	b.hi	data_failed
	mov	x25, #TEXT_SIZE
	addr	x1, plain
	mov	x2, #8
	bl	count
	mov	x9, #(TEXT_SIZE / 8)
	cmp	x0, x9
	b.ne	data_failed
	/* Neither the file nor the ext4's file below it has a page in the cache. */
	mov	x0, x22
	DATA_STEP
	bl	cached_pages
	cmp	x0, #0
	b.lt	data_failed
	mov	x20, #0
	mov	x21, x0
	b.ne	counts_failed
	mov	x0, #AT_FDCWD
	addr	x1, big_below_path
	mov	x2, #0
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	mov	x24, x0
	DATA_STEP
	bl	cached_pages
	cmp	x0, #0
	b.lt	data_failed
	mov	x20, #0
	mov	x21, x0
	b.ne	counts_failed
	mov	x0, x24
	DATA_STEP
	call_kernel close
	/* Nor has the disk's cache it, where the ext4 has room for it. */
	DATA_STEP
	bl	disk_pages
	cmp	x0, #0
	b.lt	data_failed
	ldr_at	x20, disk_before
	mov	x21, x0
	sub	x0, x21, x20
	cmp	x0, #DATA_KEPT
	b.gt	counts_failed
	/* Nor is it in memory that is no file's. */
	DATA_STEP
	bl	free_or_files
	cmp	x0, #0
	b.lt	data_failed
	ldr_at	x20, free_before
	mov	x21, x0
	sub	x0, x20, x21
	cmp	x0, #DATA_KEPT
	b.gt	counts_failed
	mov	x0, #1
	addr	x1, kept_none_line
	ldr	x2, =(kept_none_line_end - kept_none_line)
	DATA_STEP
	call_kernel write
	/* /data is as large as the host's disk, not as the ext4 of 128 MiB, and has its room. */
	addr	x0, data_root
	addr	x1, text
	DATA_STEP
	call_kernel statfs
	cbnz	x0, data_failed
	addr	x9, text
	ldp	x10, x0, [x9, #8]	/* f_bsize, f_blocks */
	mul	x10, x10, x0
	mov	x11, #(1 << 30)
	cmp	x10, x11
	b.lo	data_failed
	ldr	x10, [x9, #24]		/* f_bfree */
	cbz	x10, data_failed
	cmp	x10, x0
	b.hi	data_failed
	/* A page of it mapped: what is written there is in the file. */
	mov	x1, #PAGE
	mov	x3, #MAP_SHARED
	DATA_STEP
	bl	map_file
	mov	w19, #173
	b.mi	data_failed
	ldr	x10, =DATA_PLAIN
	ldr	x11, [x0]
	cmp	x11, x10
	b.ne	data_failed
	ldr	x10, =DATA_MARK
	str	x10, [x0, #8]
	mov	x23, x0
	mov	x1, #PAGE
	mov	x2, #4			/* MS_SYNC */
	DATA_STEP
	call_kernel msync
	cbnz	x0, data_failed
	mov	x0, x23
	mov	x1, #PAGE
	DATA_STEP
	call_kernel munmap
	cbnz	x0, data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #16
	mov	x3, #0
	DATA_STEP
	call_kernel pread64
	cmp	x0, #16
	b.ne	data_failed
	ldr	x10, =DATA_MARK
	addr	x9, text
	ldr	x11, [x9, #8]
	cmp	x11, x10
	b.ne	data_failed
	/* All of it mapped and read in order: the host is asked for many pages at a time. */
	DATA_STEP
	bl	data_reads
	mov	w19, #174
	tbnz	x0, #63, data_failed
	mov	x24, x0
	mov	x1, #(DATA_CHUNKS * TEXT_SIZE)
	mov	x3, #MAP_SHARED
	DATA_STEP
	bl	map_file
	b.mi	data_failed
	mov	x23, x0
	mov	x9, #0
	ldr	x10, =DATA_PLAIN
	mov	x12, #(DATA_CHUNKS * TEXT_SIZE)
6:	ldr	x11, [x23, x9]
	cmp	x11, x10
	b.ne	data_failed
	add	x9, x9, #PAGE
	cmp	x9, x12
	b.lo	6b
	mov	x0, x23
	mov	x1, #(DATA_CHUNKS * TEXT_SIZE)
	DATA_STEP
	call_kernel munmap
	cbnz	x0, data_failed
	DATA_STEP
	bl	data_reads
	subs	x0, x0, x24
	b.le	data_failed
	cmp	x0, #(DATA_CHUNKS * TEXT_SIZE / PAGE / 8)
	b.hi	data_failed
	mov	x0, #1
	addr	x1, ahead_line
	ldr	x2, =(ahead_line_end - ahead_line)
	DATA_STEP
	call_kernel write
	/* The host's file of it holds cipher text only. */
	mov	x0, x22
	addr	x1, about_file
	DATA_STEP
	call_kernel fstat
	cbnz	x0, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	ldr_at	x0, about_file+8	/* st_ino */
	DATA_STEP
	bl	contents_path
	addr	x0, host_path
	DATA_STEP
	bl	read_whole
	mov	w19, #172
	b.mi	data_failed
	cbz	x25, data_failed
	addr	x1, plain
	mov	x2, #8
	bl	count
	cbnz	x0, data_failed
	mov	x0, #1
	addr	x1, cipher_line
	ldr	x2, =(cipher_line_end - cipher_line)
	DATA_STEP
	call_kernel write
	/* A file removed leaves its host's file, empty, for the next of the number. */
	addr	x0, gone_data_path
	DATA_STEP
	bl	open_new
	mov	w19, #173
	b.mi	data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #PAGE
	DATA_STEP
	call_kernel write
	cmp	x0, #PAGE
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	mov	x0, x22
	addr	x1, about_file
	DATA_STEP
	call_kernel fstat
	cbnz	x0, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	ldr_at	x0, about_file+8	/* st_ino */
	DATA_STEP
	bl	contents_path
	mov	x0, #AT_FDCWD
	addr	x1, host_path
	addr	x2, about_file
	mov	x3, #0
	DATA_STEP
	call_kernel newfstatat
	cbnz	x0, data_failed
	ldr_at	x9, about_file+STAT_SIZE
	cmp	x9, #PAGE
	b.ne	data_failed
	mov	x0, #AT_FDCWD
	addr	x1, gone_data_path
	mov	x2, #0
	DATA_STEP
	call_kernel unlinkat
	cbnz	x0, data_failed
	ldr_at	x0, data_fd
	DATA_STEP
	call_kernel syncfs
	cbnz	x0, data_failed
	mov	x0, #AT_FDCWD
	addr	x1, host_path
	addr	x2, about_file
	mov	x3, #0
	DATA_STEP
	call_kernel newfstatat
	cbnz	x0, data_failed
	ldr_at	x9, about_file+STAT_SIZE
	cbnz	x9, data_failed
	mov	x0, #1
	addr	x1, reused_line
	ldr	x2, =(reused_line_end - reused_line)
	DATA_STEP
	call_kernel write
	/* A page written far past the end of a file: the host's disk has none of what is between. */
	addr	x0, apart_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #PAGE
	mov	x3, #DATA_APART_AT
	DATA_STEP
	call_kernel pwrite64
	cmp	x0, #PAGE
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #PAGE
	mov	x3, #(DATA_APART_AT / 2)
	DATA_STEP
	call_kernel pread64
	cmp	x0, #PAGE
	b.ne	data_failed
	addr	x1, text
	ldr	x9, [x1]
	ldr	x10, [x1, #(PAGE - 8)]
	orr	x9, x9, x10
	cbnz	x9, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	mov	x0, #1
	addr	x1, apart_line
	ldr	x2, =(apart_line_end - apart_line)
	DATA_STEP
	call_kernel write
	/* A file on the ext4's own disk, whose first block is looked at on that disk. */
	addr	x0, text
	ldr	x1, =DATA_PLAIN
	mov	x2, #(TEXT_SIZE / 8)
1:	str	x1, [x0], #8
	subs	x2, x2, #1
	b.ne	1b
	addr	x0, freed_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	cmp	x0, #TEXT_SIZE
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	str_at	xzr, about_file
	mov	x0, x22
	mov	x1, #1			/* FIBMAP */
	addr	x2, about_file
	DATA_STEP
	call_kernel ioctl
	cbnz	x0, data_failed
	ldr_at	x25, about_file
	cbz	x25, data_failed
	mov	x9, #PAGE
	mul	x25, x25, x9
	mov	x0, x22
	DATA_STEP
	call_kernel close
	mov	x0, #0
	mov	x1, #PAGE
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	DATA_STEP
	call_kernel mmap
	cmp	x0, #0
	b.mi	data_failed
	mov	x23, x0
	mov	x0, #AT_FDCWD		/* past the kernel's own pages of it */
	addr	x1, meta_path
	mov	x2, #0x10000		/* O_DIRECT */
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	cmp	x0, #0
	b.mi	data_failed
	mov	x22, x0
	mov	x1, x23
	mov	x2, #PAGE
	mov	x3, x25
	DATA_STEP
	call_kernel pread64
	cmp	x0, #PAGE
	b.ne	data_failed
	ldr	x0, [x23]
	ldr	x9, =DATA_PLAIN
	cmp	x0, x9
	b.ne	data_failed
	mov	x0, #AT_FDCWD
	addr	x1, freed_path
	mov	x2, #0
	DATA_STEP
	call_kernel unlinkat
	cbnz	x0, data_failed
	call_kernel sync
	/* ext4 tells the disk of it in a thread of its own, soon after the removal is on the disk. */
	mov	w24, #500
7:	mov	x0, x22
	mov	x1, x23
	mov	x2, #PAGE
	mov	x3, x25
	DATA_STEP
	call_kernel pread64
	cmp	x0, #PAGE
	b.ne	data_failed
	ldr	x0, [x23]
	cbz	x0, 8f
	subs	w24, w24, #1
	b.eq	data_failed
	addr	x0, short_sleep
	mov	x1, #0
	call_kernel nanosleep
	b	7b
8:	mov	x0, x22
	call_kernel close
	mov	x0, x23
	mov	x1, #PAGE
	call_kernel munmap
	mov	x0, #1
	addr	x1, freed_line
	ldr	x2, =(freed_line_end - freed_line)
	DATA_STEP
	call_kernel write
	/* How much the kernel has of groups of the disk that nobody used. */
	DATA_STEP
	bl	disk_rest_pages
	cmp	x0, #0
	b.lt	data_failed
	mov	x23, x0
	addr	x7, failure_room
	addr	x1, rest_line
	ldr	x2, =(rest_line_end - rest_line)
	bl	copy
	mov	x0, x23
	bl	hex
	mov	w9, #'\n'
	strb	w9, [x7], #1
	addr	x1, failure_room
	sub	x2, x7, x1
	mov	x0, #1
	call_kernel write
	/*
	 * A file is cut, and has fs-verity keep a tree of it at once: the tree goes where the part was
	 * that was cut off, and the host's file is cut there some time after the file. The file reads
	 * whole then.
	 */
	mov	w24, #VERITY_ROUNDS
1:	addr	x0, tree_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	w23, #VERITY_CHUNKS
2:	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	cmp	x0, #TEXT_SIZE
	b.ne	data_failed
	subs	w23, w23, #1
	b.ne	2b
	mov	x0, x22
	DATA_STEP
	call_kernel close
	addr	x0, tree_path
	mov	x1, #(VERITY_CHUNKS / 2 * TEXT_SIZE)
	DATA_STEP
	call_kernel truncate
	cbnz	x0, data_failed
	mov	x0, #AT_FDCWD
	addr	x1, tree_path
	mov	x2, #0
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	mov	x22, x0
	ldr	x1, =ENABLE_VERITY
	addr	x2, tree_wanted
	DATA_STEP
	call_kernel ioctl
	cbnz	x0, data_failed
	/* It is not cut from now on. */
	addr	x0, tree_path
	mov	x1, #PAGE
	DATA_STEP
	call_kernel truncate
	cmn	x0, #EPERM
	b.ne	data_failed
3:	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel read
	tbnz	x0, #63, data_failed
	cbnz	x0, 3b
	mov	x0, x22
	DATA_STEP
	call_kernel close
	mov	x0, #AT_FDCWD
	addr	x1, tree_path
	mov	x2, #0
	DATA_STEP
	call_kernel unlinkat
	cbnz	x0, data_failed
	subs	w24, w24, #1
	b.ne	1b
	/* A hole up to the end of a file takes what the last page has before the end too. */
	addr	x0, tree_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, spare_word
	ldr	x2, =(spare_word_end - spare_word)
	mov	x3, #PAGE
	DATA_STEP
	call_kernel pwrite64
	ldr	x9, =(spare_word_end - spare_word)
	cmp	x0, x9
	b.ne	data_failed
	mov	x0, x22
	mov	x1, #3			/* PUNCH_HOLE | KEEP_SIZE */
	mov	x2, #PAGE
	mov	x3, #PAGE
	DATA_STEP
	call_kernel fallocate
	cbnz	x0, data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	mov	x3, #PAGE
	DATA_STEP
	call_kernel pread64
	cmp	x0, #8
	b.ne	data_failed
	addr	x9, text
	ldr	x0, [x9]
	DATA_STEP
	cbnz	x0, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	mov	x0, #AT_FDCWD
	addr	x1, tree_path
	mov	x2, #0
	DATA_STEP
	call_kernel unlinkat
	cbnz	x0, data_failed
	/* The host's file of this one is longer, as a crash leaves it: whoever started the kernel looks. */
	mov	x0, #AT_FDCWD
	addr	x1, longer_path
	mov	x2, #0
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	mov	x22, x0
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel read
	cmp	x0, #LONGER_SIZE
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	/* Where the tree of this one is cannot be read: it is no file without a tree. */
	mov	x0, #AT_FDCWD
	addr	x1, broken_path
	mov	x2, #0
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	cmn	x0, #DATA_EUCLEAN
	b.ne	data_failed
	/* A checkpoint, by a program that mounts /data anew: nothing of it is open here. */
	ldr_at	x0, data_fd
	DATA_STEP
	call_kernel close
	addr	x19, checkpoint_from_disk
	bl	forked
	mov	w19, #9
	DATA_STEP
	cmp	w0, #0x700
	b.ne	data_failed
	mov	x0, #AT_FDCWD
	addr	x1, data_root
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	str_at	x0, data_fd
	/* The ext4 forgot the key as it was unmounted. */
	ldr	x1, =ADD_KEY
	addr	x2, add_key
	DATA_STEP
	call_kernel ioctl
	cbnz	x0, data_failed
data_done:
	b	checks_40

	/* The number in w22 of a folder, as four letters in its path, which x1 then is. */
full_name:
	addr	x9, full_number
	mov	w10, w22
	mov	x11, #3
1:	and	w12, w10, #15
	add	w12, w12, #'a'
	strb	w12, [x9, x11]
	lsr	w10, w10, #4
	subs	x11, x11, #1
	b.pl	1b
	addr	x1, full_path
	ret

	/* What it synced earlier is there. Folders are made until there is no room for one. */
data_full:
	mov	x0, #1
	DATA_STEP
	call_kernel write
	mov	x0, x22			/* close */
	DATA_STEP
	call_kernel close
	mov	w22, #0
1:	bl	full_name
	mov	x0, #AT_FDCWD
	mov	x2, #0700
	DATA_STEP
	call_kernel mkdirat
	cmn	x0, #DATA_ENOSPC
	b.eq	2f
	cbnz	x0, data_failed
	add	w22, w22, #1
	cmp	w22, #FULL_MOST
	b.lo	1b
	DATA_STEP
	b	data_failed
	/* The first one that found no room went beside the disk. */
2:	DATA_STEP
	cbz	w22, data_failed
	/* Each can be taken away on the full volume. */
3:	sub	w22, w22, #1
	bl	full_name
	mov	x0, #AT_FDCWD		/* rmdir */
	mov	x2, #0x200		/* AT_REMOVEDIR */
	DATA_STEP
	call_kernel unlinkat
	cbnz	x0, data_failed
	cbnz	w22, 3b
	/* And the ext4 can write all it changed to its place. */
	ldr_at	x0, data_fd
	DATA_STEP
	call_kernel syncfs
	cbnz	x0, data_failed
	mov	x0, #1
	addr	x1, full_line
	ldr	x2, =(full_line_end - full_line)
	call_kernel write
	/* It ends as a system that powers off does, which waits for nothing on the full volume. */
	ldr_at	x0, data_fd		/* close */
	DATA_STEP
	call_kernel close
	addr	x0, data_root		/* umount2 */
	mov	x1, #0
	DATA_STEP
	call_kernel umount2
	cbnz	x0, data_failed
	addr	x0, meta_root		/* umount2 */
	mov	x1, #0
	DATA_STEP
	call_kernel umount2
	cbnz	x0, data_failed
	mov	x0, #1
	addr	x1, full_end_line
	ldr	x2, =(full_end_line_end - full_end_line)
	call_kernel write
	mov	w19, #8
	b	failed

	/* What it synced earlier is there. A file is written until there is no room for more. */
data_near:
	mov	x0, #1
	DATA_STEP
	call_kernel write
	mov	x0, x22			/* close */
	DATA_STEP
	call_kernel close
	/* Each page of what the files get holds something. */
	addr	x9, text
	mov	w10, #(TEXT_SIZE / PAGE)
	mov	x11, #-1
1:	str	x11, [x9, #(PAGE / 2)]
	add	x9, x9, #PAGE
	subs	w10, w10, #1
	b.ne	1b
	/*
	 * A file on the ext4's own disk lets go of its blocks one at a time, every other one first. The
	 * host's volume has the room of them all then, also where it keeps that of 64 KiB together. The
	 * same of a file of /data, whose holes the host's file of it has.
	 */
pieces_again:
	addr	x0, freed_path
	ldr_at	w9, pieces_round
	cbz	w9, 1f
	addr	x0, parts_path
1:	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x23, #0
1:	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	cmp	x0, #TEXT_SIZE
	b.ne	data_failed
	add	x23, x23, x0
	cmp	x23, #PIECES_SIZE
	b.lo	1b
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	ldr_at	x0, data_fd		/* fstatfs, which asks the host */
	addr	x1, text
	DATA_STEP
	call_kernel fstatfs
	cbnz	x0, data_failed
	addr	x9, text
	ldr	x25, [x9, #24]		/* f_bfree */
	add	x25, x25, #PIECES_BACK
	mov	x24, #0
2:	mov	x23, x24
3:	mov	x0, x22
	mov	x1, #3			/* PUNCH_HOLE | KEEP_SIZE */
	mov	x2, x23
	mov	x3, #PAGE
	DATA_STEP
	call_kernel fallocate
	cbnz	x0, data_failed
	add	x23, x23, #(2 * PAGE)
	cmp	x23, #PIECES_SIZE
	b.lo	3b
	call_kernel sync
	add	x24, x24, #PAGE
	cmp	x24, #(2 * PAGE)
	b.lo	2b
	/* ext4 tells the disk of it in a thread of its own, soon after it is on the disk. */
	mov	w24, #500
4:	ldr_at	x0, data_fd
	addr	x1, text
	DATA_STEP
	call_kernel fstatfs
	cbnz	x0, data_failed
	addr	x9, text
	ldr	x0, [x9, #24]
	cmp	x0, x25
	b.hs	5f
	subs	w24, w24, #1
	b.eq	data_failed
	addr	x0, short_sleep
	mov	x1, #0
	call_kernel nanosleep
	b	4b
5:	mov	x0, x22
	DATA_STEP
	call_kernel close
	mov	x0, #1
	addr	x1, pieces_line
	ldr	x2, =(pieces_line_end - pieces_line)
	ldr_at	w9, pieces_round
	cbz	w9, 1f
	addr	x1, holes_line
	ldr	x2, =(holes_line_end - holes_line)
1:	call_kernel write
	ldr_at	w9, pieces_round
	add	w9, w9, #1
	str_at	w9, pieces_round
	cmp	w9, #1
	b.eq	pieces_again
	/*
	 * A child has the kernel look again and again whether such a part of a file is empty, while a
	 * page of it is written through a mapping: what is written there stays.
	 */
	addr	x0, parts_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	cmp	x0, #TEXT_SIZE
	b.ne	data_failed
	mov	x0, x22
	mov	x1, #3			/* PUNCH_HOLE | KEEP_SIZE */
	mov	x2, #0
	mov	x3, #TEXT_SIZE
	DATA_STEP
	call_kernel fallocate
	cbnz	x0, data_failed
	mov	x0, #SIGCHLD		/* fork */
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	DATA_STEP
	call_kernel clone
	tbnz	x0, #63, data_failed
	cbnz	x0, 2f
1:	mov	x0, x22
	mov	x1, #3
	mov	x2, #PAGE
	mov	x3, #PAGE
	call_kernel fallocate
	cbz	x0, 1b
	mov	x0, #1
	call_kernel exit
2:	mov	x24, x0
	mov	x23, #HOLES_WRITTEN
3:	mov	x0, x22
	mov	x1, #3
	mov	x2, #0
	mov	x3, #PAGE
	DATA_STEP
	call_kernel fallocate
	cbnz	x0, data_failed
	mov	x1, #PAGE
	mov	x3, #MAP_SHARED
	DATA_STEP
	bl	map_file
	b.mi	data_failed
	str	x23, [x0]
	mov	x1, #PAGE
	DATA_STEP
	call_kernel munmap
	cbnz	x0, data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #8
	mov	x3, #0
	DATA_STEP
	call_kernel pread64
	cmp	x0, #8
	b.ne	data_failed
	addr	x9, text
	ldr	x0, [x9]
	DATA_STEP
	cmp	x0, x23
	b.ne	data_failed
	subs	x23, x23, #1
	b.ne	3b
	mov	x0, x24
	mov	x1, #SIGKILL
	DATA_STEP
	call_kernel kill
	cbnz	x0, data_failed
	mov	x0, x24
	addr	x1, child_status
	mov	x2, #0
	mov	x3, #0
	DATA_STEP
	call_kernel wait4
	cmp	x0, x24
	b.ne	data_failed
	ldr_at	w0, child_status
	DATA_STEP
	cmp	w0, #SIGKILL		/* no call of its failed before */
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	/*
	 * The first half of each of these files is a hole, and then the second is cut off. The host's volume
	 * has the room of them all then. It is asked before the holes: a host has their room back at once
	 * or, where it keeps 64 KiB together, with the cuts.
	 */
	mov	w23, #0
1:	add	w9, w23, #'0'
	strb_at	w9, parts_number
	addr	x0, parts_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	cmp	x0, #TEXT_SIZE
	b.ne	data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	add	w23, w23, #1
	cmp	w23, #CUT_FILES
	b.lo	1b
	call_kernel sync
	ldr_at	x0, data_fd		/* fstatfs, which asks the host */
	addr	x1, text
	DATA_STEP
	call_kernel fstatfs
	cbnz	x0, data_failed
	addr	x9, text
	ldr	x25, [x9, #24]		/* f_bfree */
	add	x25, x25, #CUT_BACK
	mov	w23, #0
1:	add	w9, w23, #'0'
	strb_at	w9, parts_number
	mov	x0, #AT_FDCWD
	addr	x1, parts_path
	mov	x2, #O_RDWR
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	mov	x22, x0
	mov	x0, x22
	mov	x1, #3			/* PUNCH_HOLE | KEEP_SIZE */
	mov	x2, #0
	mov	x3, #(TEXT_SIZE / 2)
	DATA_STEP
	call_kernel fallocate
	cbnz	x0, data_failed
	mov	x0, x22
	DATA_STEP
	call_kernel close
	add	w23, w23, #1
	cmp	w23, #CUT_FILES
	b.lo	1b
	call_kernel sync
2:	sub	w23, w23, #1
	add	w9, w23, #'0'
	strb_at	w9, parts_number
	addr	x0, parts_path
	mov	x1, #(TEXT_SIZE / 2)
	DATA_STEP
	call_kernel truncate
	cbnz	x0, data_failed
	cbnz	w23, 2b
	/* The host's files are cut in a thread of the kernel's, once ext4's disk has the lengths. */
	mov	w24, #500
4:	ldr_at	x0, data_fd
	addr	x1, text
	DATA_STEP
	call_kernel fstatfs
	cbnz	x0, data_failed
	addr	x9, text
	ldr	x0, [x9, #24]
	cmp	x0, x25
	b.hs	5f
	subs	w24, w24, #1
	b.eq	data_failed
	addr	x0, short_sleep
	mov	x1, #0
	call_kernel nanosleep
	b	4b
5:	mov	x0, #1
	addr	x1, halves_line
	ldr	x2, =(halves_line_end - halves_line)
	call_kernel write
	/* A checkpoint that finds no room, by a program that mounts /data anew. */
	ldr_at	x0, data_fd
	DATA_STEP
	call_kernel close
	addr	x19, full_checkpoint_from_disk
	bl	forked
	mov	w19, #9
	DATA_STEP
	cmp	w0, #0x700
	b.ne	data_failed
	mov	x0, #AT_FDCWD
	addr	x1, data_root
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	DATA_STEP
	call_kernel openat
	tbnz	x0, #63, data_failed
	str_at	x0, data_fd
	addr	x0, near_path
	DATA_STEP
	bl	open_new
	b.mi	data_failed
	mov	x23, #0
1:	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	DATA_STEP
	call_kernel write
	cmn	x0, #DATA_ENOSPC
	b.eq	2f
	cmp	x0, #0
	b.le	data_failed
	add	x23, x23, x0
	ldr	x9, =NEAR_MOST
	cmp	x23, x9
	b.lo	1b
	DATA_STEP
	b	data_failed
2:	mov	x0, x23
	DATA_STEP
	cmp	x23, #TEXT_SIZE
	b.lo	data_failed
	/* What the file has room for takes none, however little is left. */
	mov	x0, x22
	mov	x1, #0
	mov	x2, #0
	mov	x3, #TEXT_SIZE
	DATA_STEP
	call_kernel fallocate
	cbnz	x0, data_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #TEXT_SIZE
	mov	x3, #0
	DATA_STEP
	call_kernel pwrite64
	cmp	x0, #TEXT_SIZE
	b.ne	data_failed
	/* Room beyond that is refused when it is asked for, not when it is written. */
	mov	x0, x22
	mov	x1, #1			/* KEEP_SIZE */
	mov	x2, #NEAR_BEYOND
	mov	x3, #(1 << 20)
	DATA_STEP
	call_kernel fallocate
	cmn	x0, #DATA_ENOSPC
	b.ne	data_failed
	/* The file stays, so the host's volume shows what the guest left of it. */
	mov	x0, x22
	DATA_STEP
	call_kernel fsync
	cbnz	x0, data_failed
	ldr_at	x0, data_fd
	DATA_STEP
	call_kernel syncfs
	cbnz	x0, data_failed
	mov	x0, #1
	addr	x1, near_line
	ldr	x2, =(near_line_end - near_line)
	call_kernel write
	mov	w19, #9
	b	failed

/*
 * The thirty-ninth check failed: it says at which line of this file, and what the call there
 * returned (x0), then fails with the status in w19.
 */
data_failed:
	mov	x21, x0
	addr	x7, failure_room
	addr	x1, data_failure
	ldr	x2, =(data_failure_end - data_failure)
	bl	copy
	ldr_at	w0, data_step
	bl	hex
	addr	x1, f_data_returned
	ldr	x2, =(f_data_returned_end - f_data_returned)
	bl	copy
	neg	x0, x21
	bl	hex
	mov	w9, #'\n'
	strb	w9, [x7], #1
	addr	x1, failure_room
	sub	x2, x7, x1
	mov	x0, #1
	call_kernel write
	b	failed

/*
 * What was counted moved too far or not far enough from x20 to x21: it says the line of this file
 * and both numbers, then fails with the code in w19.
 */
counts_failed:
	addr	x7, failure_room
	addr	x1, counts_failure
	ldr	x2, =(counts_failure_end - counts_failure)
	bl	copy
	ldr_at	w0, data_step
	bl	hex
	addr	x1, counts_first
	ldr	x2, =(counts_first_end - counts_first)
	bl	copy
	mov	x0, x20
	bl	hex
	addr	x1, counts_then
	ldr	x2, =(counts_then_end - counts_then)
	bl	copy
	mov	x0, x21
	bl	hex
	mov	w9, #'\n'
	strb	w9, [x7], #1
	addr	x1, failure_room
	sub	x2, x7, x1
	mov	x0, #1
	call_kernel write
	b	failed

/*
 * How many times hosted_data has read from the host's files, as /proc/self/mountstats says, in
 * x0; negative when it does not say. Leaves what it read in text, and its length in x25.
 */
data_reads:
	addr	x0, mountstats_path
	addr	x14, reads_word
	ldr	x11, =(reads_word_end - reads_word)
/* The number after the x11 bytes at x14 in the file named at x0. */
number_after:
	stp	x29, x30, [sp, #-16]!
	bl	read_whole
	ldp	x29, x30, [sp], #16
	b.mi	3f
/* The same in the x25 bytes read into text already. */
number_in_text:
	addr	x9, text
	add	x10, x9, x25		/* the end of what was read */
	sub	x12, x10, x11		/* the last place the word can start */
1:	cmp	x9, x12
	b.hi	3f
	mov	x13, #0
2:	cmp	x13, x11
	b.eq	4f
	ldrb	w15, [x9, x13]
	ldrb	w0, [x14, x13]
	cmp	w15, w0
	b.ne	6f
	add	x13, x13, #1
	b	2b
6:	add	x9, x9, #1
	b	1b
	/* The number after the word. */
4:	add	x9, x9, x11
	mov	x0, #0
	mov	x15, #10
5:	cmp	x9, x10
	b.hs	7f
	ldrb	w13, [x9]
	sub	w13, w13, #'0'
	cmp	w13, #9
	b.hi	7f
	madd	x0, x0, x15, x13
	add	x9, x9, #1
	b	5b
3:	mov	x0, #-1
7:	ret

/*
 * How many pages of the file open at x0 are in the kernel's cache, in x0, or the error. The file's
 * own count, whatever the kernel does with other files and with disks meanwhile.
 */
cached_pages:
	addr	x1, whole_file
	addr	x2, in_cache
	mov	x3, #0
	call_kernel cachestat
	cbnz	x0, 1f
	ldr_at	x0, in_cache
1:	ret

/* How many pages of the data's disk after its first DISK_FIRST bytes are there, the same way. */
disk_rest_pages:
	mov	x4, #DISK_FIRST
	mov	x5, #0
	b	1f
/* And of those first bytes. */
disk_pages:
	mov	x4, #0
	mov	x5, #DISK_FIRST
1:	stp	x29, x30, [sp, #-16]!
	mov	x0, #AT_FDCWD
	addr	x1, meta_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 1f
	str	x0, [sp, #-16]!
	addr	x10, whole_file
	stp	x4, x5, [x10]
	bl	cached_pages
	addr	x10, whole_file
	stp	xzr, xzr, [x10]
	ldr	x9, [sp]
	str	x0, [sp]
	mov	x0, x9
	call_kernel close
	ldr	x0, [sp], #16
1:	ldp	x29, x30, [sp], #16
	ret

/* Whether a thread of the kernel's has the name in lazy_name: 1 or 0 in x0, or an error. */
lazy_threads:
	stp	x29, x30, [sp, #-48]!
	stp	x20, x21, [sp, #16]
	stp	x22, x23, [sp, #32]
	mov	x0, #AT_FDCWD
	addr	x1, proc_folder
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 7f
	mov	x20, x0
1:	mov	x0, x20
	addr	x1, text
	mov	x2, #TEXT_SIZE
	call_kernel getdents64
	cmp	x0, #0
	b.le	6f
	addr	x21, text
	add	x22, x21, x0
2:	cmp	x21, x22
	b.hs	1b
	mov	x23, x21
	ldrh	w9, [x21, #16]		/* d_reclen */
	add	x21, x21, x9
	ldrb	w9, [x23, #19]		/* d_name */
	sub	w9, w9, #'0'
	cmp	w9, #9
	b.hi	2b
	addr	x7, host_path
	addr	x1, proc_folder
	mov	x2, #6
	bl	copy
	add	x1, x23, #19
3:	ldrb	w9, [x1], #1
	cbz	w9, 4f
	strb	w9, [x7], #1
	b	3b
4:	addr	x1, comm_file
	mov	x2, #6
	bl	copy
	mov	x0, #AT_FDCWD
	addr	x1, host_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 2b		/* it ended meanwhile */
	mov	x23, x0
	addr	x1, hex_room
	mov	x2, #12
	call_kernel read
	mov	x5, x0
	mov	x0, x23
	call_kernel close
	cmp	x5, #12
	b.ne	2b
	addr	x1, hex_room
	addr	x2, lazy_name
	ldr	x9, [x1]
	ldr	x10, [x2]
	cmp	x9, x10
	b.ne	2b
	ldr	w9, [x1, #8]
	ldr	w10, [x2, #8]
	cmp	w9, w10
	b.ne	2b
	mov	x0, #1
6:	mov	x21, x0
	mov	x0, x20
	call_kernel close
	mov	x0, x21
7:	ldp	x20, x21, [sp, #16]
	ldp	x22, x23, [sp, #32]
	ldp	x29, x30, [sp], #48
	ret

/*
 * How many pages the kernel has free or in the cache of files and disks, in x0; negative when it
 * does not say. It falls by what the kernel has in memory for anything else, and not when a file or
 * a disk is read. What is free is every page its allocator was given less every page it handed
 * out: nr_free_pages leaves out the free pages on the processors' own lists, and those that are
 * off the lists while the host is told of them, so it falls for a moment by as much as all of
 * them. All of it is of one reading of the kernel's own counts: the free memory that sysinfo() and
 * /proc/meminfo say is the host's. Leaves what it read in text, and its length in x25.
 */
free_or_files:
	stp	x29, x30, [sp, #-16]!
	addr	x0, vmstat_path
	addr	x14, taken_word
	ldr	x11, =(taken_word_end - taken_word)
	bl	number_after
	cmp	x0, #0
	b.lt	1f
	str	x0, [sp, #-16]!
	addr	x14, freed_word
	ldr	x11, =(freed_word_end - freed_word)
	bl	number_in_text
	ldr	x9, [sp], #16
	cmp	x0, #0
	b.lt	1f
	sub	x0, x0, x9
	str	x0, [sp, #-16]!
	addr	x14, file_pages_word
	ldr	x11, =(file_pages_word_end - file_pages_word)
	bl	number_in_text
	ldr	x9, [sp], #16
	cmp	x0, #0
	b.lt	1f
	add	x0, x0, x9
1:	ldp	x29, x30, [sp], #16
	ret

/* The path in host_path of the host's file that holds what the file of inode x0 holds. */
contents_path:
	stp	x29, x30, [sp, #-16]!
	mov	x12, x0
	addr	x7, host_path
	addr	x1, contents_dir
1:	ldrb	w2, [x1], #1
	cbz	w2, 2f
	strb	w2, [x7], #1
	b	1b
2:	lsr	x0, x12, #12
	bl	hex
	mov	w2, #'/'
	strb	w2, [x7], #1
	mov	x0, x12
	bl	hex
	strb	wzr, [x7]
	ldp	x29, x30, [sp], #16
	ret

	.section .rodata
f_data_returned:
	.ascii	" of init_arm64.S, the call there returning minus 0x"
f_data_returned_end:
counts_failure:
	.ascii	"init: failed at line 0x"
counts_failure_end:
counts_first:
	.ascii	" of init_arm64.S, which counted 0x"
counts_first_end:
counts_then:
	.ascii	" and then 0x"
counts_then_end:
	.text
/*
 * The forty-third check's event (sample_event in the data) is used as it is, with these
 * defines: ARM64's numbers for the registers it samples.
 */
#define SAMPLE_EVENT_SIZE	96
#define SAMPLE_REGS_AND_STACK	0x3000	/* PERF_SAMPLE_REGS_USER, PERF_SAMPLE_STACK_USER */
/* x24, the link register, sp and pc, by ARM64's numbers for them (24, 30, 31, 32). */
#define SAMPLED_REGISTERS	0x1c1000000
#define SAMPLE_STACK		64
/* The header, the registers' kind, four registers, the stack's size, the stack, its use. */
#define SAMPLE_SIZE		(16 + 4 * 8 + 8 + SAMPLE_STACK + 8)
#define SAMPLE_STACK_AT		56
#define PERF_RECORD_SAMPLE	9
#define REGS_ABI_64		2
#define MMAP_DATA_HEAD		1024
/* The forty-seventh and forty-eighth checks: what a debugger asks, and what it is told. */
#define G_PEEKDATA		2
#define G_GETSIGINFO		0x4202
#define G_TRAP_HWBKPT		4
/*
 * A register of struct user_hwdebug_state's: on, for user code (EL0), and for the four bytes at
 * its address. A watchpoint also says it is for stores (2 in bits 3-4); a breakpoint is for
 * instructions (0 there).
 */
#define G_WATCH_STORE_4		0x1f5
#define G_BREAK_RUN		0x1e5
#define G_OFF			0x1f4	/* as G_WATCH_STORE_4, and not on yet */
/* dbg_info, and its padding, then the first of dbg_regs: what a set of one register writes. */
#define G_ONE_REGISTER		24
#define G_ALL_REGISTERS		(8 + 16 * 16)

/* The address and the length of the bytes from one label to another. */
.macro	g_bytes at, len, from, to
	addr	\at, \from
	addr	\len, \to
	sub	\len, \len, \at
.endm

	.text
	.balign	4
checks_40:
	mov	w9, #40
	str_at	w9, check_now
	/*
	 * 40. Two threads, each on a processor of its own, each have the kernel interrupt the other's
	 * processor and wait until it answered. The kernel waits with interrupts on, so each answers
	 * the other while it waits. The checks from here on use the status numbers of the first ones
	 * again, as there are no more, and say which check failed before they end (check_failed).
	 */
	ldr_at	x0, cpus
	neg	x9, x0
	and	x9, x0, x9		/* the lowest processor the program may run on */
	str_at	x9, first_cpu
	eor	x0, x0, x9
	cbz	x0, 9f			/* one processor: nobody to interrupt */
	neg	x9, x0
	and	x9, x0, x9
	str_at	x9, second_cpu
	mov	x0, #MEMBARRIER_REGISTER
	mov	x1, #0
	mov	x2, #0
	call_kernel membarrier
	mov	w19, #9
	cbnz	x0, check_failed
	ldr	x0, =CLONE_THREADS
	addr	x1, stacks+2*THREAD_STACK
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, barrier_thread
	mov	w19, #10
	tbnz	x0, #63, check_failed
	addr	x2, first_cpu
	bl	barriers
	mov	w19, #11
	cbnz	x0, check_failed
	addr	x21, barrier_done
1:	ldar	w9, [x21]
	cbnz	w9, 2f
	call_kernel sched_yield
	b	1b
2:	mov	w19, #12
	cmp	w9, #1
	b.ne	check_failed
9:
	mov	w9, #41
	str_at	w9, check_now
	/*
	 * 41. Both threads on one processor. The sleeper has the highest priority, so it runs as soon
	 * as it wakes, and the other is in the kernel then, filling its gigabyte.
	 */
	mov	x0, #0
	mov	x1, #8
	addr	x2, first_cpu
	call_kernel sched_setaffinity
	mov	w19, #13
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, zero_path
	mov	x2, #A_CHARACTER_DEVICE
	mov	x3, #ZERO_DEVICE
	call_kernel mknodat
	mov	w19, #14
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD		/* to read */
	addr	x1, zero_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #15
	tbnz	x0, #63, check_failed
	mov	x22, x0
	mov	x0, #0
	mov	x1, #FILL_PIECE
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #16
	cmn	x0, #4095
	b.hs	check_failed
	mov	x23, x0
	/* Every page is there before the filling starts, and every piece is the same mapping. */
	mov	x9, #0
	mov	w10, #1
	mov	x11, #FILL_PIECE
1:	strb	w10, [x23, x9]
	add	x9, x9, #PAGE
	cmp	x9, x11
	b.lo	1b
	addr	x9, pieces
	mov	x10, #0
2:	stp	x23, x11, [x9], #16
	add	x10, x10, #1
	cmp	x10, #FILL_PIECES
	b.lo	2b
	ldr	x0, =CLONE_THREADS
	addr	x1, stacks+3*THREAD_STACK
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, sleeper
	mov	w19, #17
	tbnz	x0, #63, check_failed
	addr	x21, sleeper_ready
3:	ldar	w9, [x21]
	cbnz	w9, 4f
	call_kernel sched_yield
	b	3b
4:	mov	x0, x22
	addr	x1, pieces
	mov	x2, #FILL_PIECES
	call_kernel readv
	mov	x24, x0
	addr	x1, ended
	bl	now
	mov	w19, #18
	mov	x9, #(FILL_PIECE * FILL_PIECES)
	cmp	x24, x9
	b.ne	check_failed
	addr	x21, woke
5:	ldar	w9, [x21]
	cbnz	w9, 6f
	call_kernel sched_yield
	b	5b
6:	mov	w19, #19
	cmp	w9, #1
	b.ne	check_failed
	/* The sleeper woke before the filling ended. */
	mov	w19, #20
	ldr_at	x9, woke_at
	ldr_at	x10, ended
	cmp	x9, x10
	b.lt	7f
	b.gt	check_failed
	ldr_at	x9, woke_at+8
	ldr_at	x10, ended+8
	cmp	x9, x10
	b.ge	check_failed
7:	mov	x0, x23
	mov	x1, #FILL_PIECE
	call_kernel munmap
	mov	x0, x22
	call_kernel close
	mov	x0, #0			/* every processor again */
	mov	x1, #8
	addr	x2, cpus
	call_kernel sched_setaffinity
	mov	w19, #21
	cbnz	x0, check_failed

	mov	w9, #42
	str_at	w9, check_now
	/*
	 * 42. The waiter's line, written here as it has to read: its call (98, futex, by ARM64's
	 * numbers), the call's six arguments, its stack pointer and the instruction after the call.
	 * It is read until the waiter waits; before, it says the waiter runs.
	 */
	ldr	x0, =CLONE_THREADS
	addr	x1, stacks+4*THREAD_STACK
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, waiter
	mov	w19, #22
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x7, syscall_path
	g_bytes	x1, x2, proc_prefix, proc_prefix_end
	bl	copy
	mov	x0, x22
	mov	x1, #10
	bl	put_number
	g_bytes	x1, x2, syscall_suffix, syscall_suffix_end
	bl	copy
	addr	x7, expected_line
	g_bytes	x1, x2, g_futex_number, g_futex_number_end
	bl	copy
	addr	x0, waiter_word
	bl	put_hex
	g_bytes	x1, x2, futex_rest, futex_rest_end
	bl	copy
	addr	x0, stacks+4*THREAD_STACK-16
	bl	put_hex
	mov	w9, #' '
	strb	w9, [x7], #1
	adr	x0, waited
	bl	put_hex
	mov	w9, #'\n'
	strb	w9, [x7], #1
	addr	x9, expected_line
	sub	x23, x7, x9
5:	addr	x0, syscall_path
	bl	read_whole
	mov	w19, #23
	b.mi	check_failed
	ldrb_at	w9, text
	cmp	w9, #'9'
	b.eq	6f
	call_kernel sched_yield
	b	5b
6:	mov	w19, #24
	cmp	x25, x23
	b.ne	check_failed
	addr	x9, text
	addr	x10, expected_line
	mov	x11, #0
1:	ldrb	w12, [x9, x11]
	ldrb	w13, [x10, x11]
	cmp	w12, w13
	b.ne	check_failed
	add	x11, x11, #1
	cmp	x11, x23
	b.lo	1b
	addr	x0, waiter_word
	mov	w9, #1
	stlr	w9, [x0]
	mov	x1, #(FUTEX_WAKE | FUTEX_PRIVATE)
	mov	x2, #1
	call_kernel futex
	addr	x21, waiter_done
7:	ldar	w9, [x21]
	cbnz	w9, 8f
	call_kernel sched_yield
	b	7b
8:

	mov	w9, #43
	str_at	w9, check_now
	/*
	 * 43. The probe has its sample written to a ring of pages that the program maps: a header,
	 * the registers' kind and four registers, then the size of the stack taken, the stack and
	 * how much of it there was. ARM64's registers come in the order of their numbers: x24,
	 * the link register, sp and pc. A call on ARM64 leaves the address it returns to in the link
	 * register, not on the stack, so the sample's link register is that address. The stack holds
	 * a frame record that the program puts there itself before the call, and the sample has it.
	 */
	ldr_at	w9, probe_event
	str_at	w9, sample_event
	addr	x9, own_path
	str_at	x9, sample_event+56
	adr	x0, sampled
	bl	in_file
	mov	w19, #25
	tbnz	x0, #63, check_failed
	str_at	x0, sample_event+64
	addr	x0, sample_event
	mov	x1, #0			/* this thread, on any processor */
	mov	x2, #-1
	mov	x3, #-1
	mov	x4, #0
	call_kernel perf_event_open
	mov	w19, #26
	tbnz	x0, #63, check_failed
	mov	x22, x0
	mov	x0, #0
	mov	x1, #(2 * PAGE)
	mov	x2, #READ_WRITE
	mov	x3, #MAP_SHARED
	mov	x4, x22
	mov	x5, #0
	call_kernel mmap
	mov	w19, #27
	cmn	x0, #4095
	b.hs	check_failed
	mov	x23, x0
	ldr	x24, =VALUE
	adr	x9, sampled_return
	stp	x29, x9, [sp, #-16]!
	mov	x25, sp
	bl	sampled
sampled_return:
	mov	w19, #28
	ldr	x9, [x23, #MMAP_DATA_HEAD]
	cmp	x9, #SAMPLE_SIZE
	b.lo	check_failed
	add	x10, x23, #PAGE
	ldr	w9, [x10]
	cmp	w9, #PERF_RECORD_SAMPLE
	b.ne	check_failed
	ldrh	w9, [x10, #6]
	cmp	w9, #SAMPLE_SIZE
	b.ne	check_failed
	mov	w19, #29
	ldr	x9, [x10, #8]
	cmp	x9, #REGS_ABI_64
	b.ne	check_failed
	ldr	x9, [x10, #32]		/* sp */
	cmp	x9, x25
	b.ne	check_failed
	mov	w19, #30
	ldr	x9, [x10, #40]		/* pc */
	adr	x11, sampled
	cmp	x9, x11
	b.ne	check_failed
	ldr	x9, [x10, #16]		/* x24 */
	ldr	x11, =VALUE
	cmp	x9, x11
	b.ne	check_failed
	mov	w19, #31
	ldr	x9, [x10, #24]		/* the link register */
	adr	x11, sampled_return
	cmp	x9, x11
	b.ne	check_failed
	ldr	x9, [x10, #(SAMPLE_STACK_AT - 8)]
	cmp	x9, #SAMPLE_STACK
	b.ne	check_failed
	ldp	x9, x11, [x10, #SAMPLE_STACK_AT]
	ldp	x12, x13, [x25]
	cmp	x9, x12
	b.ne	check_failed
	cmp	x11, x13
	b.ne	check_failed
	add	sp, sp, #16
	mov	x0, x23
	mov	x1, #(2 * PAGE)
	call_kernel munmap
	mov	x0, x22
	call_kernel close

	mov	w9, #44
	str_at	w9, check_now
	/* 44. Its first four bytes, read alone: the file is larger than this program reads at once. */
	mov	x0, #AT_FDCWD		/* to read */
	addr	x1, btf_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #32
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x1, text
	mov	x2, #4
	call_kernel read
	mov	w19, #33
	cmp	x0, #4
	b.ne	check_failed
	ldr	w10, =BTF_MAGIC_AND_VERSION
	ldr_at	w9, text
	cmp	w9, w10
	b.ne	check_failed
	/*
	 * And mapped: the kernel maps its own pages of the description, which the host shows from
	 * the kernel's image file and not from its memory, so the process maps them from the file.
	 */
	mov	x0, #0
	mov	x1, #4096
	mov	x2, #1			/* PROT_READ */
	mov	x3, #MAP_PRIVATE
	mov	x4, x22
	mov	x5, #0
	call_kernel mmap
	mov	w19, #34
	cmn	x0, #4095
	b.hs	check_failed
	ldr	w9, [x0]
	cmp	w9, w10
	b.ne	check_failed
	mov	x1, #4096
	call_kernel munmap
	mov	x0, x22
	call_kernel close

	mov	w9, #45
	str_at	w9, check_now
	/*
	 * 45. The child runs on the program's memory and stack until it has run the program again,
	 * and the program waits until then. The child makes no call of its own and writes nothing on
	 * the stack, which the program still has to use when it goes on.
	 */
	addr	x1, began
	bl	now
	mov	x22, #PROCESSES
	addr	x9, own_path
	str_at	x9, own_arguments
	addr	x9, again
	str_at	x9, own_arguments+8
5:	str_at	wzr, vforked
	mov	x0, #CLONE_VFORK_CHILD
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbnz	x0, 6f
	mov	w9, #1
	str_at	w9, vforked
	addr	x0, own_path
	addr	x1, own_arguments
	mov	x2, #0
	call_kernel execve
	mov	x0, #34			/* the child alone, which did not run the program */
	call_kernel exit
	udf	#0
6:	mov	w19, #34
	tbnz	x0, #63, check_failed
	mov	w19, #35
	ldr_at	w9, vforked
	cmp	w9, #1
	b.ne	check_failed
	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #36
	cmp	w0, #0x700
	b.ne	check_failed
	subs	x22, x22, #1
	b.ne	5b
	g_bytes	x1, x2, vfork_cost, vfork_cost_end
	addr	x7, vfork_digits_end
	mov	x3, #PROCESSES
	bl	say_cost

	mov	w9, #46
	str_at	w9, check_now
	/*
	 * 46. As the kernel starts, no size of large folio is turned on: the app's pages are small
	 * ones. Then those of 64 KiB are, the app's pages are in them, and they are off again.
	 */
	addr	x0, anon_never
	bl	app_work
	mov	w19, #37
	tbnz	x0, #63, check_failed
	addr	x0, mthp_path
	g_bytes	x1, x2, mthp_always, mthp_always_end
	mov	x21, x2
	bl	write_named
	mov	w19, #38
	cmp	x0, x21
	b.ne	check_failed
	addr	x0, anon_mthp
	bl	app_work
	mov	x22, x0
	addr	x0, mthp_path
	g_bytes	x1, x2, mthp_never, mthp_never_end
	mov	x21, x2
	bl	write_named
	mov	w19, #39
	tbnz	x22, #63, check_failed
	cmp	x0, x21
	b.ne	check_failed
	/* Without them no page the app wrote is in a large folio; with them the whole half is. */
	mov	w19, #40
	addr	x10, anon_never
	addr	x11, anon_mthp
	ldr	x9, [x10, #24]
	cbnz	x9, check_failed
	ldr	x9, [x11, #24]
	mov	x12, #APP_DENSE_PAGES
	cmp	x9, x12
	b.lo	check_failed
	/*
	 * Where processes have memory of their own, the app's pages are in it, or zeros that go
	 * there when written, and none is in the kernel's: not with large folios either.
	 */
	ldr	x9, [x11, #32]
	cbz	x9, 1f
	mov	w19, #41
	ldr	x9, [x10, #16]
	cbnz	x9, check_failed
	ldr	x9, [x11, #16]
	cbnz	x9, check_failed
	ldp	x9, x12, [x11]
	add	x9, x9, x12
	mov	x12, #APP_DENSE_PAGES
	cmp	x9, x12
	b.lo	check_failed
1:	addr	x7, text
	g_bytes	x1, x2, app_said, app_said_end
	bl	copy
	addr	x22, anon_never
	bl	say_whose
	g_bytes	x1, x2, app_with, app_with_end
	bl	copy
	addr	x22, anon_mthp
	bl	say_whose
	mov	w9, #'\n'
	strb	w9, [x7], #1
	addr	x1, text
	sub	x2, x7, x1
	mov	x0, #1
	call_kernel write

	mov	w9, #47
	str_at	w9, check_now
	/*
	 * 47. The child stops itself, and its debugger watches the word it writes next, through the
	 * child's set of watchpoints (NT_ARM_HW_WATCH). ARM64 reports a watchpoint before the
	 * access it watches is made: the child stops at its store, and the word is not written yet.
	 * Which breakpoint stopped it is in the signal's siginfo: TRAP_HWBKPT, at the address it
	 * watches.
	 */
	mov	x0, #SIGCHLD
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cbz	x0, watched
	mov	w19, #42
	tbnz	x0, #63, check_failed
	mov	x24, x0
	bl	await
	mov	w19, #43
	mov	w9, #STOPPED_BY_STOP
	cmp	w0, w9
	b.ne	check_failed
	/* The address first, with the watchpoint not on yet, then on. */
	addr	x9, watch_word
	mov	w10, #G_OFF
	bl	g_put_one
	mov	x2, #NT_ARM_HW_WATCH
	bl	g_set
	mov	w19, #44
	b.ne	check_failed
	addr	x9, watch_word
	mov	w10, #G_WATCH_STORE_4
	bl	g_put_one
	mov	x2, #NT_ARM_HW_WATCH
	bl	g_set
	mov	w19, #45
	b.ne	check_failed
	/* Read back: the child has a watchpoint at least, and the first is the one set. */
	mov	x2, #NT_ARM_HW_WATCH
	bl	g_get
	mov	w19, #46
	b.ne	check_failed
	addr	x11, g_debug_state
	ldrb	w9, [x11]		/* how many there are */
	cbz	w9, check_failed
	ldr	x9, [x11, #8]
	addr	x12, watch_word
	cmp	x9, x12
	b.ne	check_failed
	ldr	w9, [x11, #16]
	cmp	w9, #G_WATCH_STORE_4
	b.ne	check_failed
	mov	x0, #CONT
	mov	x2, #0
	mov	x3, #0
	bl	ask
	mov	w19, #47
	b.ne	check_failed
	bl	await
	mov	w19, #48
	cmp	w0, #STOPPED_BY_TRAP
	b.ne	check_failed
	/* At the store, which has not written the word yet. */
	bl	look
	mov	w19, #49
	b.ne	check_failed
	adr	x9, g_watch_store
	ldr_at	x10, seen_regs+REGS_PC
	cmp	x9, x10
	b.ne	check_failed
	mov	x0, #G_PEEKDATA
	addr	x2, watch_word
	addr	x3, peeked
	bl	ask
	b.ne	check_failed
	ldr_at	x9, peeked
	cbnz	x9, check_failed
	/* A hardware breakpoint, at the word watchpoint 0 watches. */
	bl	g_siginfo_of
	mov	w19, #50
	b.ne	check_failed
	addr	x11, g_siginfo
	ldr	w9, [x11]		/* si_signo */
	cmp	w9, #SIGTRAP
	b.ne	check_failed
	ldr	w9, [x11, #8]		/* si_code */
	cmp	w9, #G_TRAP_HWBKPT
	b.ne	check_failed
	ldr	x9, [x11, #16]		/* si_addr */
	addr	x12, watch_word
	cmp	x9, x12
	b.ne	check_failed

	mov	w9, #48
	str_at	w9, check_now
	/*
	 * 48. Breakpoint 0 on, at an instruction the child has not run yet, and the watchpoint off,
	 * so that the child goes on and makes the store it stopped at.
	 */
	adr	x9, watch_run
	mov	w10, #G_BREAK_RUN
	bl	g_put_one
	mov	x2, #NT_ARM_HW_BREAK
	bl	g_set
	mov	w19, #51
	b.ne	check_failed
	addr	x9, watch_word
	mov	w10, #0
	bl	g_put_one
	mov	x2, #NT_ARM_HW_WATCH
	bl	g_set
	mov	w19, #52
	b.ne	check_failed
	mov	x2, #NT_ARM_HW_BREAK
	bl	g_get
	mov	w19, #53
	b.ne	check_failed
	addr	x11, g_debug_state
	ldrb	w9, [x11]
	cbz	w9, check_failed
	ldr	x9, [x11, #8]
	adr	x12, watch_run
	cmp	x9, x12
	b.ne	check_failed
	ldr	w9, [x11, #16]
	cmp	w9, #G_BREAK_RUN
	b.ne	check_failed
	mov	x0, #CONT
	mov	x2, #0
	mov	x3, #0
	bl	ask
	mov	w19, #54
	b.ne	check_failed
	bl	await
	mov	w19, #55
	cmp	w0, #STOPPED_BY_TRAP
	b.ne	check_failed
	/* Before the instruction, and after the store: the word is written now. */
	bl	look
	mov	w19, #56
	b.ne	check_failed
	adr	x9, watch_run
	ldr_at	x10, seen_regs+REGS_PC
	cmp	x9, x10
	b.ne	check_failed
	mov	x0, #G_PEEKDATA
	addr	x2, watch_word
	addr	x3, peeked
	bl	ask
	b.ne	check_failed
	ldr_at	x9, peeked
	cmp	x9, #1
	b.ne	check_failed
	bl	g_siginfo_of
	mov	w19, #57
	b.ne	check_failed
	addr	x11, g_siginfo
	ldr	w9, [x11, #8]
	cmp	w9, #G_TRAP_HWBKPT
	b.ne	check_failed
	ldr	x9, [x11, #16]
	adr	x12, watch_run
	cmp	x9, x12
	b.ne	check_failed
	/*
	 * It goes on past the breakpoint, which it meets once, and ends. ARM64 has no flag that has
	 * the processor pass over a breakpoint once, so a debugger turns it off to go on.
	 */
	adr	x9, watch_run
	mov	w10, #0
	bl	g_put_one
	mov	x2, #NT_ARM_HW_BREAK
	bl	g_set
	mov	w19, #58
	b.ne	check_failed
	mov	x0, #CONT
	mov	x2, #0
	mov	x3, #0
	bl	ask
	b.ne	check_failed
	bl	await
	mov	w19, #59
	mov	w9, #(WATCHED_STATUS << 8)
	cmp	w0, w9
	b.ne	check_failed

	mov	w9, #49
	str_at	w9, check_now
	/*
	 * 49. The device of the thirty-fifth check, which is there only when the host gave the
	 * program. Then the program starts again.
	 */
	mov	x0, #AT_FDCWD
	addr	x1, link_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmn	x0, #ENOENT
	b.eq	again_done
	mov	w19, #60
	tbnz	x0, #63, check_failed
	mov	x23, x0			/* the device, opened before the program went */
	mov	x1, #HOSTED_LINK_CONNECT
	mov	x2, #0
	call_kernel ioctl
	mov	w19, #61
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x1, link_again
	mov	x2, #8
	call_kernel write
	mov	w19, #62
	cmp	x0, #8
	b.ne	check_failed
	/*
	 * Until the kernel's process hears that the program let the connection go, the program is
	 * still there, and the device says POLLIN. So nothing but POLLHUP is asked for, which poll
	 * always says: it comes however soon the program goes.
	 */
	addr	x21, link_wait
	str	w23, [x21]
	strh	wzr, [x21, #4]
	mov	x0, x21			/* for as long as it takes */
	mov	x1, #1
	mov	x2, #0
	mov	x3, #0
	mov	x4, #8
	call_kernel ppoll
	mov	w19, #63
	cmp	x0, #1
	b.ne	check_failed
	ldrh	w9, [x21, #6]
	cmp	w9, #0x10		/* POLLHUP: the program went away */
	b.ne	check_failed
	mov	x0, x22
	call_kernel close
	mov	x0, x23
	call_kernel close
	mov	x0, #AT_FDCWD
	addr	x1, link_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #64
	tbnz	x0, #63, check_failed
	mov	x23, x0
	str	w23, [x21]
	mov	w9, #1			/* POLLIN */
	strh	w9, [x21, #4]
	mov	x0, x21			/* for as long as it takes */
	mov	x1, #1
	mov	x2, #0
	mov	x3, #0
	mov	x4, #8
	call_kernel ppoll
	mov	w19, #65
	cmp	x0, #1
	b.ne	check_failed
	ldrh	w9, [x21, #6]
	cmp	w9, #1			/* POLLIN, and no POLLHUP: it listens again */
	b.ne	check_failed
	/* And it is reached there. */
	mov	x0, x23
	mov	x1, #HOSTED_LINK_CONNECT
	mov	x2, #0
	call_kernel ioctl
	mov	w19, #66
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x1, text
	mov	x2, #8
	call_kernel write
	mov	w19, #67
	cmp	x0, #8
	b.ne	check_failed
	mov	x0, x22
	call_kernel read
	mov	w19, #68
	cmp	x0, #8
	b.ne	check_failed
	mov	x0, x22
	call_kernel close
	mov	x0, x23
	call_kernel close
	mov	x0, #1
	g_bytes	x1, x2, link_back, link_back_end
	call_kernel write
	b	again_done

/* The forty-third check's function, with a probe at its start. */
sampled:
	nop
	ret

/*
 * The child of the forty-seventh and forty-eighth checks: it stops itself, writes the word its
 * debugger watches, runs the instruction it has a breakpoint on, and ends.
 */
watched:
	mov	x0, #TRACEME
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	call_kernel ptrace
	mov	w19, #60
	cbnz	x0, failed
	call_kernel getpid
	mov	x1, #SIGSTOP
	call_kernel kill
	addr	x10, watch_word
	mov	w9, #1
g_watch_store:
	str	w9, [x10]
watch_written:
	nop
watch_run:
	mov	w19, #WATCHED_STATUS
	b	failed

/* Puts the address x9 and the control word w10 in the first register of g_debug_state. */
g_put_one:
	addr	x11, g_debug_state
	str	x9, [x11, #8]
	str	w10, [x11, #16]
	str	wzr, [x11, #20]
	ret

/*
 * Writes the first register of g_debug_state to the child's set x2 (NT_ARM_HW_WATCH or
 * NT_ARM_HW_BREAK); g_get reads all of them from it. Flags from "cmp x0, #0".
 */
g_set:
	mov	x0, #SETREGSET
	mov	x1, #G_ONE_REGISTER
	b	1f
g_get:
	mov	x0, #GETREGSET
	mov	x1, #G_ALL_REGISTERS
1:	addr	x3, g_iov
	addr	x9, g_debug_state
	stp	x9, x1, [x3]
	b	ask

/* The siginfo of the signal that stopped the child, to g_siginfo. Flags from "cmp x0, #0". */
g_siginfo_of:
	mov	x0, #G_GETSIGINFO
	mov	x2, #0
	addr	x3, g_siginfo
	b	ask

/*
 * The fortieth check's second thread: it does as the first does on the second processor,
 * and says how that went in barrier_done, 1 when it did.
 */
barrier_thread:
	addr	x2, second_cpu
	bl	barriers
	mov	w9, #1
	cbz	x0, 1f
	mov	w9, #2
1:	addr	x10, barrier_done
	stlr	w9, [x10]
	mov	x0, #0			/* this thread alone */
	call_kernel exit
	udf	#0

/*
 * Runs on the processor whose mask is at x2, and has the kernel make every other processor
 * that runs this program pass a barrier, BARRIERS times. 0, or the result that failed, in x0.
 */
barriers:
	mov	x0, #0
	mov	x1, #8
	call_kernel sched_setaffinity
	cbnz	x0, 2f
	mov	x9, #BARRIERS
1:	mov	x0, #MEMBARRIER_PRIVATE_EXPEDITED
	mov	x1, #0
	mov	x2, #0
	call_kernel membarrier
	cbnz	x0, 2f
	subs	x9, x9, #1
	b.ne	1b
2:	ret

/*
 * The forty-first check's sleeper: of the highest priority, it says it is ready, sleeps two
 * milliseconds and notes when it woke. woke is 1 then, 2 when it could not have its priority.
 */
sleeper:
	mov	x0, #0
	mov	x1, #SCHED_FIFO
	addr	x2, fifo_priority
	call_kernel sched_setscheduler
	mov	w21, #2
	cbnz	x0, 1f
	mov	w9, #1
	addr	x10, sleeper_ready
	stlr	w9, [x10]
	addr	x0, two_milliseconds
	mov	x1, #0
	call_kernel nanosleep
	addr	x1, woke_at
	bl	now
	mov	w21, #1
1:	addr	x10, woke
	stlr	w21, [x10]
	mov	w9, #1
	addr	x10, sleeper_ready
	stlr	w9, [x10]
	mov	x0, #0			/* this thread alone */
	call_kernel exit
	udf	#0

/*
 * The forty-second check's waiter: with two words on its stack, so that its stack pointer is not
 * the one it started with, it waits until waiter_word is no longer 0, and then says so.
 */
waiter:
	stp	xzr, xzr, [sp, #-16]!
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	mov	x5, #0
1:	addr	x0, waiter_word
	mov	x1, #(FUTEX_WAIT | FUTEX_PRIVATE)
	mov	x8, #SYS_futex
	svc	#0
waited:
	ldr_at	w9, waiter_word
	cbz	w9, 1b
	mov	w9, #1
	addr	x10, waiter_done
	stlr	w9, [x10]
	mov	x0, #0			/* this thread alone */
	call_kernel exit
	udf	#0

/*
 * The forty-sixth check's app: maps APP_SIZE bytes of memory, writes each page of the first half
 * and each eighth page of the second, as an app's heap is used, and unmaps them. What it added to
 * each count of /proc/hosted_anon goes to the five words at x0, and the fifth as it reads. x0 is
 * negative when something failed. Spends x0-x15.
 */
app_work:
	stp	x29, x30, [sp, #-16]!
	mov	x13, x0
	addr	x0, anon_before
	bl	read_anon
	cmp	x0, #ANON_SIZE
	b.ne	9f
	mov	x0, #0
	mov	x1, #APP_SIZE
	mov	x2, #3			/* PROT_READ | PROT_WRITE */
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	cmn	x0, #4095
	b.hs	9f
	mov	x14, x0
	mov	x9, #0
	mov	w10, #1
	mov	x11, #(APP_SIZE / 2)
1:	strb	w10, [x14, x9]
	add	x9, x9, #PAGE
	cmp	x9, x11
	b.lo	1b
	mov	x11, #APP_SIZE
2:	strb	w10, [x14, x9]
	add	x9, x9, #(8 * PAGE)
	cmp	x9, x11
	b.lo	2b
	mov	x0, x13
	bl	read_anon
	mov	x15, x0
	mov	x0, x14
	mov	x1, #APP_SIZE
	call_kernel munmap
	cmp	x15, #ANON_SIZE
	b.ne	9f
	addr	x9, anon_before
	mov	x10, #0
3:	ldr	x11, [x9, x10, lsl #3]
	ldr	x12, [x13, x10, lsl #3]
	sub	x12, x12, x11
	str	x12, [x13, x10, lsl #3]
	add	x10, x10, #1
	cmp	x10, #4
	b.lo	3b
	mov	x0, #0
	ldp	x29, x30, [sp], #16
	ret
9:	mov	x0, #-1
	ldp	x29, x30, [sp], #16
	ret

/*
 * Counts to anon_before where the program's private pages are. The kernel writes to the pages of
 * both counts first, so that they do not come to the program's memory between the two.
 */
count_anon:
	stp	x29, x30, [sp, #-16]!
	addr	x0, anon_before
	bl	read_anon
	addr	x0, anon_mthp
	bl	read_anon
	addr	x0, anon_before
	bl	read_anon
	ldp	x29, x30, [sp], #16
	ret

/*
 * Whether x12 private pages came to the program's own memory since count_anon, and none to the
 * kernel's: the flags are those of equal then, and on a host where all are in the kernel's.
 */
came_to_it:
	stp	x29, x30, [sp, #-16]!
	addr	x0, anon_mthp
	bl	read_anon
	ldp	x29, x30, [sp], #16
	cmp	x0, #ANON_SIZE
	b.ne	1f
	addr	x9, anon_mthp
	ldr	x10, [x9, #32]
	cmp	x10, #0
	b.eq	1f
	addr	x11, anon_before
	ldr	x10, [x9, #16]
	ldr	x13, [x11, #16]
	cmp	x10, x13
	b.ne	1f
	ldr	x10, [x9]
	ldr	x13, [x11]
	sub	x10, x10, x13
	cmp	x10, x12
1:	ret

/*
 * Reads the five words of /proc/hosted_anon to x0, and leaves how many bytes it read in x0.
 * Spends x0-x5, x8-x11.
 */
read_anon:
	mov	x9, x0
	mov	x0, #AT_FDCWD		/* to read */
	addr	x1, anon_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 1f
	mov	x10, x0
	mov	x1, x9
	mov	x2, #ANON_SIZE
	call_kernel read
	mov	x11, x0
	mov	x0, x10
	call_kernel close
	mov	x0, x11
1:	ret

/*
 * Writes the x2 bytes at x1 to the file named at x0, and leaves how many it wrote in x0.
 * Spends x0-x5, x8-x11.
 */
write_named:
	mov	x9, x1
	mov	x10, x2
	mov	x1, x0
	mov	x0, #AT_FDCWD
	mov	x2, #1			/* O_WRONLY */
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 1f
	mov	x11, x0
	mov	x1, x9
	mov	x2, x10
	call_kernel write
	mov	x9, x0
	mov	x0, x11
	call_kernel close
	mov	x0, x9
1:	ret

/* Writes at x7, and leaves x7 behind it, where the app's pages were by the words at x22. */
say_whose:
	stp	x29, x30, [sp, #-16]!
	ldr	x0, [x22]
	lsl	x0, x0, #2
	mov	x1, #10
	bl	put_number
	g_bytes	x1, x2, whose_own, whose_own_end
	bl	copy
	ldr	x0, [x22, #8]
	lsl	x0, x0, #2
	mov	x1, #10
	bl	put_number
	g_bytes	x1, x2, whose_fresh, whose_fresh_end
	bl	copy
	ldr	x0, [x22, #16]
	lsl	x0, x0, #2
	mov	x1, #10
	bl	put_number
	g_bytes	x1, x2, whose_kernel, whose_kernel_end
	bl	copy
	ldp	x29, x30, [sp], #16
	ret

	.section .rodata
/* The forty-second check's call, by ARM64's number for futex. */
g_futex_number:
	.ascii	"98 "
g_futex_number_end:

	.data
	.balign	16
/*
 * The forty-seventh and forty-eighth checks: struct user_hwdebug_state (dbg_info and its
 * padding, then sixteen registers of an address, a control word and padding), the iovec that
 * names it to the kernel, and the siginfo of the child's last stop.
 */
g_debug_state:
	.skip	G_ALL_REGISTERS
g_iov:
	.quad	0, 0
g_siginfo:
	.skip	128
	.text

	.text
	.balign	4
again_done:

	mov	w9, #50
	str_at	w9, check_now
	/* 50. The host's memory pressure, and a trigger on it. */
	mov	x0, #AT_FDCWD
	addr	x1, pressure_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #70
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x1, pressure_room
	mov	x2, #256
	call_kernel read
	mov	w19, #71
	tbnz	x0, #63, check_failed
	mov	x0, x22
	addr	x1, pressure_trigger
	ldr	x2, =(pressure_trigger_end - pressure_trigger)
	call_kernel write
	cmn	x0, #EOPNOTSUPP
	b.eq	pressure_done
	mov	w19, #72
	ldr	x9, =(pressure_trigger_end - pressure_trigger)
	cmp	x0, x9
	b.ne	check_failed
	/* One trigger for each open file, as Linux's own. */
	mov	x0, x22
	addr	x1, pressure_trigger
	ldr	x2, =(pressure_trigger_end - pressure_trigger)
	call_kernel write
	mov	w19, #73
	cmn	x0, #EBUSY
	b.ne	check_failed
pressure_done:
	mov	x0, x22
	call_kernel close

	mov	w9, #51
	str_at	w9, check_now
	/* 51. The host's first render node says which driver it is. */
	mov	x0, #AT_FDCWD
	addr	x1, render_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	cmn	x0, #ENOENT
	b.eq	render_done
	mov	w19, #74
	tbnz	x0, #63, check_failed
	mov	x22, x0
	ldr	x1, =DRM_IOCTL_VERSION
	addr	x2, render_version
	call_kernel ioctl
	mov	w19, #75
	cbnz	x0, check_failed
	/* The name's length: the host's driver has a name. */
	mov	w19, #76
	addr	x9, render_version
	ldr	x10, [x9, #16]
	cbz	x10, check_failed
	mov	x0, x22
	call_kernel close
render_done:

	mov	w9, #52
	str_at	w9, check_now
	/* 52. The program's pages are 4 KiB, whatever the host's are. */
	mov	x0, #AT_FDCWD
	addr	x1, auxv_path
	mov	x2, #0			/* to read */
	mov	x3, #0
	call_kernel openat
	mov	w19, #90
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x1, auxv_room
	mov	x2, #512
	call_kernel read
	mov	w19, #91
	tbnz	x0, #63, check_failed
	mov	x23, x0
	mov	x0, x22
	call_kernel close
	/* AT_PAGESZ (6) says 4096. */
	addr	x9, auxv_room
	add	x10, x9, x23
	mov	w19, #92
2:	cmp	x9, x10
	b.hs	check_failed
	ldp	x11, x12, [x9], #16
	cmp	x11, #6
	b.ne	2b
	cmp	x12, #4096
	b.ne	check_failed
	/*
	 * Code at a 4 KiB boundary that is no 16 KiB boundary runs, as an app's native code aligned
	 * to 4 KiB does, while the page beside it in the same 16 KiB is still written.
	 */
	mov	x0, #0
	mov	x1, #0x8000
	mov	x2, #3			/* to read and write */
	mov	x3, #0x22		/* PRIVATE, ANONYMOUS */
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #93
	tbnz	x0, #63, check_failed
	mov	x22, x0
	orr	x23, x22, #0x1000
	ldr	w9, =0x52800540		/* mov w0, #42 */
	ldr	w10, =0xd65f03c0	/* ret */
	stp	w9, w10, [x23]
	dc	cvau, x23
	dsb	ish
	ic	ivau, x23
	dsb	ish
	isb
	mov	x0, x23
	mov	x1, #4096
	mov	x2, #5			/* to read and run */
	call_kernel mprotect
	mov	w19, #94
	cbnz	x0, check_failed
	add	x24, x23, #4096
	mov	w9, #0x5a
	strb	w9, [x24]
	blr	x23
	mov	w19, #95
	cmp	w0, #42
	b.ne	check_failed
	ldrb	w9, [x24]
	mov	w19, #96
	cmp	w9, #0x5a
	b.ne	check_failed
	mov	x0, x22
	mov	x1, #0x8000
	call_kernel munmap

	mov	w9, #54
	str_at	w9, check_now
	/* 54. The vDSO's header is where the auxiliary vector says. */
	addr	x0, auxv_path
	bl	read_whole
	mov	w19, #100
	b.lt	check_failed
	addr	x9, text
	add	x10, x9, x25
	mov	w19, #101
1:	cmp	x9, x10
	b.hs	check_failed
	ldp	x11, x12, [x9], #16
	cmp	x11, #AT_SYSINFO_EHDR
	b.ne	1b
	str_at	x12, vdso_at
	mov	w19, #102
	ldr	w9, [x12]
	ldr	w10, =0x464c457f	/* "\177ELF" */
	cmp	w9, w10
	b.ne	check_failed
	/* Its tables, as a program's loader finds them. */
	mov	w19, #103
	ldrh	w10, [x12, #56]
	ldr	x9, [x12, #32]
	add	x9, x9, x12
2:	cbz	w10, check_failed
	ldr	w11, [x9]
	cmp	w11, #PT_DYNAMIC
	b.eq	3f
	add	x9, x9, #56
	sub	w10, w10, #1
	b	2b
3:	ldr	x9, [x9, #16]
	add	x9, x9, x12
4:	ldp	x10, x11, [x9], #16
	add	x11, x11, x12
	cmp	x10, #DT_HASH
	csel	x13, x11, x13, eq
	cmp	x10, #DT_STRTAB
	csel	x14, x11, x14, eq
	cmp	x10, #DT_SYMTAB
	csel	x15, x11, x15, eq
	cbnz	x10, 4b
	str_at	x13, vdso_hash
	str_at	x14, vdso_strings
	str_at	x15, vdso_symbols
	/* Every name is there. */
	addr	x22, vdso_names
5:	mov	x0, x22
	bl	vdso_symbol
	mov	w19, #104
	cbz	x0, check_failed
	ldr_at	x9, vdso_clock
	cbnz	x9, 6f
	str_at	x0, vdso_clock
6:	ldrb	w9, [x22], #1
	cbnz	w9, 6b
	ldrb	w9, [x22]
	cbnz	w9, 5b
	addr	x0, maps_path
	bl	read_whole
	mov	w19, #105
	b.lt	check_failed
	addr	x1, vdso_name
	mov	x2, #(vdso_name_end - vdso_name)
	bl	count
	mov	w19, #106
	cmp	x0, #1
	b.ne	check_failed
	addr	x1, vvar_name
	mov	x2, #(vvar_name_end - vvar_name)
	bl	count
	cmp	x0, #1
	b.ne	check_failed
	/* The kernel's page is not to be written: not by the program, nor by a call of it. */
	ldr_at	x23, vdso_at
	sub	x23, x23, #(VVAR_PAGES * PAGE)
	mov	x0, x23
	mov	x1, #PAGE
	mov	x2, #READ_WRITE
	call_kernel mprotect
	mov	w19, #107
	tbz	x0, #63, check_failed
	mov	x1, x23
	bl	now
	mov	w19, #108
	cmn	x0, #EFAULT
	b.ne	check_failed
	/* What the vDSO says lies between what two calls say. */
	mov	w22, #TIME_LOOKS
1:	bl	time_between
	mov	w19, #109
	cbnz	x0, check_failed
	subs	w22, w22, #1
	b.ne	1b
	/* What each way takes. */
	addr	x1, began
	bl	now
	mov	w22, #CALLS
1:	bl	time_asked
	subs	w22, w22, #1
	b.ne	1b
	mov	x3, #CALLS
	addr	x1, asked_cost
	mov	x2, #(asked_cost_end - asked_cost)
	addr	x7, asked_digits_end
	bl	say_cost
	addr	x1, began
	bl	now
	mov	w22, #CALLS
1:	bl	time_inside
	subs	w22, w22, #1
	b.ne	1b
	mov	x3, #CALLS
	addr	x1, inside_cost
	mov	x2, #(inside_cost_end - inside_cost)
	addr	x7, inside_digits_end
	bl	say_cost
	/* Four processes look at the time in turn, whichever comes: it never goes back. */
	mov	x0, #0
	mov	x1, #PAGE
	mov	x2, #READ_WRITE
	mov	x3, #0x21		/* SHARED, ANONYMOUS */
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #110
	tbnz	x0, #63, check_failed
	str_at	x0, time_shared
	mov	w22, #LOOKERS
1:	bl	time_fork
	mov	w19, #111
	tbnz	x0, #63, check_failed
	cbz	x0, time_looker
	str	x0, [sp, #-16]!
	subs	w22, w22, #1
	b.ne	1b
	mov	w22, #LOOKERS
	mov	w23, #0
2:	ldr	x24, [sp], #16
	str_at	wzr, child_status
	bl	await
	eor	w0, w0, #0x700
	orr	w23, w23, w0
	subs	w22, w22, #1
	b.ne	2b
	mov	w19, #112
	cbnz	w23, check_failed
	/* A process moves it, and one makes a time namespace. */
	bl	time_fork
	mov	w19, #113
	tbnz	x0, #63, check_failed
	cbz	x0, time_mover
	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #114
	cmp	w0, #0x700
	b.ne	check_failed
	bl	time_fork
	mov	w19, #115
	tbnz	x0, #63, check_failed
	cbz	x0, time_namespace
	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	w19, #116
	cmp	w0, #0x700
	b.eq	1f
	/* Which step it was: 116 and what the process ended with, or 116 when a signal ended it. */
	add	w19, w19, w0, lsr #8
	b	check_failed
1:	mov	x0, #1
	addr	x1, time_agrees
	mov	x2, #(time_agrees_end - time_agrees)
	call_kernel write

	mov	w9, #60
	str_at	w9, check_now
	/* 60. The area as glibc fills it before it asks: a processor's number that is none. */
	addr	x0, rseq_area
	mov	x1, #RSEQ_SIZE
	mov	x2, #0
	ldr	w3, =RSEQ_SIGNATURE
	call_kernel rseq
	/* A host that lets threads run by themselves has none, and one that has them says a number. */
	mov	w19, #120
	cmn	x0, #38			/* ENOSYS */
	b.eq	1f
	cbnz	x0, check_failed
	addr	x9, rseq_area
	ldr	w10, [x9]
	tbnz	w10, #31, check_failed
	ldr	w11, [x9, #RSEQ_CPU]
	cmp	w10, w11
	b.ne	check_failed
	/* And takes it back: the area is as it was then. */
	mov	x0, x9
	mov	x1, #RSEQ_SIZE
	mov	x2, #1			/* RSEQ_FLAG_UNREGISTER */
	ldr	w3, =RSEQ_SIGNATURE
	call_kernel rseq
	mov	w19, #123
	cbnz	x0, check_failed
1:	mov	w19, #121
	addr	x9, rseq_area
	ldr	x10, [x9, #8]
	cbnz	x10, check_failed
	ldr	w10, [x9]
	cbnz	w10, check_failed
	ldr	w10, [x9, #RSEQ_CPU]
	cmn	w10, #1
	b.ne	check_failed
	/* What sched_getcpu asks when the area has no number. */
	addr	x0, rseq_cpu
	mov	x1, #0
	mov	x2, #0
	call_kernel getcpu
	mov	w19, #122
	cbnz	x0, check_failed
	ldr_at	w10, rseq_cpu
	tbnz	w10, #31, check_failed

	mov	w9, #55
	str_at	w9, check_now
	/* 55. The ring of a socket no packet comes to, each page read and then written. */
	mov	x0, #AF_PACKET
	mov	x1, #SOCK_RAW
	mov	x2, #0
	call_kernel socket
	mov	w19, #120
	tbnz	x0, #63, check_failed
	mov	x23, x0
	mov	x1, #SOL_PACKET
	mov	x2, #PACKET_RX_RING
	addr	x3, ring_about
	mov	x4, #(ring_about_end - ring_about)
	call_kernel setsockopt
	mov	w19, #124
	cbnz	w0, check_failed
	mov	x0, #0
	mov	x1, #RING_SIZE
	mov	x2, #READ_WRITE
	mov	x3, #1			/* MAP_SHARED */
	mov	x4, x23
	mov	x5, #0
	call_kernel mmap
	mov	w19, #121
	cmn	x0, #4095
	b.hs	check_failed
	mov	x24, x0
	bl	faults
	mov	x25, x22
	mov	x9, #0
	mov	w10, #1
	mov	w19, #122
1:	ldrb	w11, [x24, x9]
	cbnz	w11, check_failed
	strb	w10, [x24, x9]
	add	x9, x9, #PAGE
	cmp	x9, #RING_SIZE
	b.lo	1b
	bl	faults
	sub	x22, x22, x25
	mov	w19, #123
	cmp	x22, #MOST_RING_FAULTS
	b.hi	check_failed
	mov	x0, x24
	mov	x1, #RING_SIZE
	call_kernel munmap
	mov	x0, x23
	call_kernel close

	/* 56. */
	mov	w9, #56
	str_at	w9, check_now
	mov	x0, #AT_FDCWD
	addr	x1, numbers_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 5f
	call_kernel close
	addr	x1, payload_path
	mov	x24, #0
	mov	x26, #2			/* mounts that use the host's pages: the disk's, and it */
	bl	inner_right
	addr	x1, holes_path
	mov	x24, #1
	bl	inner_right
	addr	x9, image_type
	str_at	x9, inner_type_at
	addr	x1, erofs_path
	mov	x24, #2
	mov	x26, #2
	bl	inner_right
	/* And without a loop device: the mount's options say where in the file it begins. */
	bl	inner_file_right
	/* The same two in files of /data, which are the host's own as they are. */
	mov	x0, #AT_FDCWD
	addr	x1, data_root
	mov	x2, #O_DIRECTORY
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, 5f
	call_kernel close
	addr	x1, erofs_path
	addr	x0, data_erofs_path
	mov	x24, #3
	mov	x26, #2
	bl	copy_right
	addr	x9, inner_type
	str_at	x9, inner_type_at
	addr	x1, payload_path
	addr	x0, data_payload_path
	mov	x24, #4
	mov	x26, #2
	bl	copy_right
	/* And in the folder that is encrypted: what is in there is no page of the host's. */
	addr	x1, payload_path
	addr	x0, secret_payload_path
	mov	x24, #5
	mov	x26, #1
	bl	copy_right
	bl	verity_right
	mov	x0, #1
	addr	x1, data_shown_line
	ldr	x2, =(data_shown_line_end - data_shown_line)
	call_kernel write
5:

	/* 57. */
	mov	w9, #57
	str_at	w9, check_now
	addr	x1, lists_path
	addr	x25, lists_are
	mov	x24, #(lists_are_end - lists_are)
	mov	w19, #125
	bl	setting_is
	addr	x1, compacting_path
	addr	x25, compacting_is
	mov	x24, #(compacting_is_end - compacting_is)
	mov	w19, #126
	bl	setting_is

	mov	w9, #58
	str_at	w9, check_now
	/* 58. The device's number is in /proc/misc, as in the thirty-fifth check. */
	addr	x0, misc_path
	bl	read_whole
	mov	w19, #120
	b.lt	check_failed
	addr	x9, text
	add	x25, x25, x9		/* where what was read ends */
	mov	w13, #10
1:	mov	w10, #0
2:	cmp	x9, x25
	b.hs	fences_done		/* this kernel has none */
	ldrb	w11, [x9], #1
	cmp	w11, #'\n'
	b.eq	1b
	sub	w11, w11, #'0'
	cmp	w11, #9
	b.hi	3f
	madd	w10, w10, w13, w11
	b	2b
3:	ldr	w11, [x9]
	ldr	w12, =0x5f617364	/* "dsa_" */
	cmp	w11, w12
	b.ne	2b
	ldr	w11, [x9, #4]
	ldr	w12, =0x636e7973	/* "sync" */
	cmp	w11, w12
	b.ne	2b
	and	w11, w10, #0xff		/* the minor number, in two parts */
	and	w10, w10, #~0xff
	lsl	w10, w10, #12
	add	w10, w10, w11
	add	w3, w10, #(10 << 8)
	mov	x0, #AT_FDCWD
	addr	x1, fence_path
	mov	x2, #(0020000 | 0600)
	call_kernel mknodat
	cbnz	x0, check_failed
	bl	fence_timeline
	b.lt	check_failed
	/* Three fences, the first of which nothing has signalled. */
	mov	w19, #121
	bl	fence_made
	cbnz	x0, check_failed
	addr	x9, fence_asked
	ldr	x10, [x9]
	cmp	x10, #1
	b.ne	check_failed
	ldr	w23, [x9, #8]
	bl	fence_made
	cbnz	x0, check_failed
	addr	x9, fence_asked
	ldr	x10, [x9]
	cmp	x10, #2
	b.ne	check_failed
	ldr	w21, [x9, #8]
	bl	fence_made
	cbnz	x0, check_failed
	addr	x9, fence_asked
	ldr	x10, [x9]
	cmp	x10, #3
	b.ne	check_failed
	ldr	w26, [x9, #8]
	mov	w19, #122
	mov	w0, w23
	addr	x2, e_no_time
	bl	fence_waited
	cmp	x0, #0
	b.ne	check_failed
	/* Another process signals up to the second while this one waits: the first comes before it. */
	bl	time_fork
	mov	w19, #123
	tbnz	x0, #63, check_failed
	cbnz	x0, 1f
	mov	x1, #2
	bl	fence_signalled
	cbnz	x0, failed
	mov	w19, #7
	b	failed
1:	mov	x24, x0
	mov	w19, #124
	mov	w0, w21
	addr	x2, e_ten_seconds
	bl	fence_waited
	cmp	x0, #1
	b.ne	check_failed
	mov	w19, #125
	mov	w0, w23
	addr	x2, e_no_time
	bl	fence_waited
	cmp	x0, #1
	b.ne	check_failed
	mov	w19, #126
	mov	w0, w23
	bl	fence_status
	cmp	w0, #1
	b.ne	check_failed
	mov	w19, #127
	str_at	wzr, child_status
	bl	await
	cmp	w0, #0x700
	b.ne	check_failed
	mov	w19, #128
	mov	w0, w26
	addr	x2, e_no_time
	bl	fence_waited
	cmp	x0, #0
	b.ne	check_failed
	mov	w19, #129
	mov	x1, #4			/* no fence has this number */
	bl	fence_signalled
	cmn	x0, #22			/* EINVAL */
	b.ne	check_failed
	/* A process that sleeps is the last to have the timeline, and is killed. */
	bl	time_fork
	mov	w19, #130
	tbnz	x0, #63, check_failed
	cbnz	x0, 2f
1:	mov	x0, #0
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #8
	call_kernel ppoll
	b	1b
2:	mov	x24, x0
	mov	w0, w22
	call_kernel close
	mov	w19, #131
	mov	w0, w26
	addr	x2, e_no_time
	bl	fence_waited
	cmp	x0, #0
	b.ne	check_failed
	mov	w19, #132
	mov	x0, x24
	mov	x1, #9
	call_kernel kill
	cbnz	x0, check_failed
	mov	w19, #133
	mov	w0, w26
	addr	x2, e_ten_seconds
	bl	fence_waited
	cmp	x0, #1
	b.ne	check_failed
	mov	w19, #134
	mov	w0, w26
	bl	fence_status
	cmn	w0, #ENOENT
	b.ne	check_failed
	mov	w19, #135
	str_at	wzr, child_status
	bl	await
	cmp	w0, #9
	b.ne	check_failed
	mov	w0, w23
	call_kernel close
	mov	w0, w21
	call_kernel close
	mov	w0, w26
	call_kernel close
	/* A timeline that is closed. */
	mov	w19, #136
	bl	fence_timeline
	b.lt	check_failed
	bl	fence_made
	cbnz	x0, check_failed
	addr	x9, fence_asked
	ldr	x10, [x9]
	cmp	x10, #1
	b.ne	check_failed
	ldr	w23, [x9, #8]
	mov	w0, w22
	call_kernel close
	mov	w19, #137
	mov	w0, w23
	addr	x2, e_no_time
	bl	fence_waited
	cmp	x0, #1
	b.ne	check_failed
	mov	w19, #138
	mov	w0, w23
	bl	fence_status
	cmn	w0, #ENOENT
	b.ne	check_failed
	mov	w0, w23
	call_kernel close
	mov	x0, #1
	addr	x1, fences_line
	mov	x2, #(fences_line_end - fences_line)
	call_kernel write
fences_done:

	/* 59. A page's number is in it, to tell afterwards that it is the page it was. */
	mov	w9, #59
	str_at	w9, check_now
	mov	x0, #0
	mov	x1, #HELD_SIZE
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #120
	cmn	x0, #4095
	b.hs	check_failed
	mov	x23, x0
	mov	x9, #0
1:	str	x9, [x23, x9]
	add	x9, x9, #PAGE
	cmp	x9, #HELD_SIZE
	b.lo	1b
	/* x22 listens and never takes who comes, with room for less than a page or two. */
	mov	x0, #AF_INET
	mov	x1, #SOCK_STREAM
	mov	x2, #0
	call_kernel socket
	mov	w19, #121
	tbnz	x0, #63, check_failed
	mov	x22, x0
	mov	x1, #SOL_SOCKET
	mov	x2, #SO_RCVBUF
	addr	x3, held_small
	mov	x4, #4
	call_kernel setsockopt
	cbnz	x0, check_failed
	mov	x0, x22
	addr	x1, held_address
	mov	x2, #16
	call_kernel bind
	cbnz	x0, check_failed
	mov	x0, x22
	mov	x1, #1
	call_kernel listen
	cbnz	x0, check_failed
	mov	x0, x22
	addr	x1, held_address
	addr	x2, held_length
	call_kernel getsockname
	cbnz	x0, check_failed
	/* x24 sends. */
	mov	x0, #AF_INET
	mov	x1, #SOCK_STREAM
	mov	x2, #0
	call_kernel socket
	mov	w19, #122
	tbnz	x0, #63, check_failed
	mov	x24, x0
	mov	x1, #SOL_SOCKET
	mov	x2, #SO_ZEROCOPY
	addr	x3, held_one
	mov	x4, #4
	call_kernel setsockopt
	cbnz	x0, check_failed
	mov	x0, x24
	addr	x1, held_address
	mov	x2, #16
	call_kernel connect
	cbnz	x0, check_failed
	/* More than the other end has room for: the rest waits in the program's own pages. */
	mov	x0, x24
	mov	x1, x23
	mov	x2, #HELD_SIZE
	ldr	x3, =SEND_HELD
	mov	x4, #0
	mov	x5, #0
	call_kernel sendto
	mov	w19, #123
	cmp	x0, #(4 * PAGE)
	b.lt	check_failed
	mov	x0, x24
	call_kernel close
	mov	x0, x22
	call_kernel close
	mov	w19, #124
	mov	x9, #0
1:	ldr	x10, [x23, x9]
	cmp	x10, x9
	b.ne	check_failed
	add	x9, x9, #PAGE
	cmp	x9, #HELD_SIZE
	b.lo	1b

	/* The kernel asks a new FUSE file system what it can do: the request is read in two parts. */
	mov	x0, #AT_FDCWD
	addr	x1, fuse_node
	mov	x2, #0020600			/* a character device */
	mov	x3, #FUSE_DEVICE
	call_kernel mknodat
	mov	w19, #125
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, fuse_dir
	mov	x2, #0700
	call_kernel mkdirat
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, fuse_node
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #126
	tbnz	x0, #63, check_failed
	mov	x22, x0
	mov	x1, #FUSE_FD
	mov	x2, #0
	call_kernel dup3
	cmp	x0, #FUSE_FD
	b.ne	check_failed
	mov	x0, x22
	call_kernel close
	addr	x0, fuse_type
	addr	x1, fuse_dir
	addr	x2, fuse_type
	mov	x3, #0
	addr	x4, fuse_options
	call_kernel mount
	mov	w19, #127
	cbnz	x0, check_failed
	addr	x1, held_parts
	mov	x9, #FUSE_HEADER
	stp	x23, x9, [x1]
	add	x9, x23, #FUSE_HEADER
	mov	x10, #FUSE_LEAST
	stp	x9, x10, [x1, #16]
	mov	x0, #FUSE_FD
	mov	x2, #2
	call_kernel readv
	mov	w19, #128
	cmp	x0, #FUSE_HEADER
	b.le	check_failed
	/* The request begins with its length. */
	ldr	w9, [x23]
	cmp	x0, x9
	b.ne	check_failed
	addr	x0, fuse_dir
	mov	x1, #UMOUNT_NOW
	call_kernel umount2
	mov	w19, #129
	cbnz	x0, check_failed
	mov	x0, #FUSE_FD
	call_kernel close
	mov	x0, x23
	mov	x1, #HELD_SIZE
	call_kernel munmap

	mov	w9, #61
	str_at	w9, check_now
	/* 61. What the guest says of a host's file is kept, and is not another file's. */
	mov	w19, #80
	mov	x0, #AT_FDCWD
	addr	x1, records_dir
	mov	x2, #0700
	call_kernel mkdirat
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, recorded_dir
	mov	x2, #0755
	call_kernel mkdirat
	cbnz	x0, check_failed
	addr	x0, records_type
	addr	x1, records_dir
	addr	x2, records_type
	mov	x3, #0
	addr	x4, nothing_more
	call_kernel mount
	cbnz	x0, check_failed
	mov	w19, #81
	addr	x0, shared_name
	addr	x1, recorded_dir
	addr	x2, shared_type
	mov	x3, #0
	addr	x4, recorded_options
	call_kernel mount
	cbnz	x0, check_failed
	mov	w19, #82
	mov	x0, #AT_FDCWD
	addr	x1, recorded_path
	mov	x2, #0101
	mov	x3, #0644
	call_kernel openat
	tbnz	x0, #63, check_failed
	call_kernel close
	mov	x0, #AT_FDCWD
	addr	x1, recorded_path
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel fchownat
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, recorded_path
	mov	x2, #04711
	call_kernel fchmodat
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, recorded_path
	addr	x2, about_file
	mov	x3, #0
	call_kernel newfstatat
	mov	w19, #83
	cbnz	x0, check_failed
	addr	x9, about_file
	ldr	w0, [x9, #STAT_MODE]
	ldr	w1, =0100711
	cmp	w0, w1
	b.ne	check_failed
	ldr	w0, [x9, #STAT_UID]
	cmp	w0, #0
	b.ne	check_failed
	mov	w19, #84
	mov	x0, #AT_FDCWD
	addr	x1, replaced_path
	mov	x2, #0
	call_kernel unlinkat
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD
	addr	x1, replaced_path
	mov	x2, #0101
	mov	x3, #0666
	call_kernel openat
	tbnz	x0, #63, check_failed
	call_kernel close
	mov	x0, #AT_FDCWD
	addr	x1, recorded_path
	addr	x2, about_file
	mov	x3, #0
	call_kernel newfstatat
	mov	w19, #85
	cbnz	x0, check_failed
	addr	x9, about_file
	ldr	w0, [x9, #STAT_MODE]
	ldr	w1, =0100711
	cmp	w0, w1
	b.ne	check_failed
	ldr	w0, [x9, #STAT_UID]
	cmp	w0, #OWNER
	b.ne	check_failed
	mov	w19, #86
	mov	x0, #AT_FDCWD
	addr	x1, recorded_path
	mov	x2, #0
	call_kernel unlinkat
	cbnz	x0, check_failed

	mov	w0, #62
	addr	x1, check_now
	str	w0, [x1]
	/* 62. A folder that is taken away while a file of it is in use is not reached any more. */
	mov	w19, #87
	mov	x0, #AT_FDCWD
	addr	x1, taken_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, check_failed
	mov	x20, x0
	mov	w19, #88
	mov	x0, #0
	ldr	x1, =PAGE
	mov	x2, #1			/* PROT_READ */
	mov	x3, #1			/* MAP_SHARED */
	mov	x4, x20
	mov	x5, #0
	call_kernel mmap
	tbnz	x0, #63, check_failed
	mov	x21, x0
	ldrb	w0, [x21]
	mov	w19, #89
	mov	x0, #AT_FDCWD
	addr	x1, recorded_dir
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, check_failed
	ldr	x1, =FS_IOC_SHUTDOWN
	addr	x2, shutdown_how
	call_kernel ioctl
	cbnz	x0, check_failed
	mov	w19, #90
	mov	x0, x20
	addr	x1, about_file
	mov	x2, #1
	call_kernel read
	cmn	x0, #EIO
	b.ne	check_failed
	mov	w19, #91
	mov	x0, #AT_FDCWD
	addr	x1, taken_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	cmn	x0, #EIO
	b.ne	check_failed
	mov	w19, #92
	mov	x0, #1
	mov	x1, x21			/* the page that was the file's */
	mov	x2, #1
	call_kernel write
	cmn	x0, #EFAULT
	b.ne	check_failed
	mov	w19, #93
	mov	x0, #AT_FDCWD
	addr	x1, word_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, check_failed

	mov	x0, #1
	addr	x1, line
	ldr	x2, =(line_end - line)
	call_kernel write
	mov	w19, #7			/* a status no accident gives */
failed:
	mov	w0, w19
	call_kernel exit_group
	udf	#0

/*
 * The twenty-second check asked for a page at x9 and has x0 instead: it says both, then fails
 * with the status in w19.
 */
far_place_failed:
	mov	x20, x0
	mov	x21, x9
	addr	x7, failure_room
	addr	x1, far_refused
	ldr	x2, =(far_refused_end - far_refused)
	bl	copy
	mov	x0, x21
	bl	put_hex
	cmn	x20, #4095		/* an error number negated? */
	b.hs	1f
	addr	x1, far_elsewhere
	ldr	x2, =(far_elsewhere_end - far_elsewhere)
	bl	copy
	mov	x0, x20
	bl	put_hex
	b	2f
1:	addr	x1, far_errno
	ldr	x2, =(far_errno_end - far_errno)
	bl	copy
	neg	x0, x20
	mov	x1, #10
	bl	put_number
2:	mov	w9, #'\n'
	strb	w9, [x7], #1
	mov	x0, #1
	addr	x1, failure_room
	sub	x2, x7, x1
	call_kernel write
	b	failed

/*
 * A check from the fortieth on failed, with the status in w19. Every status but 7 is an earlier
 * check's already, so it says first which check this was (check_now), and then ends as any.
 */
check_failed:
	addr	x7, failure_room
	addr	x1, check_failure
	ldr	x2, =(check_failure_end - check_failure)
	bl	copy
	ldr_at	w0, check_now
	mov	x1, #10
	bl	put_number
	addr	x1, check_status
	ldr	x2, =(check_status_end - check_status)
	bl	copy
	mov	w0, w19
	mov	x1, #10
	bl	put_number
	mov	w9, #'\n'
	strb	w9, [x7], #1
	mov	x0, #1
	addr	x1, failure_room
	sub	x2, x7, x1
	call_kernel write
	b	failed

/* Ends the program with w19 when the file named at x1 does not hold the x24 bytes at x25. */
setting_is:
	mov	x0, #AT_FDCWD
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, check_failed
	mov	x22, x0
	sub	sp, sp, #32
	mov	x1, sp
	mov	x2, #32
	call_kernel read
	cmp	x0, x24
	b.ne	check_failed
	mov	x9, #0
1:	ldrb	w10, [sp, x9]
	ldrb	w11, [x25, x9]
	cmp	w10, w11
	b.ne	check_failed
	add	x9, x9, #1
	cmp	x9, x24
	b.lo	1b
	add	sp, sp, #32
	mov	x0, x22
	call_kernel close
	ret

/*
 * Copies the file named at x1 to a new one named at x0, has inner_right check the copy, and takes
 * it away.
 */
copy_right:
	stp	x29, x30, [sp, #-32]!
	str	x0, [sp, #16]
	bl	copy_file
	ldr	x1, [sp, #16]
	bl	inner_right
	ldr	x1, [sp, #16]
	ldp	x29, x30, [sp], #32
remove_copy:
	mov	x0, #AT_FDCWD
	mov	x2, #0
	call_kernel unlinkat
	mov	w19, #161
	cbnz	x0, check_failed
	ret

/* Copies the file named at x1 to a new one named at x0. */
copy_file:
	stp	x29, x30, [sp, #-32]!
	stp	x0, x1, [sp, #16]
	bl	open_new
	mov	w19, #160
	b.mi	check_failed
	mov	x0, #AT_FDCWD
	ldr	x1, [sp, #24]
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, check_failed
	mov	x23, x0
1:	mov	x0, x22			/* until nothing is left */
	mov	x1, x23
	mov	x2, #0
	mov	x3, #0x100000
	call_kernel sendfile
	tbnz	x0, #63, check_failed
	cbnz	x0, 1b
	mov	x0, x23
	call_kernel close
	mov	x0, x22
	call_kernel close
	ldp	x29, x30, [sp], #32
	ret

/*
 * Mounts what is in the file named at x1, of the type inner_type_at says, through loop device
 * x24, and checks its two files. x26
 * mounts are to use the host's pages by then. Ends the program when something is not right.
 */
inner_right:
	stp	x29, x30, [sp, #-16]!
	bl	loop_on
	addr	x0, inner_disk
	bl	inner_mount
	ldp	x29, x30, [sp], #16
	b	inner_checked

/* Makes loop device x24 of the file named at x1: the file is x22 then, and the device x23. */
loop_on:
	mov	x0, #AT_FDCWD
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #125
	tbnz	x0, #63, check_failed
	mov	x22, x0
	str_at	w0, inner_config
	mov	x0, #AT_FDCWD		/* there already the second time */
	addr	x1, loop_control_path
	mov	x2, #A_CONTROL
	mov	x3, #LOOP_CONTROL
	call_kernel mknodat
	mov	x0, #AT_FDCWD
	addr	x1, loop_control_path
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #126
	tbnz	x0, #63, check_failed
	mov	x23, x0
	mov	x1, #LOOP_CTL_ADD
	mov	x2, x24
	call_kernel ioctl
	mov	w19, #127
	cmp	x0, x24
	b.ne	check_failed
	mov	x0, x23
	call_kernel close
	mov	x0, #AT_FDCWD		/* the one of the time before */
	addr	x1, inner_disk
	mov	x2, #0
	call_kernel unlinkat
	mov	x0, #AT_FDCWD
	addr	x1, inner_disk
	mov	x2, #A_DISK
	add	x3, x24, #FIRST_LOOP
	call_kernel mknodat
	mov	x0, #AT_FDCWD
	addr	x1, inner_disk
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #128
	tbnz	x0, #63, check_failed
	mov	x23, x0
	mov	x1, #LOOP_CONFIGURE
	addr	x2, inner_config
	call_kernel ioctl
	mov	w19, #129
	cbnz	x0, check_failed
	ret

/* Mounts the disk named at x0, and closes the loop device x23 and its file x22. */
inner_mount:
	mov	x9, x0
	mov	x0, #AT_FDCWD		/* there already the second time */
	addr	x1, inner_dir
	mov	x2, #0755
	call_kernel mkdirat
	mov	x0, x9
	addr	x1, inner_dir
	ldr_at	x2, inner_type_at
	mov	x3, #MS_RDONLY
	mov	x4, #0
	call_kernel mount
	mov	w19, #130
	cbnz	x0, check_failed
	mov	x0, x23
	call_kernel close
	mov	x0, x22
	call_kernel close
	ret

/* Mounts the EROFS in payload.erofs from the file itself, and checks its files' numbers. */
inner_file_right:
	stp	x29, x30, [sp, #-16]!
	addr	x0, erofs_path
	addr	x1, inner_dir
	addr	x2, image_type
	mov	x3, #MS_RDONLY
	addr	x4, inner_begins
	call_kernel mount
	mov	w19, #162
	cbnz	x0, check_failed
	bl	hosts_pages
	addr	x1, inner_numbers
	bl	map_numbers
	mov	x23, x0
	bl	numbers_right
	addr	x1, inner_again
	bl	map_numbers
	mov	x25, x0
	bl	numbers_right
	mov	x0, x23
	mov	x1, #NUMBERS
	call_kernel munmap
	mov	x0, x25
	mov	x1, #NUMBERS
	call_kernel munmap
	ldp	x29, x30, [sp], #16
	b	inner_unmount

/* Ends the program when not x26 mounts use the host's pages. */
hosts_pages:
	stp	x29, x30, [sp, #-16]!
	addr	x0, mounts_path
	bl	read_whole
	mov	w19, #131
	b.mi	check_failed
	addr	x1, image_options
	ldr	x2, =(image_options_end - image_options)
	bl	count
	mov	w19, #132
	cmp	x0, x26
	b.ne	check_failed
	ldp	x29, x30, [sp], #16
	ret

/* Checks what inner_mount mounted, as inner_right says, and unmounts it. */
inner_checked:
	stp	x29, x30, [sp, #-16]!
	bl	hosts_pages
	addr	x1, inner_numbers
	bl	map_numbers
	mov	x23, x0
	bl	faults
	mov	x9, x22
	mov	x0, x23
	bl	numbers_right
	bl	faults
	sub	x22, x22, x9
	mov	w19, #138
	cmp	x22, #MOST_NUMBERS_FAULTS
	b.hi	check_failed
	addr	x1, inner_again
	bl	map_numbers
	mov	x25, x0
	bl	numbers_right
	mov	x0, x23
	bl	numbers_right
	mov	x0, x23
	mov	x1, #NUMBERS
	call_kernel munmap
	/* The other file has them still. */
	mov	x0, x25
	bl	numbers_right
	mov	x0, x25
	mov	x1, #NUMBERS
	call_kernel munmap
	bl	read_right
	bl	time_fork
	mov	w19, #147
	tbnz	x0, #63, check_failed
	cbnz	x0, 1f
	bl	read_right
	mov	w19, #7
	b	failed
1:	mov	x23, x24
	mov	x24, x0
	str_at	wzr, child_status
	bl	await
	mov	x24, x23
	mov	w19, #148
	cmp	w0, #0x700
	b.ne	check_failed
	bl	gap_right
	ldp	x29, x30, [sp], #16
inner_unmount:
	addr	x0, inner_dir
	mov	x1, #0
	call_kernel umount2
	mov	w19, #133
	cbnz	x0, check_failed
	ret

/* Checks a file system behind dm-verity in a file of /data, and one with a page changed. */
verity_right:
	stp	x29, x30, [sp, #-16]!
	addr	x1, checked_path
	addr	x0, data_checked_path
	bl	copy_file
	addr	x1, data_checked_path
	addr	x0, checked_table
	mov	x24, #6
	bl	verity_whole
	addr	x1, data_checked_path
	bl	remove_copy
	addr	x1, checked_path
	addr	x0, image_table
	mov	x24, #8
	bl	verity_whole
	addr	x1, changed_path
	addr	x0, data_changed_path
	bl	copy_file
	addr	x1, data_changed_path
	addr	x0, changed_table
	mov	x24, #7
	bl	verity_broken
	addr	x1, data_changed_path
	bl	remove_copy
	addr	x1, emptied_path
	addr	x0, emptied_table
	mov	x24, #9
	bl	verity_broken
	mov	x0, #1
	addr	x1, checked_line
	ldr	x2, =(checked_line_end - checked_line)
	call_kernel write
	ldp	x29, x30, [sp], #16
	ret

/* Ends the program when a read of the inner numbers and a mapping made here differ in a byte. */
read_right:
	stp	x29, x30, [sp, #-16]!
	addr	x1, inner_numbers
	bl	map_numbers
	mov	x23, x0
	mov	x0, #0			/* for what is read */
	mov	x1, #NUMBERS
	mov	x2, #READ_WRITE
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	mov	w19, #149
	tbnz	x0, #63, check_failed
	mov	x25, x0
	mov	x0, #AT_FDCWD
	addr	x1, inner_numbers
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, check_failed
	mov	x22, x0
	mov	x1, x25
	mov	x2, #NUMBERS
	call_kernel read
	mov	x9, #NUMBERS
	cmp	x0, x9
	b.ne	check_failed
	mov	x0, x22
	call_kernel close
	mov	w19, #163
	mov	x1, x25
	mov	x2, x23
	mov	x9, #NUMBERS
1:	ldr	x3, [x1], #8
	ldr	x4, [x2], #8
	cmp	x3, x4
	b.ne	check_failed
	subs	x9, x9, #8
	b.ne	1b
	mov	x0, x25
	mov	x1, #NUMBERS
	call_kernel munmap
	mov	x0, x23
	mov	x1, #NUMBERS
	call_kernel munmap
	ldp	x29, x30, [sp], #16
	ret

/*
 * Mounts the ext4 in the file named at x1 through dm-verity, on loop device x24 and with the
 * table named at x0.
 */
verity_mount:
	stp	x29, x30, [sp, #-32]!
	str	x0, [sp, #16]
	bl	loop_on
	ldr	x0, [sp, #16]
	bl	verity_on
	addr	x0, verity_disk
	bl	inner_mount
	ldp	x29, x30, [sp], #32
	ret

/* Has verity_mount mount one whose pages are all as they were, and checks its files. */
verity_whole:
	stp	x29, x30, [sp, #-16]!
	bl	verity_mount
	mov	x26, #2
	bl	inner_checked
	ldp	x29, x30, [sp], #16
	b	verity_off

/* The same for one with a page that is not as it was: that page alone is refused. */
verity_broken:
	stp	x29, x30, [sp, #-16]!
	bl	verity_mount
	mov	x26, #2
	bl	hosts_pages
	/* The file whose pages are as they were is there. */
	addr	x1, inner_numbers
	bl	map_numbers
	mov	x23, x0
	bl	numbers_right
	mov	x0, x23
	mov	x1, #NUMBERS
	call_kernel munmap
	/* A read of the page that was changed fails, and one of the page before it does not. */
	mov	x0, #AT_FDCWD
	addr	x1, inner_again
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #156
	tbnz	x0, #63, check_failed
	mov	x22, x0
	addr	x1, text
	mov	x2, #PAGE
	ldr	x3, =CHANGED
	call_kernel pread64
	mov	w19, #157
	cmn	x0, #EIO
	b.ne	check_failed
	mov	x0, x22
	addr	x1, text
	mov	x2, #PAGE
	ldr	x3, =(CHANGED - PAGE)
	call_kernel pread64
	mov	w19, #158
	cmp	x0, #PAGE
	b.ne	check_failed
	mov	x0, x22
	call_kernel close
	/* And a program that reads it where it is mapped ends with SIGBUS. */
	addr	x1, inner_again
	bl	map_numbers
	mov	x23, x0
	addr	x19, changed_reader
	bl	forked
	mov	w19, #159
	cmp	w0, #SIGBUS
	b.ne	check_failed
	mov	x0, x23
	mov	x1, #NUMBERS
	call_kernel munmap
	bl	inner_unmount
	ldp	x29, x30, [sp], #16
	b	verity_off
changed_reader:
	mov	w19, #20
	ldr	x9, =CHANGED
	ldrb	w0, [x23, x9]
	b	failed

/*
 * Has dm-verity check a disk with the table in the file named at x0, which names the disk: what
 * it checks is the disk verity_disk then.
 */
verity_on:
	stp	x29, x30, [sp, #-16]!
	bl	read_whole
	mov	w19, #150
	b.mi	check_failed
	cmp	x25, #VERITY_TABLE
	b.hs	check_failed
	addr	x1, text
	addr	x2, verity_table
	strb	wzr, [x2, x25]
	mov	x9, #0
1:	cmp	x9, x25
	b.hs	2f
	ldrb	w10, [x1, x9]
	strb	w10, [x2, x9]
	add	x9, x9, #1
	b	1b
2:	mov	x0, #AT_FDCWD		/* there already the second time */
	addr	x1, mapper_path
	mov	x2, #A_CONTROL
	mov	x3, #MAPPER_CONTROL
	call_kernel mknodat
	ldr	x1, =DM_DEV_CREATE
	mov	w2, #0
	bl	ask_mapper
	mov	w19, #152
	cbnz	x0, check_failed
	addr	x9, verity_about
	ldr	w25, [x9, #40]		/* the disk's number */
	ldr	x1, =DM_TABLE_LOAD
	mov	w2, #DM_READONLY
	bl	ask_mapper
	mov	w19, #153
	cbnz	x0, check_failed
	ldr	x1, =DM_DEV_RESUME
	mov	w2, #0
	bl	ask_mapper
	mov	w19, #154
	cbnz	x0, check_failed
	mov	x0, #AT_FDCWD		/* the one of the time before */
	addr	x1, verity_disk
	mov	x2, #0
	call_kernel unlinkat
	mov	x0, #AT_FDCWD
	addr	x1, verity_disk
	mov	x2, #A_DISK
	mov	w3, w25
	call_kernel mknodat
	ldp	x29, x30, [sp], #16
	ret

/* Takes the disk away that verity_on made. */
verity_off:
	stp	x29, x30, [sp, #-16]!
	ldr	x1, =DM_DEV_REMOVE
	mov	w2, #0
	bl	ask_mapper
	mov	w19, #155
	cbnz	x0, check_failed
	ldp	x29, x30, [sp], #16
	ret

/* Asks the device mapper x1 of the disk of verity_on, with the flags w2: x0 is its answer. */
ask_mapper:
	mov	x11, x1
	addr	x9, verity_about
	mov	x10, #0
1:	str	xzr, [x9, x10]
	add	x10, x10, #8
	cmp	x10, #DM_IOCTL_SIZE
	b.lo	1b
	mov	w10, #4			/* the calls' version */
	str	w10, [x9]
	mov	w10, #(DM_IOCTL_SIZE + DM_TARGET_SIZE + VERITY_TABLE)
	str	w10, [x9, #12]
	mov	w10, #DM_IOCTL_SIZE
	str	w10, [x9, #16]
	mov	w10, #1			/* targets */
	str	w10, [x9, #20]
	str	w2, [x9, #28]
	ldr_at	x10, verity_name
	str	x10, [x9, #48]
	mov	x0, #AT_FDCWD
	addr	x1, mapper_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #151
	tbnz	x0, #63, check_failed
	mov	x10, x0
	mov	x1, x11
	mov	x2, x9
	call_kernel ioctl
	mov	x11, x0
	mov	x0, x10
	call_kernel close
	mov	x0, x11
	ret

/* Ends the program when the file whose second page is zeros is not as it was made. */
gap_right:
	stp	x29, x30, [sp, #-16]!
	addr	x0, inner_disk		/* to be written from now on: nobody can */
	addr	x1, inner_dir
	addr	x2, inner_type
	mov	x3, #MS_REMOUNT
	mov	x4, #0
	call_kernel mount
	mov	w19, #146
	cmn	x0, #EACCES
	b.ne	check_failed
	mov	x0, #AT_FDCWD		/* to write: nobody can */
	addr	x1, inner_gap
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	w19, #139
	cmn	x0, #EROFS
	b.ne	check_failed
	mov	x0, #AT_FDCWD
	addr	x1, inner_gap
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #140
	tbnz	x0, #63, check_failed
	mov	x22, x0
	/* What was there before the read is no zeros. */
	addr	x1, text
	mov	x2, #(3 * PAGE)
	mov	x3, #-1
1:	str	x3, [x1], #8
	subs	x2, x2, #8
	b.ne	1b
	mov	x0, x22
	addr	x1, text
	mov	x2, #(3 * PAGE)
	mov	x3, #0
	call_kernel pread64
	mov	w19, #141
	cmp	x0, #(3 * PAGE)
	b.ne	check_failed
	addr	x0, text
	bl	gap_pages
	mov	x1, #(3 * PAGE)
	mov	x3, #MAP_PRIVATE
	bl	map_file
	mov	w19, #142
	b.mi	check_failed
	mov	x23, x0
	mov	w19, #143
	bl	gap_pages
	mov	x1, #1
	str	x1, [x23, #PAGE]
	/* Who maps it after that has the file's zeros. */
	mov	x1, #(3 * PAGE)
	mov	x3, #MAP_PRIVATE
	bl	map_file
	mov	w19, #144
	b.mi	check_failed
	mov	x25, x0
	mov	w19, #145
	bl	gap_pages
	ldr	x1, [x23, #PAGE]
	cmp	x1, #1
	b.ne	check_failed
	mov	x0, x23
	mov	x1, #(3 * PAGE)
	call_kernel munmap
	mov	x0, x25
	mov	x1, #(3 * PAGE)
	call_kernel munmap
	mov	x0, x22
	call_kernel close
	ldp	x29, x30, [sp], #16
	ret

/* Ends the program with w19 when the three pages at x0 are not lines, zeros and lines. */
gap_pages:
	addr	x1, gap_lines
	ldp	x2, x3, [x1]
	ldr	x4, [x0]
	cmp	x4, x2
	b.ne	check_failed
	ldr	x4, [x0, #(2 * PAGE)]
	cmp	x4, x3
	b.ne	check_failed
	add	x0, x0, #PAGE
	mov	x2, #(PAGE / 8)
1:	ldr	x4, [x0], #8
	cbnz	x4, check_failed
	subs	x2, x2, #1
	b.ne	1b
	ret

/* Maps the numbers in the file named at x1, to x0. */
map_numbers:
	stp	x29, x30, [sp, #-16]!
	mov	x0, #AT_FDCWD
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	mov	w19, #134
	tbnz	x0, #63, check_failed
	mov	x22, x0
	mov	x1, #NUMBERS
	mov	x3, #MAP_PRIVATE
	bl	map_file
	mov	w19, #135
	b.mi	check_failed
	mov	x27, x0
	mov	x0, x22
	call_kernel close
	mov	x0, x27
	ldp	x29, x30, [sp], #16
	ret

/* Ends the program when a page at x0 does not begin with its line's number, 512 lines a page. */
numbers_right:
	mov	w19, #136
	mov	w4, #0
	mov	w5, #10
	mov	w6, #(NUMBERS / 8)
1:	mov	x1, x0
	mov	w3, #0
	mov	w2, #7
2:	ldrb	w7, [x1], #1
	sub	w7, w7, #'0'
	madd	w3, w3, w5, w7
	subs	w2, w2, #1
	b.ne	2b
	cmp	w3, w4
	b.ne	check_failed
	add	x0, x0, #PAGE
	add	w4, w4, #(PAGE / 8)
	cmp	w4, w6
	b.ne	1b
	ret

/*
 * Leaves x9 zero when x19 to x29, the stack pointer, v0 and v8 to v15 hold what fill_registers
 * put there, and not zero when one of them does not. It keeps x0 and the flags of nothing.
 */
all_whole:
	ldr	x10, =VALUE
	eor	x9, x19, x10
	add	x11, x10, #1
	eor	x11, x20, x11
	orr	x9, x9, x11
	add	x11, x10, #2
	eor	x11, x21, x11
	orr	x9, x9, x11
	add	x11, x10, #3
	eor	x11, x22, x11
	orr	x9, x9, x11
	add	x11, x10, #4
	eor	x11, x23, x11
	orr	x9, x9, x11
	add	x11, x10, #5
	eor	x11, x24, x11
	orr	x9, x9, x11
	add	x11, x10, #6
	eor	x11, x25, x11
	orr	x9, x9, x11
	add	x11, x10, #7
	eor	x11, x26, x11
	orr	x9, x9, x11
	add	x11, x10, #8
	eor	x11, x27, x11
	orr	x9, x9, x11
	add	x11, x10, #9
	eor	x11, x28, x11
	orr	x9, x9, x11
	add	x11, x10, #10
	eor	x11, x29, x11
	orr	x9, x9, x11
	fmov	x11, d0
	eor	x11, x11, x10
	orr	x9, x9, x11
	fmov	x11, d8
	add	x12, x10, #8
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d9
	add	x12, x10, #9
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d10
	add	x12, x10, #10
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d11
	add	x12, x10, #11
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d12
	add	x12, x10, #12
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d13
	add	x12, x10, #13
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d14
	add	x12, x10, #14
	eor	x11, x11, x12
	orr	x9, x9, x11
	fmov	x11, d15
	add	x12, x10, #15
	eor	x11, x11, x12
	orr	x9, x9, x11
	mov	x11, sp
	ldr_at	x12, was_sp
	eor	x11, x11, x12
	orr	x9, x9, x11
	ret

/* Copies the x2 bytes at x1 to x7, as rep movsb does, and leaves x1 and x7 after them. */
copy:
	cbz	x2, 2f
1:	ldrb	w3, [x1], #1
	strb	w3, [x7], #1
	subs	x2, x2, #1
	b.ne	1b
2:	ret

/* Writes "0x" and x0 in hexadecimal at x7, and leaves x7 behind it. */
put_hex:
	mov	w2, #0x7830		/* "0x" */
	strh	w2, [x7], #2
	mov	x1, #16
	/* Falls through. */

/* Writes x0 in base x1 at x7, and leaves x7 behind it. */
put_number:
	mov	x2, x0
	mov	x3, #0			/* how many digits */
1:	udiv	x2, x2, x1
	add	x3, x3, #1
	cbnz	x2, 1b
	add	x7, x7, x3
	mov	x4, x7
	addr	x5, digits
2:	udiv	x2, x0, x1
	msub	x6, x2, x1, x0
	ldrb	w6, [x5, x6]
	strb	w6, [x4, #-1]!
	mov	x0, x2
	subs	x3, x3, #1
	b.ne	2b
	ret

/* Writes x0 in hexadecimal at x7, and leaves x7 after it. */
hex:
	addr	x1, hex_digits
	mov	x2, x0
	mov	x3, #0			/* how many digits */
1:	add	x3, x3, #1
	lsr	x2, x2, #4
	cbnz	x2, 1b
	add	x7, x7, x3
	mov	x4, x7
2:	and	x5, x0, #15
	ldrb	w5, [x1, x5]
	strb	w5, [x4, #-1]!
	lsr	x0, x0, #4
	subs	x3, x3, #1
	b.ne	2b
	ret

/* Installs the action for the signal in x0. */
act:
	addr	x1, action
	mov	x2, #0
	mov	x3, #8
	call_kernel rt_sigaction
	ret

/* Has SIGALRM sent once, a fiftieth of a second from now. */
timer:
	addr	x1, soon
	/* Falls through. */
/* The same when the times at x1 say. */
timer_as:
	mov	x0, #0			/* ITIMER_REAL */
	mov	x2, #0
	call_kernel setitimer
	ret

/* Equal when x22 and the low halves of v0 and v8 still hold the value. */
whole:
	ldr	x9, =VALUE
	cmp	x22, x9
	b.ne	1f
	fmov	x10, d0
	cmp	x10, x9
	b.ne	1f
	fmov	x10, d8
	cmp	x10, x9
1:	ret

/* Spoils every register the program checks after a signal: only the frame can bring them back. */
.macro	spoil
	mov	x19, #0
	mov	x20, #0
	mov	x21, #0
	mov	x22, #0
	mov	x23, #0
	mov	x24, #0
	mov	x25, #0
	mov	x26, #0
	mov	x27, #0
	mov	x28, #0
	mov	x29, #0
	movi	v0.2d, #0
	movi	v8.2d, #0
	movi	v9.2d, #0
	movi	v10.2d, #0
	movi	v11.2d, #0
	movi	v12.2d, #0
	movi	v13.2d, #0
	movi	v14.2d, #0
	movi	v15.2d, #0
.endm

/*
 * Entered with the signal in x0, its siginfo in x1 and its context in x2. It notes which signal
 * it ran for, when the frame is ARM64's: a pc, and the vector registers as the first record.
 * Then it spoils the registers the program checks, and returns through x30, to the way back
 * that the action named or, without one, to the kernel's own.
 */
handler:
	ldr	w9, [x1]		/* si_signo */
	cmp	w9, w0
	b.ne	1f
	ldr	x9, [x2, #UC_PC]
	cbz	x9, 1f
	ldr	w9, [x2, #UC_RECORDS]
	ldr	w10, =FPSIMD_MAGIC
	cmp	w9, w10
	b.ne	1f
	str_at	w0, seen
1:	spoil
	ret

/*
 * The handler of the fault. It notes the signal only when it runs on the stack for signals
 * and the frame says what happened: si_addr and the frame's fault_address are NOWHERE, and its
 * record of the syndrome says a data abort of user code, a write, to a page that is not there.
 * Whatever it finds, it sends the code on past the write, so that a wrong frame is a failed
 * check and not a loop. A fault anywhere else is nobody's check: it says where that was, and what
 * was touched, and ends the program.
 */
fault_handler:
	ldr	x9, [x2, #UC_PC]
	str_at	x9, fault_was_at
	addr	x10, fault_at
	cmp	x9, x10
	b.eq	1f
	addr	x10, probed_fault
	cmp	x9, x10
	b.ne	fault_elsewhere
1:	addr	x11, fault_told
	mov	w9, w0
	mov	x10, sp
	stp	x9, x10, [x11]
	ldr	x9, [x1, #16]		/* si_addr */
	ldr	x10, [x2, #UC_FAULT_ADDRESS]
	stp	x9, x10, [x11, #16]
	str	xzr, [x11, #32]
	ldr_at	x9, fault_goes_on
	str	x9, [x2, #UC_PC]
	mov	x9, sp
	addr	x10, alternate
	cmp	x9, x10
	b.lo	1f
	add	x10, x10, #ALTERNATE_SIZE
	cmp	x9, x10
	b.hs	1f
	mov	x10, #NOWHERE
	ldr	x9, [x1, #16]		/* si_addr */
	cmp	x9, x10
	b.ne	1f
	ldr	x9, [x2, #UC_FAULT_ADDRESS]
	cmp	x9, x10
	b.ne	1f
	/* The records follow one another, each with its magic number and size, up to one of 0. */
	add	x9, x2, #UC_RECORDS
	add	x11, x9, #4096
	ldr	w12, =ESR_MAGIC
2:	cmp	x9, x11
	b.hs	1f
	ldp	w10, w13, [x9]		/* magic, size */
	cbz	w10, 1f
	cmp	w10, w12
	b.eq	3f
	cbz	w13, 1f
	add	x9, x9, w13, uxtw
	b	2b
3:	ldr	x10, [x9, #8]		/* esr */
	str_at	x10, fault_told+32
	ubfx	x13, x10, #26, #6	/* the exception class */
	cmp	x13, #ESR_DATA_ABORT
	b.ne	1f
	tst	x10, #ESR_WRITE
	b.eq	1f
	and	x13, x10, #ESR_FAULT_KIND
	cmp	x13, #ESR_TRANSLATION
	b.ne	1f
	str_at	w0, seen
1:	spoil
	ret

fault_elsewhere:
	ldr	x19, [x1, #16]		/* si_addr */
	ldr	x20, [x2, #(UC_PC - 16)]	/* x30, before the stack pointer and the place */
	addr	x7, failure_room
	addr	x1, fault_line
	ldr	x2, =(fault_line_end - fault_line)
	bl	copy
	ldr_at	x0, fault_was_at
	bl	put_hex
	addr	x1, fault_touched
	ldr	x2, =(fault_touched_end - fault_touched)
	bl	copy
	mov	x0, x19
	bl	put_hex
	addr	x1, fault_called
	ldr	x2, =(fault_called_end - fault_called)
	bl	copy
	mov	x0, x20
	bl	put_hex
	mov	w9, #'\n'
	strb	w9, [x7], #1
	mov	x0, #1
	addr	x1, failure_room
	sub	x2, x7, x1
	call_kernel write
	mov	w19, #53
	b	failed

/* The fault of the probed write was not told right: says all that was, and fails with w19. */
probed_fault_failed:
	addr	x7, failure_room
	addr	x1, probed_told
	ldr	x2, =(probed_told_end - probed_told)
	bl	copy
	addr	x20, fault_told
	mov	x21, #0
1:	mov	w9, #' '
	strb	w9, [x7], #1
	ldr	x0, [x20, x21, lsl #3]
	bl	put_hex
	add	x21, x21, #1
	cmp	x21, #8
	b.lo	1b
	mov	w9, #'\n'
	strb	w9, [x7], #1
	mov	x0, #1
	addr	x1, failure_room
	sub	x2, x7, x1
	call_kernel write
	b	failed

/* The tenth check's handler: the word changes once the signal finds the program at the wait. */
wait_handler:
	ldr	x9, [x2, #UC_PC]
	addr	x10, broken_wait
	cmp	x9, x10
	b.ne	1f
	mov	w9, #1
	str_at	w9, broken_word
1:	ret

/*
 * The handler of the timer in the fifth case: it notes the signal as the first handler does,
 * then writes the byte the broken-off read waits for.
 */
pipe_handler:
	ldr	w9, [x1]		/* si_signo */
	cmp	w9, w0
	b.ne	1f
	str_at	w0, seen
1:	ldr_at	w0, pipe+4
	addr	x1, letter
	mov	x2, #1
	call_kernel write
	spoil
	ret

restorer:
	call_kernel rt_sigreturn
	udf	#0

/* A child runs what is at x19. Its process is x24 then, and how it ended goes to w0. */
forked:
	mov	x0, #SIGCHLD
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	cmp	x0, #0
	b.lt	1f
	b.eq	2f
	mov	x24, x0
	b	await
1:	ret
2:	br	x19

/* Opens a timeline of fences as x22. Negative, with the flags of that, when it could not. */
fence_timeline:
	mov	x0, #AT_FDCWD
	addr	x1, fence_path
	mov	x2, #O_RDWR
	mov	x3, #0
	call_kernel openat
	mov	x22, x0
	cmp	x0, #0
	ret

/* Makes the next fence of the timeline x22: what the kernel says of it is at fence_asked. */
fence_made:
	addr	x2, fence_asked
	stp	xzr, xzr, [x2]
	mov	x0, x22
	ldr	w1, =FENCE_CREATE
	call_kernel ioctl
	ret

/* Signals the fences of the timeline x22 up to number x1, without an error. */
fence_signalled:
	addr	x2, fence_asked
	stp	x1, xzr, [x2]
	mov	x0, x22
	ldr	w1, =FENCE_SIGNAL
	call_kernel ioctl
	ret

/* Waits for the sync file w0, for the time at x2: 1 when it was signalled, 0 when not. */
fence_waited:
	addr	x9, link_wait
	mov	w10, #1			/* POLLIN, and nothing came yet */
	stp	w0, w10, [x9]
	mov	x0, x9
	mov	x1, #1
	mov	x3, #0
	mov	x4, #8
	call_kernel ppoll
	tbnz	x0, #63, 1f
	addr	x9, link_wait
	ldrh	w0, [x9, #6]		/* what came: POLLIN alone is 1 */
1:	ret

/* What the sync file w0 tells, to w0: 1 when it was signalled, or its error. */
fence_status:
	addr	x2, fence_info
	str	wzr, [x2, #FENCE_STATUS]
	str	wzr, [x2, #FENCE_COUNT]
	ldr	w1, =FENCE_INFO
	call_kernel ioctl
	addr	x2, fence_info
	ldr	w0, [x2, #FENCE_STATUS]
	ret

/* Makes a process; what clone returns is in x0. */
time_fork:
	mov	x0, #SIGCHLD
	mov	x1, #0
	mov	x2, #0
	mov	x3, #0
	mov	x4, #0
	call_kernel clone
	ret

/* Where the vDSO has the function whose name is at x0, to x0, or 0. */
vdso_symbol:
	ldr_at	x9, vdso_hash
	ldr	w9, [x9, #4]		/* how many symbols */
	ldr_at	x10, vdso_symbols
	ldr_at	x11, vdso_strings
1:	cbz	w9, 4f
	ldr	w12, [x10]
	add	x12, x12, x11
	mov	x13, x0
2:	ldrb	w14, [x12], #1
	ldrb	w15, [x13], #1
	cmp	w14, w15
	b.ne	3f
	cbnz	w14, 2b
	ldr	x14, [x10, #8]
	cbz	x14, 3f
	ldr_at	x0, vdso_at
	add	x0, x0, x14
	ret
3:	add	x10, x10, #24
	sub	w9, w9, #1
	b	1b
4:	mov	x0, #0
	ret

/* The time through the vDSO, in nanoseconds, to x0. It keeps what a function keeps. */
time_inside:
	stp	x29, x30, [sp, #-32]!
	mov	x29, sp
	mov	x0, #CLOCK_MONOTONIC
	add	x1, sp, #16
	ldr_at	x9, vdso_clock
	blr	x9
	sxtw	x0, w0
	cbnz	x0, 1f
	ldp	x9, x10, [sp, #16]
	ldr	x11, =1000000000
	madd	x0, x9, x11, x10
1:	ldp	x29, x30, [sp], #32
	ret

/* The same by a system call. */
time_asked:
	sub	sp, sp, #16
	mov	x0, #CLOCK_MONOTONIC
	mov	x1, sp
	call_kernel clock_gettime
	ldp	x9, x10, [sp], #16
	ldr	x11, =1000000000
	madd	x0, x9, x11, x10
	ret

/* x0 is not 0 when the vDSO's time is not between those of a call before and one after. */
time_between:
	stp	x29, x30, [sp, #-32]!
	stp	x20, x21, [sp, #16]
	bl	time_asked
	mov	x20, x0
	bl	time_inside
	mov	x21, x0
	bl	time_asked
	cmp	x21, x20
	ccmp	x0, x21, #0, hs		/* no carry when the vDSO's is earlier */
	cset	x0, lo
	ldp	x20, x21, [sp, #16]
	ldp	x29, x30, [sp], #32
	ret

/*
 * One of the processes that look at the time in turn: under the lock, what it sees is no earlier
 * than what the last one saw. Every fourth look is a call.
 */
time_looker:
	ldr_at	x23, time_shared
	mov	w22, #TIME_LOOKS
	mov	w24, #7
1:	ldaxr	w9, [x23]		/* TIME_LOCK */
	cbnz	w9, 2f
	mov	w9, #1
	stxr	w10, w9, [x23]
	cbz	w10, 3f
	b	1b
2:	clrex
	call_kernel sched_yield
	b	1b
3:	tst	w22, #3
	b.eq	4f
	bl	time_inside
	b	5f
4:	bl	time_asked
5:	ldr	x9, [x23, #TIME_LAST]
	cmp	x0, x9
	b.hs	6f
	mov	w24, #1
6:	str	x0, [x23, #TIME_LAST]
	stlr	wzr, [x23]
	subs	w22, w22, #1
	b.ne	1b
time_child_ends:
	mov	w0, w24
	call_kernel exit_group
	udf	#0

/*
 * Moves [vvar] and [vdso] elsewhere, side by side, reads the time there, and takes a signal whose
 * handler returns through the vDSO. Where the kernel has them stay, moving them fails, and
 * nothing is moved.
 */
time_mover:
	mov	w24, #1
	mov	x0, #0
	mov	x1, #(64 * PAGE)
	mov	x2, #0
	mov	x3, #MAP_OWN
	mov	x4, #-1
	mov	x5, #0
	call_kernel mmap
	tbnz	x0, #63, time_child_ends
	mov	x22, x0
	ldr_at	x0, vdso_at
	sub	x0, x0, #(VVAR_PAGES * PAGE)
	mov	x1, #(VVAR_PAGES * PAGE)
	mov	x2, #(VVAR_PAGES * PAGE)
	mov	x3, #3			/* MAYMOVE, FIXED */
	mov	x4, x22
	call_kernel mremap
	cmn	x0, #1			/* EPERM */
	b.eq	1f
	cmp	x0, x22
	b.ne	time_child_ends
	/* The vDSO's length: its first segment's, in whole pages. */
	ldr_at	x0, vdso_at
	ldr	x9, [x0, #32]
	add	x9, x9, x0
	ldr	x1, [x9, #40]
	add	x1, x1, #(PAGE - 1)
	and	x1, x1, #~(PAGE - 1)
	mov	x2, x1
	mov	x3, #3
	add	x4, x22, #(VVAR_PAGES * PAGE)
	call_kernel mremap
	add	x4, x22, #(VVAR_PAGES * PAGE)
	cmp	x0, x4
	b.ne	time_child_ends
	ldr_at	x9, vdso_at
	sub	x9, x0, x9
	ldr_at	x10, vdso_clock
	add	x10, x10, x9
	str_at	x10, vdso_clock
1:	bl	time_between
	cbnz	x0, time_child_ends
	/* The action names no way back. */
	addr	x9, handler
	str_at	x9, action
	mov	x9, #SA_SIGINFO
	str_at	x9, action+8
	mov	x0, #SIGUSR1
	bl	act
	cbnz	x0, time_child_ends
	str_at	wzr, seen
	call_kernel getpid
	mov	x1, #SIGUSR1
	call_kernel kill
	ldr_at	w9, seen
	cmp	w9, #SIGUSR1
	b.ne	time_child_ends
	mov	w24, #7
	b	time_child_ends

/*
 * Makes a time namespace whose clock is ahead, and a process in it, which looks. The one in it
 * then waits on a futex until a time of its clock, which comes when that clock says so, and until
 * one far off, from which this process wakes it: one outside the namespace.
 */
time_namespace:
	mov	w24, #1
	mov	x0, #CLONE_NEWTIME
	call_kernel unshare
	cbnz	x0, time_child_ends
	mov	w24, #2
	mov	x0, #AT_FDCWD
	addr	x1, offsets_path
	mov	x2, #1			/* O_WRONLY */
	mov	x3, #0
	call_kernel openat
	tbnz	x0, #63, time_child_ends
	addr	x1, offsets_said
	mov	x2, #(offsets_said_end - offsets_said)
	call_kernel write
	ldr	x9, =(offsets_said_end - offsets_said)
	cmp	x0, x9
	b.ne	time_child_ends
	ldr_at	x23, time_shared
	bl	time_inside
	str	x0, [x23, #TIME_BEFORE]
	mov	w24, #3
	bl	time_fork
	tbnz	x0, #63, time_child_ends
	cbnz	x0, 1f
	mov	w24, #4
	bl	time_inside
	ldr	x9, [x23, #TIME_BEFORE]
	sub	x0, x0, x9
	ldr	x10, =NAMESPACE_LATER
	cmp	x0, x10
	b.lt	time_child_ends
	/* Not added twice either. */
	lsl	x10, x10, #1
	cmp	x0, x10
	b.ge	time_child_ends
	mov	w24, #5
	bl	time_between
	cbnz	x0, time_child_ends
	mov	w24, #6
	bl	time_inside
	ldr	x9, =10000000
	add	x25, x0, x9
	mov	x0, x25
	add	x1, x23, #TIME_ALONE
	bl	time_waits
	cmn	x0, #110		/* ETIMEDOUT */
	b.ne	time_child_ends
	bl	time_inside
	cmp	x0, x25
	b.lt	time_child_ends
	mov	w24, #8
	bl	time_inside
	ldr	x9, =60000000000
	add	x0, x0, x9
	add	x1, x23, #TIME_WORD
	bl	time_waits
	cbnz	x0, time_child_ends
	mov	w24, #7
	b	time_child_ends
1:	mov	x24, x0
	/* Until a wake finds it, or twenty seconds went by: it then says itself that none did. */
	mov	w25, #20000
2:	add	x0, x23, #TIME_WORD
	mov	x1, #FUTEX_WAKE
	mov	x2, #1
	call_kernel futex
	cmp	x0, #1
	b.eq	3f
	ldr	x9, =1000000
	stp	xzr, x9, [sp, #-16]!
	mov	x0, sp
	mov	x1, #0
	call_kernel nanosleep
	add	sp, sp, #16
	subs	w25, w25, #1
	b.ne	2b
3:	str_at	wzr, child_status
	bl	await
	lsr	w24, w0, #8
	b	time_child_ends

/*
 * Waits on the futex at x1 until x0 nanoseconds of the process's own monotonic clock, and leaves
 * what the call returned in x0.
 */
time_waits:
	ldr	x10, =1000000000
	udiv	x9, x0, x10
	msub	x10, x9, x10, x0
	stp	x9, x10, [sp, #-16]!
	mov	x0, x1
	mov	x1, #FUTEX_WAIT_BITSET
	mov	x2, #0
	mov	x3, sp
	mov	x4, #0
	mov	x5, #0xffffffff
	call_kernel futex
	add	sp, sp, #16
	ret

/* Waits for process x24 to stop or end; its status goes to w0. */
await:
	mov	x0, x24
	addr	x1, child_status
	mov	x2, #0
	mov	x3, #0
	call_kernel wait4
	ldr_at	w0, child_status
	ret

/* Reads the registers of process x24, as struct user_pt_regs, to seen_regs. */
look:
	addr	x3, a_iov
	addr	x9, seen_regs
	str	x9, [x3]
	mov	x9, #REGS_SIZE
	str	x9, [x3, #8]
	mov	x0, #GETREGSET
	mov	x2, #NT_PRSTATUS
/* Asks x0 of process x24 with x2 and x3. Zero when it was done. */
ask:
	mov	x1, x24
	call_kernel ptrace
	cmp	x0, #0
	ret

/* Opens the file named at x0, new and empty, as x22. */
open_new:
	mov	x1, x0
	mov	x0, #AT_FDCWD
	mov	x2, #(O_RDWR | O_CREAT | O_TRUNC)
	mov	x3, #0600
	call_kernel openat
	mov	x22, x0
	cmp	x0, #0
	ret

/* Maps the first x1 bytes of file x22, to be read and written, as x3 says. */
map_file:
	mov	x0, #0
	mov	x2, #3
	mov	x4, x22
	mov	x5, #0
	call_kernel mmap
	cmp	x0, #0
	ret

/* The time now, to the timespec at x1. */
now:
	mov	x0, #CLOCK_MONOTONIC
	call_kernel clock_gettime
	ret

/*
 * Writes the x2 bytes at x1, with the nanoseconds since `began` over x3 in the digits that
 * end at x7.
 */
say_cost:
	mov	x11, x1
	mov	x12, x2
	mov	x13, x3
	mov	x14, x7
	mov	x0, #CLOCK_MONOTONIC
	addr	x1, ended
	call_kernel clock_gettime
	addr	x9, began
	addr	x10, ended
	ldp	x0, x1, [x10]
	ldp	x2, x3, [x9]
	sub	x0, x0, x2
	ldr	x4, =1000000000
	mul	x0, x0, x4
	add	x0, x0, x1
	sub	x0, x0, x3
	udiv	x0, x0, x13
	mov	x4, #10
1:	udiv	x5, x0, x4
	msub	x6, x5, x4, x0
	add	w6, w6, #'0'
	strb	w6, [x14, #-1]!
	mov	x0, x5
	cbnz	x0, 1b
	mov	x0, #1
	mov	x1, x11
	mov	x2, x12
	call_kernel write
	ret

/*
 * Reads the file named at x0 into text, as far as that has room, and leaves the number of
 * bytes in x25. Negative when the file could not be read, with the flags of that.
 */
read_whole:
	mov	x1, x0
	mov	x0, #AT_FDCWD
	mov	x2, #0
	mov	x3, #0
	call_kernel openat
	cmp	x0, #0
	b.lt	2f
	mov	x10, x0
	mov	x25, #0
1:	mov	x0, x10
	addr	x1, text
	add	x1, x1, x25
	mov	x2, #TEXT_SIZE
	sub	x2, x2, x25
	call_kernel read
	cmp	x0, #0
	b.lt	2f
	b.eq	3f
	add	x25, x25, x0
	b	1b
3:	mov	x0, x10
	call_kernel close
	cmp	x0, #0
2:	ret

/* How many times the x2 bytes at x1 are in the x25 bytes read into text, to x0. */
count:
	mov	x0, #0
	addr	x3, text
	add	x4, x3, x25
	sub	x4, x4, x2		/* the last place a match can start */
1:	cmp	x3, x4
	b.hi	4f
	mov	x5, #0
2:	cmp	x5, x2
	b.eq	3f
	ldrb	w6, [x3, x5]
	ldrb	w16, [x1, x5]
	cmp	w6, w16
	b.ne	5f
	add	x5, x5, #1
	b	2b
3:	add	x0, x0, #1
5:	add	x3, x3, #1
	b	1b
4:	ret

/*
 * A connection of kind x24 at the address at x25, of which this program has both ends: what it
 * writes to the one it reads from the other.
 */
connected:
	stp	x29, x30, [sp, #-16]!
	bl	a_socket
	mov	x22, x0
	mov	x8, #SYS_bind
	bl	with_address
	mov	w19, #59
	cbnz	x0, failed
	mov	x0, x22
	mov	x1, #1
	call_kernel listen
	cbnz	x0, failed
	mov	x23, x22
	bl	a_socket
	mov	x22, x0
	mov	x8, #SYS_connect
	bl	with_address
	mov	w19, #60
	cbnz	x0, failed
	mov	x0, x22
	addr	x1, word
	ldr	x2, =(word_end - word)
	call_kernel write
	ldr	x9, =(word_end - word)
	cmp	x0, x9
	b.ne	failed
	mov	x0, x23
	mov	x1, #0
	mov	x2, #0
	call_kernel accept
	mov	w19, #68
	cmp	x0, #0
	b.lt	failed
	mov	x10, x0
	addr	x1, text
	ldr	x2, =(word_end - word)
	call_kernel read
	ldr	x9, =(word_end - word)
	cmp	x0, x9
	b.ne	failed
	ldr_at	x9, word
	ldr_at	x11, text
	cmp	x9, x11
	b.ne	failed
	mov	x0, x10			/* close, all three */
	call_kernel close
	mov	x0, x22
	call_kernel close
	mov	x0, x23
	call_kernel close
	ldp	x29, x30, [sp], #16
	ret

a_socket:
	mov	x0, x24
	mov	x1, #SOCK_STREAM
	mov	x2, #0
	call_kernel socket
	mov	w19, #57
	cmp	x0, #0
	b.lt	failed
	ret

/* The call x8 of socket x22 with the address at x25, which says what kind it is. */
with_address:
	mov	x0, x22
	mov	x1, x25
	mov	x2, #16
	ldrh	w9, [x25]
	cmp	w9, #AF_INET6
	b.ne	1f
	mov	x2, #28
1:	svc	#0
	ret

/*
 * Whether the first two pages at x25 are the file's at x23, which begin with '0', but for the
 * letter w2 at the start of each: the flags are those of equal then. Spends x3-x7.
 */
copies_hold:
	mov	x3, #0
1:	add	x4, x23, x3
	add	x5, x25, x3
	ldr	x6, [x4]
	and	w7, w6, #0xff
	cmp	w7, #'0'
	b.ne	2f
	bfi	x6, x2, #0, #8
	ldr	x7, [x5]
	cmp	x6, x7
	b.ne	2f
	ldr	x6, [x4, #(PAGE - 8)]
	ldr	x7, [x5, #(PAGE - 8)]
	cmp	x6, x7
	b.ne	2f
	add	x3, x3, #PAGE
	cmp	x3, #(2 * PAGE)
	b.ne	1b
2:	ret

/* The twenty-sixth check's child has its maker's copies, and writes to its own. */
copies_child:
	mov	w2, #'x'
	bl	copies_hold
	mov	w19, #9
	b.ne	check_failed
	mov	w2, #'y'
	strb	w2, [x25]
	add	x10, x25, #PAGE
	strb	w2, [x10]
	bl	copies_hold
	mov	w19, #10
	b.ne	check_failed
	mov	w19, #7
	b	failed

/* The twenty-sixth check's child runs this program again, from the disk. */
from_disk:
	addr	x0, image_program
	addr	x1, own_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #56
	b	failed

/* Another runs the program that asks for memory in certain places. */
places_from_disk:
	addr	x0, places_path
	addr	x1, places_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #56
	b	failed

/* Its last child runs the program that times the kernel's answers, for a tenth of the rounds. */
cost_from_disk:
	addr	x0, cost_path
	addr	x1, cost_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #56
	b	failed

/* And one the program whose threads another process stops. */
traced_from_disk:
	addr	x0, traced_path
	addr	x1, traced_arguments
	mov	x2, #0
	call_kernel execve
	mov	w19, #56
	b	failed

/* The thirty-ninth check's child has /data go back to what it was before a checkpoint. */
checkpoint_from_disk:
	addr	x1, checkpoint_arguments
	b	1f
full_checkpoint_from_disk:
	addr	x1, full_checkpoint_arguments
	b	1f
unwritten_from_disk:
	addr	x1, unwritten_arguments
1:	addr	x0, checkpoint_path
	mov	x2, #0
	call_kernel execve
	mov	w19, #9
	b	failed

/* The faults this process took so far, to x22. */
faults:
	mov	x0, #0			/* RUSAGE_SELF */
	addr	x1, usage
	call_kernel getrusage
	ldr_at	x22, usage+USAGE_FAULTS
	ret

/* The microseconds this process ran in its own code so far, to x0. */
own_time:
	stp	x29, x30, [sp, #-16]!
	bl	faults
	ldp	x29, x30, [sp], #16
	ldr_at	x0, usage
	ldr_at	x1, usage+8
	mov	x2, #0x4240			/* 1000000 */
	movk	x2, #0xf, lsl #16
	madd	x0, x0, x2, x1
	ret

/* Where the instruction at x0 is in this program's file, or -1 when it is in none of it. */
in_file:
	addr	x2, __ehdr_start
	ldr	x3, [x2, #32]		/* e_phoff */
	add	x3, x3, x2
	ldrh	w4, [x2, #56]		/* e_phnum */
1:	ldr	w5, [x3]
	cmp	w5, #1			/* PT_LOAD */
	b.ne	2f
	ldr	x6, [x3, #16]		/* p_vaddr */
	subs	x5, x0, x6
	b.lo	2f
	ldr	x6, [x3, #32]		/* p_filesz */
	cmp	x5, x6
	b.lo	3f
2:	add	x3, x3, #56
	subs	w4, w4, #1
	b.ne	1b
	mov	x0, #-1
	ret
3:	ldr	x6, [x3, #8]		/* p_offset */
	add	x0, x5, x6
	ret

/* What the event of the file x0 counted, or -1. */
counted:
	addr	x1, count_read
	mov	x2, #8
	call_kernel read
	cmp	x0, #8
	b.ne	1f
	ldr_at	x0, count_read
	ret
1:	mov	x0, #-1
	ret

/*
 * The thirty-first check's program, in BPF's instructions: what to do, the registers (the source
 * in the high half), an offset and a number. Then what the kernel is asked to load, and to tell.
 */
	.data
	.balign	8
packet_program:
	.byte	0x61, 0x12; .short 76; .long 0		/* r2 = where the packet begins */
	.byte	0x61, 0x13; .short 80; .long 0		/* r3 = where it ends */
	.byte	0xbf, 0x24; .short 0; .long 0		/* r4 = r2 */
	.byte	0x07, 0x04; .short 0; .long 34		/* r4 += 34 */
	.byte	0x2d, 0x34; .short 1; .long 0		/* if r4 > r3, pass over one */
	.byte	0x61, 0x20; .short 28; .long 0		/* r0 = the four bytes at r2 + 28 */
	.byte	0xb7, 0x00; .short 0; .long 0		/* r0 = 0 */
	.byte	0x95, 0x00; .short 0; .long 0		/* the end */
packet_program_end:
large_map:
	.long	1			/* BPF_MAP_TYPE_HASH */
	.long	4			/* key_size */
	.long	LARGE_SIZE		/* value_size */
	.long	LARGE_ELEMENTS		/* max_entries */
	.long	1			/* BPF_F_NO_PREALLOC */
large_map_end:
	.balign	8
large_put:
	.quad	0			/* map_fd */
	.quad	0			/* key */
	.quad	0			/* value */
	.quad	0			/* BPF_ANY */
large_key:
	.long	0
	.balign	8
packet_load:
	.long	3					/* BPF_PROG_TYPE_SCHED_CLS */
	.long	(packet_program_end - packet_program) / 8
	.quad	0, 0					/* the program, its license */
	.skip	24
packet_load_end:
packet_ask:
	.long	0, 24					/* the program, the length of what is told */
	.quad	0
packet_told:
	.skip	24

/*
 * The thirty-seventh check's program for packets, and what it keeps: how many bytes they had, the
 * number of the last one's network, and whether they are refused.
 */
	.balign	8
counter_program:
	.byte	0xbf, 0x16; .short 0; .long 0		/* r6 = r1, the packet */
	.byte	0x62, 0x0a; .short -4; .long 0		/* the key is 0, on the stack */
	.byte	0xbf, 0xa2; .short 0; .long 0		/* r2 = r10 */
	.byte	0x07, 0x02; .short 0; .long -4		/* r2 += -4 */
	.byte	0x18, 0x11; .short 0			/* r1 = the map */
counter_at:
	.long	0
	.quad	0
	.byte	0x85, 0x00; .short 0; .long 1		/* bpf_map_lookup_elem */
	.byte	0x55, 0x00; .short 1; .long 0		/* if r0 != 0, pass over one */
	.byte	0x95, 0x00; .short 0; .long 0		/* the end: no */
	.byte	0x61, 0x61; .short 0; .long 0		/* r1 = its length */
	.byte	0xdb, 0x10; .short 0; .long 0		/* add r1 to the first, atomically */
	.byte	0x61, 0x61; .short 40; .long 0		/* r1 = its network's number */
	.byte	0x7b, 0x10; .short 8; .long 0		/* the second = r1 */
	.byte	0x79, 0x00; .short 16; .long 0		/* r0 = the third */
	.byte	0x57, 0x00; .short 0; .long 1		/* r0 &= 1 */
	.byte	0xa7, 0x00; .short 0; .long 1		/* r0 ^= 1 */
	.byte	0x95, 0x00; .short 0; .long 0		/* the end */
counter_program_end:
counter_map:
	.long	2			/* BPF_MAP_TYPE_ARRAY */
	.long	4			/* key_size */
	.long	24			/* value_size */
	.long	1			/* max_entries */
	.long	0
counter_map_end:
counter_key:
	.long	0
	.balign	8
counter_load:
	.long	8					/* BPF_PROG_TYPE_CGROUP_SKB */
	.long	(counter_program_end - counter_program) / 8
	.quad	0, 0					/* the program, its license */
	.skip	24
counter_load_end:
counter_attach:
	.long	0, 0, 0, 0				/* the group, the program, which way */
connect_program:
	.byte	0xb7, 0x00; .short 0; .long 1		/* r0 = 1: it may */
	.byte	0x95, 0x00; .short 0; .long 0		/* the end */
connect_program_end:
	.balign	8
connect_load:
	.long	18					/* BPF_PROG_TYPE_CGROUP_SOCK_ADDR */
	.long	(connect_program_end - connect_program) / 8
	.quad	0, 0					/* the program, its license */
	.skip	44
	.long	10					/* BPF_CGROUP_INET4_CONNECT */
connect_load_end:
connect_attach:
	.long	0, 0, 10, 0				/* the group, the program, which way */
counter_value:
	.quad	0, 0, 0, 0				/* the map, the key, the value */
counted_packets:
	.quad	0, 0, 0

/* The thirty-third check: the event it asks for, what its function works with, and BPF's word. */
	.balign	8
probe_event:
	.long	0, EVENT_SIZE
	.skip	EVENT_SIZE - 8
probed_to:
	.quad	probed_inner
	.balign	16
probe_word:
	.long	PROBE_VALUE, 0, 0, 0
probe_text:
	.ascii	"probe"
probe_copy:
	.skip	5
	.balign	8
small_load:
	.long	0, 2			/* the kind, and two instructions */
	.quad	0, 0			/* the program, its license */
	.skip	24
small_load_end:
/* The forty-third check's event: a probe that takes a sample each time. */
	.balign	8
sample_event:
	.long	0, SAMPLE_EVENT_SIZE	/* the kind, as the probes' above, and the size */
	.quad	0			/* the start of a function, not its return */
	.quad	1			/* a sample each time */
	.quad	SAMPLE_REGS_AND_STACK
	.quad	0, 0			/* what a read gives, and no flags */
	.long	0, 0
	.quad	0, 0			/* the file and the place in it */
	.quad	0
	.quad	SAMPLED_REGISTERS
	.long	SAMPLE_STACK, 0

	.section .rodata
	.balign	8
sysfs_name:
	.asciz	"sysfs"
sysfs_dir:
	.asciz	"/sys"
probe_kind_path:
	.asciz	"/sys/bus/event_source/devices/uprobe/type"
packet_license:
	.asciz	"Apache 2.0"
/* The twenty-fifth check: a timer that goes off once, in a millisecond, and what is told. */
	.balign	8
once_soon:
	.quad	0, 0, 0, 1000000
/* The twenty-eighth check: a file the host gave, and what is said of it. */
first_path:
	.asciz	"/first.txt"
first_line:
	.ascii	"init: the host's first files are here\n"
first_line_end:
/* The twenty-seventh check: the guest's own network device, to be turned on, and two addresses. */
	.balign	8
loopback:
	.ascii	"lo"
	.skip	14
	.quad	1, 0, 0
at_four:
	.short	AF_INET
	.byte	0x1b, 0x58, 127, 0, 0, 1
	.quad	0
at_six:
	.short	AF_INET6
	.byte	0x1b, 0x59
	.long	0
	.skip	15
	.byte	1
	.long	0
/* The fifty-seventh check: two settings, and what they are. */
lists_path:
	.asciz	"/proc/sys/vm/percpu_pagelist_high_fraction"
lists_are:
	.ascii	"1048576\n"
lists_are_end:
compacting_path:
	.asciz	"/proc/sys/vm/compaction_proactiveness"
compacting_is:
	.ascii	"0\n"
compacting_is_end:
/* The fifty-sixth check's names, and what the loop device is told (struct loop_config). */
loop_control_path:
	.asciz	"/loop-control"
inner_disk:
	.asciz	"/inner-disk"
inner_dir:
	.asciz	"/inner"
inner_type:
	.asciz	"ext4"
payload_path:
	.asciz	"/image/payload.img"
holes_path:
	.asciz	"/image/holes.img"
erofs_path:
	.asciz	"/image/payload.erofs"
inner_begins:
	.asciz	"fsoffset=4096"
data_payload_path:
	.asciz	"/data/payload.img"
data_erofs_path:
	.asciz	"/data/payload.erofs"
secret_payload_path:
	.asciz	"/data/the-thirty-ninth-checks-folder/payload.img"
data_shown_line:
	.ascii	"init: file systems in files of /data have the host's pages\n"
data_shown_line_end:
checked_path:
	.asciz	"/image/checked.img"
checked_table:
	.asciz	"/image/checked.table"
data_checked_path:
	.asciz	"/data/checked.img"
changed_path:
	.asciz	"/image/changed.img"
changed_table:
	.asciz	"/image/changed.table"
image_table:
	.asciz	"/image/image.table"
emptied_path:
	.asciz	"/image/lost.img"
emptied_table:
	.asciz	"/image/lost.table"
data_changed_path:
	.asciz	"/data/changed.img"
mapper_path:
	.asciz	"/mapper-control"
verity_disk:
	.asciz	"/verity-disk"
/* Eight bytes, with the zero. */
verity_name:
	.asciz	"checked"
checked_line:
	.ascii	"init: a file system behind dm-verity in a file of /data has the host's pages, and a changed page is an error\n"
checked_line_end:
inner_numbers:
	.asciz	"/inner/numbers.txt"
inner_again:
	.asciz	"/inner/again.txt"
inner_gap:
	.asciz	"/inner/gap.txt"
	.balign	8
gap_lines:
	.ascii	"0000000\n0001024\n"
	.data
/* The fifty-ninth check: where it listens, the options of its sockets, and its file system. */
	.balign	8
held_address:
	.short	AF_INET, 0
	.byte	127, 0, 0, 1
	.skip	8
held_length:
	.long	16
held_small:
	.long	4096
held_one:
	.long	1
fuse_node:
	.asciz	"/fuse-device"
fuse_dir:
	.asciz	"/fuse"
fuse_type:
	.asciz	"fuse"
fuse_options:
	.asciz	"fd=99,rootmode=40000,user_id=0,group_id=0"

	.balign	8
inner_type_at:
	.quad	inner_type
/* The program writes the file's number into it. */
inner_config:
	.long	0, PAGE				/* the file, and the device's block */
	.quad	0, 0, 0, PAGE, 0		/* where in the file it begins */
	.long	0, 0, 0, LOOP_ONCE
	.skip	240
/* What the device mapper is told: its header, the one target of the disk, and that one's table. */
	.balign	8
verity_about:
	.skip	DM_IOCTL_SIZE
	.quad	0, VERITY_SECTORS
	.long	0, 0
	.ascii	"verity"
	.skip	10
verity_table:
	.skip	VERITY_TABLE
	.section .rodata
	.balign	8
/* The fifty-fifth check's ring: a page to a block, and how many frames (struct tpacket_req). */
ring_about:
	.long	PAGE, RING_PAGES, RING_FRAME, RING_SIZE / RING_FRAME
ring_about_end:
/* The twenty-sixth check's disk, and the line of its long file that it reads. */
number_there:
	.ascii	"0027137\n"
disk_path:
	.asciz	"/disk"
image_dir:
	.asciz	"/image"
image_type:
	.asciz	"erofs"
image_options:
	.ascii	"dax=always"
image_options_end:
	.byte	0
mounts_path:
	.asciz	"/proc/mounts"
numbers_path:
	.asciz	"/image/numbers.txt"
image_program:
	.asciz	"/image/init"
places_path:
	.asciz	"/image/places"
cost_path:
	.asciz	"/image/cost"
traced_path:
	.asciz	"/image/traced"
checkpoint_path:
	.asciz	"/image/checkpoint"
full_word:
	.asciz	"full"
kept_word:
	.asciz	"kept"
cost_check:
	.asciz	"check"
/* What the host process is given for the eighteenth check. */
shared_name:
	.asciz	"shared"
shared_dir:
	.asciz	"/host"
twice_dir:
	.asciz	"/twice"
twice_path:
	.asciz	"/twice/mapped.txt"
shared_type:
	.asciz	"hosted"
shared_options:
	.asciz	"uid=1000,gid=1000"
/* The records of the host's files: where they are kept, and the folder mounted with them. */
records_dir:
	.asciz	"/records"
records_type:
	.asciz	"tmpfs"
nothing_more:
	.byte	0
recorded_dir:
	.asciz	"/recorded"
recorded_options:
	.asciz	"uid=1000,gid=1000,records=/records"
recorded_path:
	.asciz	"/recorded/kept.txt"
replaced_path:
	.asciz	"/host/kept.txt"
taken_path:
	.asciz	"/recorded/word.txt"
/* How a file system is shut down: with nothing of it written first. */
	.balign	4
shutdown_how:
	.long	2
word_path:
	.asciz	"/host/word.txt"
absent_path:
	.asciz	"/host/inner/word.txt"
made_path:
	.asciz	"/host/made.txt"
moved_path:
	.asciz	"/host/inner/moved.txt"
	.balign	8
spare_range:
	.quad	2 * PAGE, PAGE
fence_path:
	.asciz	"/fences"
fences_line:
	.ascii	"init: a fence waited for another process, and a killed program's ended with an error\n"
fences_line_end:
misc_path:
	.asciz	"/proc/misc"
link_path:
	.asciz	"/to-host"
pressure_path:
	.asciz	"/proc/pressure/memory"
/* A trigger a program without privilege may set on any host: a window of whole seconds by two. */
pressure_trigger:
	.ascii	"some 150000 2000000"
pressure_trigger_end:
render_path:
	.asciz	"/dev/dri/renderD128"
/* The fifty-fourth check's other words. */
time_agrees:
	.ascii	"init: the time is one in every process, and a time namespace's own there\n"
time_agrees_end:
maps_path:
	.asciz	"/proc/self/maps"
offsets_path:
	.asciz	"/proc/self/timens_offsets"
offsets_said:
	.ascii	"1 1000 0\n"
offsets_said_end:
vdso_name:
	.ascii	"[vdso]"
vdso_name_end:
vvar_name:
	.ascii	"[vvar]"
vvar_name_end:
/* The names the vDSO has; the first is the one this program calls. */
vdso_names:
	.asciz	"__kernel_clock_gettime"
	.asciz	"__kernel_gettimeofday"
	.asciz	"__kernel_clock_getres"
	.asciz	"__kernel_rt_sigreturn"
	.byte	0
/* The fifty-second check's file of what the kernel told the program when it started. */
auxv_path:
	.asciz	"/proc/self/auxv"
sensors_path:
	.asciz	"/to-sensors"
peer_path:
	.asciz	"/host/peer.addr"
far_path:
	.asciz	"/host/far.addr"
echo_path:
	.asciz	"/host/echo.addr"
ping_groups_path:
	.asciz	"/proc/sys/net/ipv4/ping_group_range"
ping_groups:
	.ascii	"0 2147483647\n"
ping_groups_end:
echo_request:
	.byte	8, 0			/* an echo request */
	.short	0, 0			/* its sum and its identifier, which the kernel makes */
	.byte	0, 1			/* its number */
	.ascii	"dsx ping"
echo6_request:
	.byte	128, 0			/* the same of ICMPv6 */
	.short	0, 0
	.byte	0, 1
	.ascii	"dsx ping"
called:
	.ascii	"calling\n"
called_line:
	.ascii	"init: somebody elsewhere connected to the guest\n"
called_line_end:
far_line:
	.ascii	"init: another computer answered\n"
far_line_end:
	.balign	4
probe_one:
	.long	1
spare_path:
	.asciz	"/spare"
meta_path:
	.asciz	"/meta"
meta_root:
	.asciz	"/meta_root"
meta_options:
	.asciz	"discard,noinit_itable,no_prefetch_block_bitmaps"
freed_path:
	.asciz	"/meta_root/freed"
ext4_name:
	.asciz	"ext4"
data_root:
	.asciz	"/data"
data_name:
	.asciz	"hosted_data"
data_options:
	.asciz	"contents=shared/contents"
data_folder:
	.asciz	"/data/the-thirty-ninth-checks-folder"
kept_path:
	.asciz	"/data/the-thirty-ninth-checks-folder/kept"
big_path:
	.asciz	"/data/the-thirty-ninth-checks-folder/big"
big_below_path:
	.asciz	"/meta_root/the-thirty-ninth-checks-folder/big"
apart_path:
	.asciz	"/data/the-thirty-ninth-checks-folder/apart"
gone_data_path:
	.asciz	"/data/the-thirty-ninth-checks-folder/gone"
contents_dir:
	.asciz	"/host/contents/"
hex_digits:
	.ascii	"0123456789abcdef"
plain:
	.ascii	"DSXPLAIN"
synced_line:
	.ascii	"init: a file of /data was written and synced\n"
synced_line_end:
survived_line:
	.ascii	"init: what /data synced was there after the kernel ended\n"
survived_line_end:
full_line:
	.ascii	"init: folders made on a full volume were removed and written\n"
full_line_end:
full_end_line:
	.ascii	"init: /data was unmounted on a full volume\n"
full_end_line_end:
near_line:
	.ascii	"init: a file took what the host's volume had for the guest, and was refused the rest\n"
near_line_end:
pieces_line:
	.ascii	"init: what a file on the disk of /data let go of in small parts is the host's again\n"
pieces_line_end:
holes_line:
	.ascii	"init: what a file of /data let go of in small parts is the host's again\n"
holes_line_end:
halves_line:
	.ascii	"init: what files of /data let go of before and after a cut is the host's again\n"
halves_line_end:
broken_path:
	.asciz	"/data/broken"
longer_path:
	.asciz	"/data/longer"
tree_path:
	.asciz	"/data/tree"
	.balign	8
/* A struct fsverity_enable_arg: version 1, SHA-256, blocks of 4 KiB, no salt and no signature. */
tree_wanted:
	.long	1, 1, 4096, 0
	.skip	112
left_path:
	.asciz	"/data/left"
near_path:
	.asciz	"/data/near"
	.data
/* A file of /data with holes, by the digit at its end. */
parts_path:
	.ascii	"/data/parts"
parts_number:
	.asciz	"0"
	.balign	4
pieces_round:
	.long	0
/* A folder the full volume has room for, by its number in letters. */
full_path:
	.ascii	"/data/full-"
full_number:
	.asciz	"aaaa"
	.section .rodata
kept_none_line:
	.ascii	"init: /data read 8 MiB and the kernel kept none of it\n"
kept_none_line_end:
cipher_line:
	.ascii	"init: /data's host files hold only cipher text\n"
cipher_line_end:
reused_line:
	.ascii	"init: a file of /data that was removed left its host file for the next\n"
reused_line_end:
apart_line:
	.ascii	"init: a page far past the end of a file of /data was written, with nothing before it\n"
apart_line_end:
freed_line:
	.ascii	"init: what a removed file had on the disk of /data is the host's again\n"
freed_line_end:
ahead_line:
	.ascii	"init: a mapped file of /data was read from the host many pages at a time\n"
ahead_line_end:
mountstats_path:
	.asciz	"/proc/self/mountstats"
far_refused:
	.ascii	"init: a page asked for at "
far_refused_end:
far_errno:
	.ascii	" was refused with errno "
far_errno_end:
far_elsewhere:
	.ascii	" was given at "
far_elsewhere_end:
check_failure:
	.ascii	"init: check "
check_failure_end:
check_status:
	.ascii	" failed with status "
check_status_end:
probed_told:
	.ascii	"init: check 33: signal, stack, si_addr, fault_address, syndrome, d0, d8 and x22 are"
probed_told_end:
fault_line:
	.ascii	"init: a fault at "
fault_line_end:
fault_touched:
	.ascii	", which touched "
fault_touched_end:
fault_called:
	.ascii	", called from "
fault_called_end:
data_failure:
	.ascii	"init: /data failed at line 0x"
data_failure_end:
/* The thread by which ext4 reads the bitmaps of all groups after a mount, and clears their inodes. */
lazy_name:
	.ascii	"ext4lazyinit"
proc_folder:
	.asciz	"/proc/"
comm_file:
	.asciz	"/comm"
rest_line:
	.ascii	"init: the cache has of the disk past its first groups pages: 0x"
rest_line_end:
vmstat_path:
	.asciz	"/proc/vmstat"
file_pages_word:
	.ascii	"nr_file_pages "
file_pages_word_end:
taken_word:
	.ascii	"pgalloc_normal "
taken_word_end:
freed_word:
	.ascii	"pgfree "
freed_word_end:
reads_word:
	.ascii	"fstype hosted_data reads "
reads_word_end:
spare_file:
	.asciz	"/host/spare.img"
spare_word:
	.ascii	"init: a word for the disk"
spare_word_end:
large_line:
	.ascii	"init: large writes to a disk are where they belong in the host's file\n"
large_line_end:
mapped_path:
	.asciz	"/host/mapped.txt"
long_path:
	.asciz	"/host/long"
lost_path:
	.asciz	"/host/lost/page.bin"
lose_path:
	.asciz	"/host/lost/lose"
gone_path:
	.asciz	"/host/lost/gone"
pagemap_path:
	.ascii	"/proc/self/"
pagemap_name:
	.asciz	"pagemap"
	.balign	8
no_action:
	.quad	0, 0, 0, 0
lost_line:
	.ascii	"init: the pages of a lost file are told as lost\n"
lost_line_end:
box_path:
	.asciz	"/host/box"
word:
	.ascii	"from the host\n"
word_end:
word_name:
	.ascii	"word.txt"
word_name_end:
inner_name:
	.ascii	"inner"
inner_name_end:
line:
	.ascii	"init: a guest program runs\n"
line_end:
btf_path:
	.asciz	"/sys/kernel/btf/vmlinux"
zero_path:
	.asciz	"/dev/zero"
proc_prefix:
	.ascii	"/proc/"
proc_prefix_end:
syscall_suffix:
	.asciz	"/syscall"
syscall_suffix_end:
futex_rest:
	.ascii	" 0x80 0x0 0x0 0x0 0x0 "
futex_rest_end:
digits:
	.ascii	"0123456789abcdef"
	.balign	8
two_milliseconds:
	.quad	0, 2000000
fifo_priority:
	.long	1
letter:
	.ascii	"x"
	.balign	8

/* An itimerval: no interval, and 20 ms until it fires. */
soon:
	.quad	0, 0, 0, 20000
/* As often, until it is stopped. */
often:
	.quad	0, 20000, 0, 20000
not_any_more:
	.quad	0, 0, 0, 0
/* A timespec far longer than the test may take. */
long_sleep:
	.quad	60, 0
short_sleep:
	.quad	0, 20000000
proc_name:
	.asciz	"proc"
proc_dir:
	.asciz	"/proc"
cpuinfo_path:
	.asciz	"/proc/cpuinfo"
processor_line:
	.ascii	"processor\t: "
processor_line_end:
/* The line the eighth check is typed. */
expected:
	.ascii	"dsx\n"
expected_end:
devpts_name:
	.asciz	"devpts"
pts_dir:
	.asciz	"/dev/pts"
/* The master end opens through /dev/pts/ptmx, which this lets anyone open. */
devpts_options:
	.asciz	"ptmxmode=0666"
ptmx_path:
	.asciz	"/dev/pts/ptmx"
pts0_path:
	.asciz	"/dev/pts/0"
/* The line the ninth check writes through a pseudo terminal. */
pty_line:
	.ascii	"pty\n"
pty_line_end:
stack_path:
	.asciz	"/proc/self/stack"
stack_entry:
	.ascii	"[<0>]"
stack_entry_end:
tracefs_name:
	.asciz	"tracefs"
tracing_dir:
	.asciz	"/tracing"
event_path:
	.asciz	"/tracing/events/sched/sched_switch/enable"
event_on:
	.ascii	"1"
event_off:
	.ascii	"0"
trace_path:
	.asciz	"/tracing/trace"
event_name:
	.ascii	"sched_switch: "
event_name_end:
	.balign	4
/* 0: the other end of a pseudo terminal is unlocked. */
unlocked:
	.long	0

own_path:
	.asciz	"/init"
again:
	.byte	AGAIN, 0
tell_places:
	.byte	PLACES, 0
random_path:
	.asciz	"/proc/sys/vm/mmap_rnd_bits"
	.balign	8
one_processor:
	.quad	1

	.data
	.balign	8
/*
 * struct fscrypt_add_key_arg: a key named by its identifier, 64 bytes of it. Written: the
 * kernel puts the identifier in it, which the policy takes.
 */
add_key:
	.long	2, 0
	.skip	32
	.long	64, 0
	.skip	32
	.ascii	"the key of the thirty-ninth check, the same in each run it makes"
/* struct fscrypt_policy_v2: AES-256-XTS and AES-256-CTS, the identifier filled in. */
policy:
	.byte	2, 1, 4, 0, 0, 0, 0, 0
	.skip	16
	.balign	8
/* Two iovecs: the twenty-first check copies from the lost file to text. */
lost_to:
	.quad	0, 8
lost_from:
	.quad	0, 8
nobody:
	.long	0
call_cost:
	.ascii	"init: a system call took            "
call_digits_end:
	.ascii	" ns\n"
call_cost_end:
page_cost:
	.ascii	"init: a page mapped, written and taken away took            "
page_digits_end:
	.ascii	" ns\n"
page_cost_end:
fork_cost:
	.ascii	"init: a process made, ended and waited for took            "
fork_digits_end:
	.ascii	" ns\n"
fork_cost_end:
exec_cost:
	.ascii	"init: the same with a program run in it took            "
exec_digits_end:
	.ascii	" ns\n"
exec_cost_end:
/* The forty-sixth check: the switch of the folios of 64 KiB, and what it says. */
mthp_path:
	.asciz	"/sys/kernel/mm/transparent_hugepage/hugepages-64kB/enabled"
mthp_always:
	.ascii	"always"
mthp_always_end:
mthp_never:
	.ascii	"never"
mthp_never_end:
anon_path:
	.asciz	"/proc/hosted_anon"
app_said:
	.ascii	"init: an app's 32 MiB, half of it written, took without large folios "
app_said_end:
app_with:
	.ascii	"; with folios of 64 KiB "
app_with_end:
whose_own:
	.ascii	" KiB of its own memory, "
whose_own_end:
whose_fresh:
	.ascii	" KiB of zeros it did not write yet, "
whose_fresh_end:
whose_kernel:
	.ascii	" KiB of the kernel's"
whose_kernel_end:
vfork_cost:
	.ascii	"init: the same from a child made by vfork took            "
vfork_digits_end:
	.ascii	" ns\n"
vfork_cost_end:
heir_cost:
	.ascii	"init: a page of its maker's that a process read took            "
heir_digits_end:
	.ascii	" ns\n"
heir_cost_end:
look_cost:
	.ascii	"init: a look at a file of the host took            "
look_digits_end:
	.ascii	" ns\n"
look_cost_end:
read_cost:
	.ascii	"init: a file of the host opened, read and closed took            "
read_digits_end:
	.ascii	" ns\n"
read_cost_end:
made_cost:
	.ascii	"init: a file of the host made, written and removed took            "
made_digits_end:
	.ascii	" ns\n"
made_cost_end:
piece_cost:
	.ascii	"init: 64 KiB of a file of the host mapped and written took            "
piece_digits_end:
	.ascii	" ns\n"
piece_cost_end:
disk_cost:
	.ascii	"init: a page of a file on a disk that a program read took            "
disk_digits_end:
	.ascii	" ns\n"
disk_cost_end:
ran_cost:
	.ascii	"init: a process with a program from a disk run in it took            "
ran_digits_end:
	.ascii	" ns\n"
ran_cost_end:
link_again:
	.ascii	"again!!!"		/* what has the program start again */
link_back:
	.ascii	"init: a program of the host that started again was waited for and reached\n"
link_back_end:
link_cost:
	.ascii	"init: a word to a program of the host and back took            "
link_digits_end:
	.ascii	" ns\n"
link_cost_end:
outside_cost:
	.ascii	"init: a word over the network and back took            "
outside_digits_end:
	.ascii	" ns\n"
outside_cost_end:
datagram_cost:
	.ascii	"init: a datagram over the network and back took            "
datagram_digits_end:
	.ascii	" ns\n"
datagram_cost_end:
/* The fifty-fourth check: how each way to read the time names itself with what it took. */
asked_cost:
	.ascii	"init: the time by a system call took            "
asked_digits_end:
	.ascii	" ns\n"
asked_cost_end:
inside_cost:
	.ascii	"init: the time through the vDSO took            "
inside_digits_end:
	.ascii	" ns\n"
inside_cost_end:
names_line:
	.ascii	"init: another computer answered a datagram\n"
names_line_end:
networks_line:
	.ascii	"init: the guest knows the host's addresses\n"
networks_line_end:
links_line:
	.ascii	"init: the host's networks are links of the guest's, and folders in /sys/class/net\n"
links_line_end:
class_net_path:
	.ascii	"/sys/class/net/"
class_net_path_end:
ifindex_name:
	.asciz	"/ifindex"
ifindex_name_end:
group_line:
	.ascii	"init: what was sent to a group came to its member\n"
group_line_end:
ended_line:
	.ascii	"init: a connection ended when another program ended it\n"
ended_line_end:
datagrams_ended_line:
	.ascii	"init: datagrams through the host ended when another program ended them\n"
datagrams_ended_line_end:
echoed_line:
	.ascii	"init: the host answered an echo request of ICMP\n"
echoed_line_end:
echoed6_line:
	.ascii	"init: the host answered an echo request of ICMPv6\n"
echoed6_line_end:
echo_kept_line:
	.ascii	"init: an echo request to the host itself was refused\n"
echo_kept_line_end:
rules_line:
	.ascii	"init: a rule of the guest's own forbids a way, and its last rule leaves the host's\n"
rules_line_end:
vpn_line:
	.ascii	"init: a VPN app's device carried the app's packets, and its protected socket went to the host\n"
vpn_line_end:
asked_line:
	.ascii	"init: the host's resolver answered a name\n"
asked_line_end:
proxy_line:
	.ascii	"init: the host's proxy answered for the way\n"
proxy_line_end:
proxy_request:
	.ascii	"CONNECT 127.0.0.1:9 HTTP/1.1\r\nHost: 127.0.0.1:9\r\n\r\n"
proxy_request_end:
proxy_refused:
	.ascii	"HTTP/1.1 403 "
proxy_refused_end:
packets_line:
	.ascii	"init: what goes through the host is counted, and kept back\n"
packets_line_end:
group_dir:
	.asciz	"/group"
group_type:
	.asciz	"cgroup2"
routes_line:
	.ascii	"init: the guest's own routes come before the host\n"
routes_line_end:
	.balign	4
/* struct sockaddr_in, and from its address on struct ip_mreq: 239.255.77.77, on any network. */
group:
	.short	AF_INET, 0
	.byte	239, 255, 77, 77
	.quad	0
/* RTM_GETADDR for all there are, of every kind. */
which_addresses:
	.long	24
	.short	22, 0x301
	.long	1, 0, 0, 0
/* RTM_GETADDR for IPv4's alone, and RTM_GETLINK for all links. */
which_v4:
	.long	24
	.short	22, 0x301
	.long	1, 0
	.byte	AF_INET, 0, 0, 0
	.long	0
which_links:
	.long	32
	.short	18, 0x301
	.long	1, 0
	.long	0, 0, 0, 0
/* All TCP connections of IPv4 that are established. */
connections:
	.long	72
	.short	SOCK_DIAG_BY_FAMILY, 0x301
	.long	1, 0
	.byte	AF_INET, 6, 0, 0
	.long	1 << 1
	.skip	48
/* All UDP sockets of IPv4 that are connected. */
datagram_connections:
	.long	72
	.short	SOCK_DIAG_BY_FAMILY, 0x301
	.long	1, 0
	.byte	AF_INET, 17, 0, 0
	.long	1 << 1
	.skip	48
/*
 * RTM_NEWRULE, with an answer, as netd has them: the programs of user 0 reach nothing, and nothing
 * reaches what no rule before it took. RTM_DELRULE takes each away again.
 */
rule_closed:
	.long	rule_closed_end - rule_closed
	.short	RTM_NEWRULE, 0x605
	.long	1, 0
	.byte	AF_INET, 0, 0, 0, 0, 0, 0, FR_ACT_UNREACHABLE
	.long	0
	.short	8, FRA_PRIORITY
	.long	100
	.short	12, FRA_UID_RANGE
	.long	0, 0
rule_closed_end:
rule_closed6:
	.long	rule_closed6_end - rule_closed6
	.short	RTM_NEWRULE, 0x605
	.long	1, 0
	.byte	AF_INET6, 0, 0, 0, 0, 0, 0, FR_ACT_UNREACHABLE
	.long	0
	.short	8, FRA_PRIORITY
	.long	100
	.short	12, FRA_UID_RANGE
	.long	0, 0
rule_closed6_end:
rule_last:
	.long	rule_last_end - rule_last
	.short	RTM_NEWRULE, 0x605
	.long	1, 0
	.byte	AF_INET, 0, 0, 0, 0, 0, 0, FR_ACT_UNREACHABLE
	.long	0
	.short	8, FRA_PRIORITY
	.long	200
rule_last_end:
/* A program's VPN: its device, at first and when it is gone, and what it is told to be. */
tun_path:
	.asciz	"/tun"
	.balign	8
tun_file:
	.quad	0
	.balign	8
tun_device:
	.asciz	"tun0"
	.skip	11
	.short	IFF_TUN | IFF_NO_PI
	.skip	22
tun_address:
	.asciz	"tun0"
	.skip	11
	.short	AF_INET, 0
	.byte	10, 9, 0, 1
	.skip	16
tun_up:
	.asciz	"tun0"
	.skip	11
	.short	1			/* IFF_UP */
	.skip	22
/* The way to the address that `elsewhere` names, through the device, in a table of its own. */
tun_route:
	.long	tun_route_end - tun_route
	.short	RTM_NEWROUTE, 0x405
	.long	1, 0
	.byte	AF_INET, 32, 0, 0, VPN_TABLE, 4, 253, 1	/* on the device, RTN_UNICAST */
	.long	0
	.short	8, 1			/* RTA_DST */
	.byte	192, 0, 2, 7
	.short	8, 4			/* RTA_OIF */
tun_route_device:
	.long	0
	.short	8, 7			/* RTA_PREFSRC */
	.byte	10, 9, 0, 1
tun_route_end:
/* What is not marked as protected looks in that table first, as Android's rule for a VPN has it. */
tun_rule:
	.long	tun_rule_end - tun_rule
	.short	RTM_NEWRULE, 0x605
	.long	1, 0
	.byte	AF_INET, 0, 0, 0, VPN_TABLE, 0, 0, FR_ACT_TO_TBL
	.long	FIB_RULE_INVERT
	.short	8, FRA_PRIORITY
	.long	100
	.short	8, FRA_FWMARK
	.long	PROTECTED
	.short	8, FRA_FWMASK
	.long	PROTECTED
tun_rule_end:
tun_rule_last:
	.long	tun_rule_last_end - tun_rule_last
	.short	RTM_NEWRULE, 0x605
	.long	1, 0
	.byte	AF_INET, 0, 0, 0, 0, 0, 0, FR_ACT_UNREACHABLE
	.long	0
	.short	8, FRA_PRIORITY
	.long	200
tun_rule_last_end:
protected_mark:
	.long	PROTECTED
	.balign	8
tun_packet:
	.skip	64
ping_to:
	.short	AF_INET, 0
	.long	0
	.quad	0
ping_to6:
	.short	AF_INET6, 0
	.long	0
	.quad	0, 0
	.long	0
	.balign	8
/* Addresses kept for documents, which no route of the guest's own leads to: port 9 of each. */
elsewhere:
	.short	AF_INET, 0x0900
	.byte	192, 0, 2, 7
	.quad	0
elsewhere6:
	.short	AF_INET6, 0x0900
	.long	0
	.byte	0x3f, 0xff, 0, 0
	.quad	0
	.byte	0, 0, 0, 7
	.long	0
/*
 * RTM_NEWROUTE, with an answer, into the main table. Each is for a block that no network has: it is
 * kept for documents.
 */
route_closed:
	.long	route_closed_end - route_closed
	.short	RTM_NEWROUTE, 0x405
	.long	1, 0
	.byte	AF_INET, 24, 0, 0, 254, 4, 0, 7	/* RTN_UNREACHABLE */
	.long	0
	.short	8, 1			/* RTA_DST */
	.byte	198, 51, 100, 0
route_closed_end:
route_open:
	.long	route_open_end - route_open
	.short	RTM_NEWROUTE, 0x405
	.long	1, 0
	.byte	AF_INET, 24, 0, 0, 254, 4, 253, 1	/* on the device, RTN_UNICAST */
	.long	0
	.short	8, 1			/* RTA_DST */
	.byte	203, 0, 113, 0
	.short	8, 4			/* RTA_OIF */
	.long	1
	.short	8, 7			/* RTA_PREFSRC */
	.byte	127, 0, 0, 1
route_open_end:
route_closed6:
	.long	route_closed6_end - route_closed6
	.short	RTM_NEWROUTE, 0x405
	.long	1, 0
	.byte	AF_INET6, 32, 0, 0, 254, 4, 0, 7
	.long	0
	.short	20, 1			/* RTA_DST */
	.byte	0x20, 0x01, 0x0d, 0xb8
	.quad	0
	.long	0
route_closed6_end:
/* struct sockaddr_in and sockaddr_in6: an address each of them is for, and the port 9. */
closed:
	.short	AF_INET, 0x0900
	.byte	198, 51, 100, 7
	.quad	0
open:
	.short	AF_INET, 0x0900
	.byte	203, 0, 113, 7
	.quad	0
closed6:
	.short	AF_INET6, 0x0900
	.long	0
	.byte	0x20, 0x01, 0x0d, 0xb8
	.quad	0
	.byte	0, 0, 0, 7
	.long	0
/* The names at the top, as the protocol for names asks for them. */
/* A client's word of NTP, which is zeros but for what it is. */
what_time:
	.byte	0x1b
	.zero	47
	.set	WHAT_TIME, . - what_time
/* The address of `localhost`, asked for in DNS: behind its length as for a stream. */
question_length:
	.byte	0, question_end - question
question:
	.byte	0x5a, 0x5b, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0
	.byte	9
	.ascii	"localhost"
	.byte	0, 0, 1, 0, 1
question_end:
/* Where the host's proxy is in the guest itself: 127.0.0.1, port 3128. */
proxy_here:
	.short	AF_INET, 0x380c
	.byte	127, 0, 0, 1
	.quad	0
/* A name server on another computer. Connecting a datagram socket to it sends nothing. */
far_names:
	.short	AF_INET, 0x3500
	.byte	1, 1, 1, 1
	.quad	0
/* Where names are asked for in the guest itself: 127.0.0.1, port 53. */
names_here:
	.short	AF_INET, 0x3500
	.byte	127, 0, 0, 1
	.quad	0
/* Whether the host is to refuse the echo requests. */
ping_kept:
	.byte	0
step_line:
	.ascii	"init: outside, this step failed: "
step_failed:
	.ascii	"?, "
error_failed:
	.ascii	"00\n"
step_line_end:
	.balign	4
/* The connection, to be read and to be written. */
link_wait:
	.long	0
	.short	1 | 4, 0
	.balign	8
own_arguments:
	.quad	0, 0, 0
places_arguments:
	.quad	places_path, 0
cost_arguments:
	.quad	cost_path, cost_check, 0
traced_arguments:
	.quad	traced_path, 0
checkpoint_arguments:
	.quad	checkpoint_path, 0
full_checkpoint_arguments:
	.quad	checkpoint_path, full_word, 0
unwritten_arguments:
	.quad	checkpoint_path, kept_word, 0

	.balign	8
/*
 * What /proc/self/pagemap is asked: its size and flags; from where, to where, and how far it
 * came; where the answer goes and its room; the most pages; and which kind of page.
 */
scan:
	.quad	96, SCAN_AND_PROTECT, 0, 0, 0, 0, 4, 0, 0, IS_WRITTEN, 0, IS_WRITTEN
/* The sixtieth check: the area as a C library hands it over (no processor yet), and getcpu's. */
	.balign	32
rseq_area:
	.long	0, -1, 0, 0, 0, 0, 0, 0
rseq_cpu:
	.long	-1
	.bss
	.balign	8
/* The fifty-ninth check: the two parts of a page it reads to. */
	.balign	8
held_parts:
	.skip	32
/* The fifty-eighth check: what it asks of its device, and what a sync file tells. */
fence_asked:
	.skip	16
fence_info:
	.skip	FENCE_INFO_SIZE
/* The check that runs now, from the fortieth on, for what check_failed says. */
check_now:
	.skip	4
	.balign	8
/* What the one word the program was started with begins with, or 0. */
given_word:
	.skip	1
	.balign	8
/* The fiftieth check: what /proc/pressure/memory says. */
pressure_room:
	.skip	256
	.balign	8
/* The fifty-second check: what /proc/self/auxv says, pairs of words. */
	.balign	16
auxv_room:
	.skip	512
/* The fifty-first check: the render node's struct drm_version, asked with no room for names. */
render_version:
	.skip	64
	.balign	8
/* The forty-seventh check: the word the child writes, and a word its debugger reads. */
watch_word:
	.skip	8
peeked:
	.skip	8
/* The forty-sixth check: /proc/hosted_anon before the app, and what the app added each time. */
anon_before:
	.skip	ANON_SIZE
anon_never:
	.skip	ANON_SIZE
anon_mthp:
	.skip	ANON_SIZE
/* Where a fault was, and where the program goes on after it. */
fault_was_at:
	.skip	8
fault_goes_on:
	.skip	8
count_read:
	.skip	8
probe_files:
	.skip	PROBES * 4
return_file:
	.skip	4
refused_file:
	.skip	4
says_no:
	.skip	4
	.balign	8
places:
	.skip	16
first_places:
	.skip	16
places_pipe:
	.skip	8
about_file:
	.skip	STAT_ROOM
data_fd:
	.skip	8
host_path:
	.skip	64
hex_room:
	.skip	16
data_step:
	.skip	8
/* Of the last fault: the signal, the stack, si_addr, fault_address and the syndrome; then d0, d8 and x22 after it. */
fault_told:
	.skip	64
failure_room:
	.skip	320
free_before:
	.skip	8
usage:
	.skip	USAGE_SIZE
/* What cachestat() is asked of, the whole file, and its answer: the pages in the cache first. */
whole_file:
	.skip	16
in_cache:
	.skip	40
disk_before:
	.skip	8
seen:
	.long	0
	.balign	8
action:
	.skip	32
stack:
	.skip	24
/* The two ends of the pipe, to read and to write, and the byte read from it. */
pipe:
	.skip	8
byte:
	.skip	1
	.balign	16
alternate:
	.skip	ALTERNATE_SIZE
/* The processors the program may run on, and the threads of the sixth check. */
cpus:
	.skip	8
threads:
	.skip	8
/* Two timespecs: when the token set out, and when it came back for the last time. */
	.balign	8
/* The vDSO: where it is, its tables, and its function for the time. */
vdso_at:
	.skip	8
vdso_hash:
	.skip	8
vdso_strings:
	.skip	8
vdso_symbols:
	.skip	8
vdso_clock:
	.skip	8
/* The memory the processes that look at the time share. */
time_shared:
	.skip	8
began:
	.skip	16
ended:
	.skip	16
	.balign	64
token:
	.skip	64
	.balign	16
stacks:
	.skip	MOST_THREADS * THREAD_STACK
/* The sixteenth check's long argument. The byte behind its letters stays zero. */
long_argument:
	.skip	LONG_ARGUMENT + 1
	.balign	16		/* its end is odd, and code is put at text */
/* What the seventh check read, and other files read whole. */
text:
	.skip	TEXT_SIZE
/* The thirty-seventh check: the two addresses it is given, and others. */
peer:
	.skip	48
address:
	.skip	32
mapped:
	.skip	32
address_length:
	.skip	4
hosts_address:
	.skip	4
/* struct ifreq */
network:
	.skip	40
/* The path of a file in a network's folder in /sys/class/net. */
class_net_file:
	.skip	48
called_at:
	.skip	8
/* The line the eighth check read, and then the ninth. */
typed:
	.skip	16
/* The number of the ninth check's pseudo terminal. */
pty_number:
	.skip	4
	.balign	4
/*
 * The eleventh check: its pipe's two ends, the word the two processes each change, the
 * child's status.
 */
family:
	.skip	8
own:
	.skip	4
child_status:
	.skip	4
/* The twelfth check: the child's registers and its floating point state as it read them. */
	.balign	16
seen_regs:
	.skip	REGS_SIZE
	.balign	16
seen_fp:
	.skip	FP_SIZE
/*
 * The tenth check: the word of the wait that a signal breaks off, the word its first thread sleeps
 * on, the sum, and the threads' ids.
 */
broken_word:
	.skip	4
gate:
	.skip	4
sum:
	.skip	4
ids:
	.skip	MOST_THREADS * 4
/* The thirty-sixth check: what a userfaultfd is asked, and the parts that were written. */
	.balign	8
asked:
	.skip	5 * 8
regions:
	.skip	4 * 3 * 8
	.balign	16
adder_stacks:
	.skip	MOST_THREADS * THREAD_STACK
/* The fortieth to forty-second checks. */
	.balign	8
first_cpu:
	.skip	8
second_cpu:
	.skip	8
woke_at:
	.skip	16
barrier_done:
	.skip	4
sleeper_ready:
	.skip	4
woke:
	.skip	4
vforked:
	.skip	4
waiter_word:
	.skip	4
waiter_done:
	.skip	4
	.balign	16
pieces:
	.skip	FILL_PIECES * 16
expected_line:
	.skip	256
syscall_path:
	.skip	64
/* The stack pointer as fill_registers left it, for all_whole. */
	.balign	8
was_sp:
	.skip	8
/* What look gives ptrace: where the registers go, and their size. */
a_iov:
	.skip	16
