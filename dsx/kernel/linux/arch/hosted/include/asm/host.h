/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */
#ifndef _ASM_HOSTED_HOST_H
#define _ASM_HOSTED_HOST_H

/*
 * What the host process gives the kernel when it starts it. The kernel is x86-64 System V
 * code whatever the host is, so every call here is a System V call that the host process
 * answers.
 */
/* Why a guest thread left its code. */
struct hosted_left {
	unsigned long reason;
	/* HOSTED_LEFT_MEMORY: the address that was touched. */
	unsigned long address;
	/* HOSTED_LEFT_MEMORY: HOSTED_ACCESS_* of the touch. HOSTED_LEFT_FAULT: the vector. */
	unsigned long detail;
};

#define HOSTED_LEFT_SYSCALL	1UL
/* The code touched an address in a way nothing attached there allows. */
#define HOSTED_LEFT_MEMORY	2UL
/* The processor raised an exception. */
#define HOSTED_LEFT_FAULT	3UL
#define HOSTED_LEFT_INTERRUPT	4UL
/* The host cannot run the thread any more. */
#define HOSTED_LEFT_GONE	5UL

/*
 * What the host says of a file. The id and the moment it was made name it while it exists. A
 * host that never gives an id twice says 0 for the moment.
 */
struct hosted_about {
	unsigned long id;
	/* When it was made, read and changed, in nanoseconds since 1970. */
	long born;
	long read;
	long changed;
	unsigned long size;
	/* HOSTED_FILE or HOSTED_FOLDER. */
	unsigned int kind;
	unsigned int links;
	/* 1 when the host lets nobody write it. */
	unsigned int read_only;
	unsigned int unused;
};

#define HOSTED_FILE	1U
#define HOSTED_FOLDER	2U

/* What a file is opened to do (file_open), either or both, and the place of its end. */
#define HOSTED_READ	1UL
#define HOSTED_WRITE	2UL
#define HOSTED_END	(~0UL)
/* A time that is to stay as it is (file_set_times). */
#define HOSTED_STAYS	LONG_MIN

/* A name in a folder (file_list). The next one begins at the multiple of 8 after it. */
struct hosted_name {
	unsigned long id;
	unsigned int kind;
	unsigned int length;
	char name[];
};

/*
 * Where the bytes of one page of the kernel's memory are. `space` is 0 when they are there, or
 * the host's number for the address space whose process has them in its own memory, or
 * HOSTED_PAGE_NEW when they are zeros that nobody has written anywhere. The kernel writes only
 * the last, for a page it has just taken for a process; `guest` is the host's to use.
 */
struct hosted_owner {
	unsigned long space;
	unsigned long guest;
};

#define HOSTED_PAGE_NEW		(~0UL)

/* An address of the network: four bytes of an IPv4 address, or sixteen. */
struct hosted_address {
	unsigned char bytes[16];
	unsigned int scope;
	unsigned short port;
	unsigned short ipv6;
};

/*
 * An echo request of ICMP that goes through the host, or what came back for one. The host makes
 * the request's header itself and has no socket for it, so the guest says the parts it numbers.
 */
struct hosted_echo {
	struct hosted_address peer;	/* where it goes, or who answered or told of an error */
	struct hosted_address target;	/* where the request that came back went */
	unsigned short sequence;	/* the request's, as the program numbered it */
	unsigned char ttl;		/* hops it may take, or the answer had left (0: unsaid) */
	unsigned char tos;
	unsigned char dont_fragment;
	unsigned char type;		/* of the answer, as ICMP or ICMPv6 has it */
	unsigned char code;
	unsigned char options_length;	/* how many bytes of `options` are IPv4's options */
	unsigned int info;		/* what an error says more: the size that fits, or 0 */
	/*
	 * How many bytes the requests of the socket that wait for their answers may keep: the
	 * socket's send buffer, as its program set it. A request waits until its answer comes, or
	 * until its socket is closed or its requests keep more than that: the oldest are given up
	 * on then, and a send never fails for it.
	 */
	unsigned int room;
	/* The options of IPv4 of the request, or of its answer, as the header has them. */
	unsigned char options[40];
};

/*
 * An address of the host's on one of its networks. The network has the number `index` with the
 * host and is called `name` in the guest.
 */
struct hosted_network {
	unsigned char bytes[16];
	unsigned int index;
	unsigned int mtu;
	unsigned char prefix;	/* how many bits of it its neighbours share */
	unsigned char ipv6;
	unsigned short flags;	/* HOSTED_NETWORK_* */
	char name[16];
};

#define HOSTED_NETWORK_TEMPORARY	1	/* made up for a while */
#define HOSTED_NETWORK_DEPRECATED	2	/* not for new connections */

/* struct pt_regs, then the FS base and the GS base. */
#define HOSTED_REGISTERS	23

struct hosted_host {
	/* The kernel's physical memory: where it begins in the host process, and its size. */
	unsigned long memory_base;
	unsigned long memory_size;
	/*
	 * The range of addresses the kernel may map other memory in. The records it keeps of
	 * its pages are there too.
	 */
	unsigned long vmalloc_start;
	unsigned long vmalloc_end;
	/* The kernel's command line. */
	const char *command_line;
	/* Write text where the host process shows the kernel's messages. */
	void (*print)(const char *text, unsigned long length);
	/* End the kernel, and the host process with it. */
	void (*halt)(int code);
	/*
	 * The interrupts that wait for each of the kernel's processors: a word each, side by
	 * side from the first processor's, and a bit each in it (HOSTED_IRQ_*). The host process
	 * sets a bit from any of its threads; a processor takes the bits it finds in its own
	 * word and clears them, when it takes interrupts. The kernel starts the processors
	 * after the first (processor_start), and each reads its own word.
	 */
	unsigned long *pending;
	/* Nanoseconds since some moment that does not change, never going back. */
	unsigned long (*clock)(void);
	/*
	 * Set HOSTED_IRQ_TIMER in the calling processor's word once, that many nanoseconds from
	 * now, in place of whatever that processor asked before. 0 asks for nothing. Each
	 * processor is a thread of the host process, and the host knows which one calls.
	 */
	void (*timer)(unsigned long nanoseconds);
	/*
	 * Return when an interrupt waits for the calling processor. It has nothing to run until
	 * then.
	 */
	void (*idle)(void);
	/*
	 * An address space of guest processes, as the host holds it. space_open gives a new,
	 * empty one, or 0 when the host has no room for it; space_close ends one. The kernel
	 * gives each space `queue_pages` zeroed pages of its physical memory from byte
	 * `queue_at`, which are the host's to use while the space lives. space_map
	 * puts `pages` pages of the kernel's physical memory from byte `at` at the address
	 * `guest`, in place of whatever was there, for the process to use as `access` says
	 * (HOSTED_ACCESS_*). space_unmap leaves nothing at `guest` for `pages` pages.
	 *
	 * With `shared`, space_close ends a space whose pages another one may have: those whose
	 * bytes are in the process's own memory (page_owners) are brought first.
	 */
	unsigned long (*space_open)(unsigned long queue_at, unsigned long queue_pages);
	void (*space_close)(unsigned long space, unsigned long shared);
	void (*space_map)(unsigned long space, unsigned long guest, unsigned long pages,
			  unsigned long at, unsigned int access);
	void (*space_unmap)(unsigned long space, unsigned long guest, unsigned long pages);
	/*
	 * A thread of a guest process, as the host runs it. guest_open gives a new one in
	 * `space`, or 0 when the host cannot run one; guest_close ends one.
	 *
	 * guest_run runs the thread's code until it needs the kernel, and says why in `left`.
	 * `registers` are the thread's, as struct pt_regs and the FS and GS bases after it
	 * (HOSTED_REGISTERS words). With `set` the thread runs on with exactly these; without,
	 * it runs on as it stands, with the word at ax as its system call's result if it left
	 * for a system call. When it leaves for a system call, the host writes the number at
	 * orig_ax, the six arguments and ip, and nothing else: guest_registers writes all the
	 * registers when the kernel needs them, and returns 0 if the thread is gone. The host
	 * never writes orig_ax then, nor cs and ss, which are the kernel's to say.
	 *
	 * guest_run also returns, with HOSTED_LEFT_INTERRUPT, when an interrupt waits: before
	 * the code runs if one waits already, and out of the running code when one arrives.
	 */
	unsigned long (*guest_open)(unsigned long space);
	void (*guest_close)(unsigned long thread);
	void (*guest_run)(unsigned long thread, unsigned long *registers, unsigned long set,
			  struct hosted_left *left);
	unsigned long (*guest_registers)(unsigned long thread, unsigned long *registers);
	/*
	 * The addresses a guest process has, from the first to the one after the last: what
	 * the host's compartments give. The kernel hands out nothing outside them.
	 */
	unsigned long user_start;
	unsigned long user_end;
	/*
	 * A thread's extended state: its floating point and vector registers, as an XSAVE area
	 * in the standard form, which is what a signal's frame holds.
	 *
	 * guest_extended writes it into the kernel's memory at physical address `at`, where
	 * `capacity` bytes are free, writes which parts the area has (the bits of XCR0) to
	 * `features`, and returns the area's length: 0 when the thread is gone or the area
	 * does not fit. guest_set_extended replaces the thread's state with the `length` bytes
	 * at `at`, and returns 0, with the thread as it was, when the area is not one the
	 * thread can have.
	 */
	unsigned long (*guest_extended)(unsigned long thread, unsigned long at,
					unsigned long capacity, unsigned long *features);
	unsigned long (*guest_set_extended)(unsigned long thread, unsigned long at,
					    unsigned long length);
	/*
	 * The kernel's own mappings between vmalloc_start and vmalloc_end. The kernel's code is
	 * code of the host process, so a page the kernel maps there has to be at that address
	 * in the host process. kernel_map puts `pages` pages of the kernel's physical memory
	 * from byte `at` at `address`, in place of whatever was there, and returns 0 when the
	 * host cannot. kernel_unmap leaves nothing at `pages` pages from `address`; pages that
	 * had nothing stay so.
	 */
	unsigned long (*kernel_map)(unsigned long address, unsigned long pages,
				    unsigned long at, unsigned int access);
	void (*kernel_unmap)(unsigned long address, unsigned long pages);
	/*
	 * The kernel's processors. Each is a thread of the host process, and the thread that
	 * entered the kernel is the first. There may be `processors` of them. processor_start
	 * starts processor `processor` on a new thread, which enters the kernel at `entry` with
	 * this table as the first did, and returns 0 when the host cannot. processor_stop ends
	 * the calling processor for good: its thread leaves the kernel. The kernel ends when one
	 * processor halts, and it stops the others first.
	 */
	unsigned long processors;
	unsigned long (*processor_start)(unsigned long processor, unsigned long entry);
	void (*processor_stop)(void) __attribute__((noreturn));
	/*
	 * Set `interrupts` in the word of waiting interrupts of `processor` (pending), and bring
	 * that processor to them: out of its idle wait, or out of the code of a guest thread.
	 */
	void (*interrupt_send)(unsigned long processor, unsigned long interrupts);
	/*
	 * Bytes typed for the kernel's console, in the order they came: up to `capacity` of them
	 * into `buffer`. Returns how many, 0 when none waits. The host sets HOSTED_IRQ_INPUT in
	 * the first processor's word when bytes come, and when the kernel starts with bytes
	 * already waiting.
	 */
	unsigned long (*input)(char *buffer, unsigned long capacity);
	/*
	 * The process whose only thread is `thread` leaves the space `from` for `to`, in which
	 * nothing has run yet: it runs another program. The host may go on with what it has for
	 * the process. The kernel still closes the thread and `from`.
	 */
	void (*space_pass)(unsigned long from, unsigned long to, unsigned long thread);
	/*
	 * Return when every change of `space` before this call holds for all its threads, also
	 * for one whose code runs on another processor. Without it such a thread has the changes
	 * when it next leaves its code. The kernel calls it before it uses pages it took away
	 * for something else.
	 */
	void (*space_settle)(unsigned long space);
	/*
	 * The folders the host shares with the guest, and the files in them, which the host
	 * opens and reads with its own calls. Each call returns a negative error number when it
	 * fails.
	 *
	 * folder_find gives the number of the folder called `name`. A path is the names from
	 * that folder, each after a '/', and '/' is the folder itself. file_look says what is at
	 * a path, and file_open opens it as well to do `how` with it, and writes a number for the open
	 * file to `open`, which holds until file_close. file_about says what the host knows of
	 * an open file now, also when its name is gone.
	 *
	 * file_read reads up to `length` bytes from byte `at` and returns how many: fewer only
	 * where the file ends. file_list writes names of an open folder, from number `from` on
	 * and as many as fit (struct hosted_name), and returns how many bytes they take: 0 after
	 * the last. The host reads the names when `from` is 0 and keeps them until then again.
	 * folder_space says how large the folder's disk is and what is free of it, in bytes.
	 */
	long (*folder_find)(const char *name, unsigned long length);
	long (*folder_space)(unsigned long folder, unsigned long *total, unsigned long *free);
	long (*file_look)(unsigned long folder, const char *path, unsigned long length,
			  struct hosted_about *about);
	long (*file_open)(unsigned long folder, const char *path, unsigned long length,
			  unsigned long how, struct hosted_about *about, unsigned long *open);
	void (*file_close)(unsigned long open);
	long (*file_about)(unsigned long open, struct hosted_about *about);
	long (*file_read)(unsigned long open, unsigned long at, char *bytes,
			  unsigned long length);
	long (*file_list)(unsigned long open, unsigned long from, char *names,
			  unsigned long room);
	/*
	 * When an instruction from `from` up to `to` touches memory that is not there, the
	 * processor goes on at `at`, with what it had in its registers except for rsi. Any other
	 * such touch by the kernel's code ends the kernel. The kernel says it once.
	 */
	void (*fault_continue)(unsigned long from, unsigned long to, unsigned long at);
	/*
	 * Changes to the host's files, which fail as the calls above do.
	 *
	 * file_write writes at byte `at`, or after the last byte of the file when that is
	 * HOSTED_END, and returns how many bytes were written: fewer when the disk is full.
	 * file_resize makes an open file `size` bytes long, and file_sync returns when an open
	 * file, or the names of an open folder, are on the disk.
	 *
	 * file_make makes an empty file or a folder where nothing is. file_remove takes a file's
	 * name away, or an empty folder. file_rename gives what is at `from` the name `to`, and
	 * fails when something has that name already unless `replace`.
	 *
	 * file_set_times sets when a file was read and changed, and file_set_read_only whether
	 * the host lets nobody write it. Both are for the file `id`: when another one has the
	 * name, or none, it is the one that is open to be written. file_is_spelled returns 1 when the last name of the path
	 * is spelled as the host keeps it, and 0 when the host finds a file by it all the same.
	 */
	long (*file_write)(unsigned long open, unsigned long at, const char *bytes,
			   unsigned long length);
	long (*file_resize)(unsigned long open, unsigned long size);
	long (*file_sync)(unsigned long open);
	long (*file_make)(unsigned long folder, const char *path, unsigned long length,
			  unsigned long kind, struct hosted_about *about);
	long (*file_remove)(unsigned long folder, const char *path, unsigned long length,
			    unsigned long kind);
	long (*file_rename)(unsigned long folder, const char *from, unsigned long from_length,
			    const char *to, unsigned long to_length, unsigned long replace);
	long (*file_set_times)(unsigned long folder, const char *path, unsigned long length,
			       unsigned long id, long read, long changed);
	long (*file_set_read_only)(unsigned long folder, const char *path, unsigned long length,
				   unsigned long id, unsigned long on);
	long (*file_is_spelled)(unsigned long folder, const char *path, unsigned long length);
	/*
	 * Keeps room on the disk for `length` bytes of an open file from byte `at` on, and makes
	 * the file that long if it is shorter.
	 */
	long (*file_reserve)(unsigned long open, unsigned long at, unsigned long length);
	/*
	 * How many bytes of addresses follow physical memory, for the pages of files that
	 * programs map. Nothing is there until the host is asked to show a part of a file.
	 */
	unsigned long file_room;
	/*
	 * Shows 64 KiB of an open file from byte `from` at `at`, which counts from the start of
	 * physical memory and is behind it, where nothing is shown: the pages are the host's own
	 * of the file. `file` is any number that is this file's and no other's while some of it
	 * is shown. With `write` the pages may be written, and the file is open for that. Returns
	 * how many bytes are shown, whole pages, fewer where the file ends, and fails as the
	 * calls above do.
	 *
	 * file_hide shows nothing at `at` any more. No address space has a page of it by then.
	 * The host refuses to shorten a file that some of is shown.
	 */
	long (*file_show)(unsigned long open, unsigned long file, unsigned long from,
			  unsigned long at, unsigned long write);
	void (*file_hide)(unsigned long at);
	/*
	 * The kernel has no use for `length` bytes of its memory from byte `at` now, whole pages
	 * that no address space has any more. What is in them is lost, and the host uses their
	 * memory for something else until the kernel touches them again: they are zeroes then.
	 * A part of 64 KiB that is free as a whole is not ready any more (memory_ready): the host
	 * has back what it set aside for it too, and every guest process lets go of it.
	 * Returns 0 when the host kept them.
	 */
	unsigned long (*memory_free)(unsigned long at, unsigned long length);
	/*
	 * Writes `count` words that nobody can foresee to `words`, from the host's own source of
	 * them. Returns 0, with nothing said of what is in `words`, when the host has none.
	 */
	unsigned long (*random)(unsigned long *words, unsigned long count);
	/*
	 * An entry for each page of the kernel's memory, or NULL on a host that keeps all of
	 * them there. The host may put a page that is HOSTED_PAGE_NEW into the memory of the
	 * process it is mapped for.
	 *
	 * page_bring returns when the bytes of the page at `at` are in the kernel's memory, and
	 * they stay there. It may be called with any lock held. `thread` is the guest thread that
	 * waits for the calling task, 0 for none: if the page is its process's, the host asks it,
	 * which is sooner done than to wake another one. page_drop says that the `pages`
	 * pages from `at` are free: no address space has them, and their bytes are lost.
	 */
	struct hosted_owner *page_owners;
	void (*page_bring)(unsigned long at, unsigned long thread);
	void (*page_drop)(unsigned long at, unsigned long pages);
	/*
	 * The first files of the guest, which the kernel unpacks beside those it carries inside
	 * itself: an archive in its memory at physical address `first_files`, where a page begins,
	 * of so many bytes. 0 bytes when there are none.
	 */
	unsigned long first_files;
	unsigned long first_files_size;
	/*
	 * Makes `length` bytes of an open file from byte `at` on zeros, and gives their room on
	 * the host's disk back. The file stays as long as it is. The host gives room back in
	 * pieces of its own size, 64 KiB at most.
	 */
	long (*file_clear)(unsigned long open, unsigned long at, unsigned long length);
	/*
	 * Nanoseconds since 1970 began, in UTC, by the clock the host shows its user, or 0 when
	 * that is set before then. Unlike `clock` it moves when the host's clock is set.
	 */
	unsigned long (*wall_clock)(void);
	/*
	 * Which parts of the kernel's memory the host has ready: a bit for each 64 KiB, or NULL on
	 * a host that has all of it ready. memory_commit has the host make `length` bytes from
	 * byte `at` ready, and sets their bits. The kernel does so for what it allocates. A touch
	 * of a part that is not ready works too, but the host reports it on the stack the touch is
	 * made on, and takes up to 12 KiB there.
	 */
	const unsigned long *memory_ready;
	void (*memory_commit)(unsigned long at, unsigned long length);

	/*
	 * Connections to programs of the host. link_name puts what the guest calls program `index`,
	 * counted from 0, in `name` and returns its length, at most `capacity`, or 0 when there is
	 * no such program. link_open begins a connection to the one of that name and returns the
	 * connection's number, or -ENOENT; link_state says what it is in (HOSTED_LINK_*). link_space says where bytes to be sent go and how many, and link_sent
	 * that so many are there; link_waiting where those that came are, and link_taken that so
	 * many are not needed any more. One caller at a time does either. link_end has the host's
	 * program see the end after what was sent, and link_close that and gives up the number. The
	 * host sets HOSTED_IRQ_LINK in the first processor's word when connections are in another
	 * state, and link_news takes their numbers, up to `capacity`, and returns how many.
	 * None of these waits.
	 */
	unsigned long (*link_name)(unsigned long index, char *name, unsigned long capacity);
	long (*link_open)(const char *name, unsigned long length);
	unsigned long (*link_state)(unsigned long link);
	void *(*link_space)(unsigned long link, unsigned long *length);
	void (*link_sent)(unsigned long link, unsigned long length);
	const void *(*link_waiting)(unsigned long link, unsigned long *length);
	void (*link_taken)(unsigned long link, unsigned long length);
	void (*link_end)(unsigned long link);
	void (*link_close)(unsigned long link);
	unsigned long (*link_news)(unsigned long *links, unsigned long capacity);
	/*
	 * Connections that leave the computer. socket_connect begins a TCP connection to `to`, from
	 * the address `from` unless that is NULL, and returns its number as link_open does, or a
	 * negative error number. The socket is the host's own and one of the process of the guest
	 * thread `thread`, which waits for the calling task: to the host that process reaches the
	 * network with it. socket_here writes this side's address once the connection is made.
	 *
	 * link_error says why a connection ended that did not end well, as a positive error number,
	 * and 0 from then on. link_counts says how many bytes came and were not taken, and how many
	 * were sent and have not gone. link_finish has the other side see the end after what was
	 * sent, and bytes still come. link_set sets one of HOSTED_SOCKET_*. None of these waits,
	 * but for the host to make the socket.
	 */
	long (*socket_connect)(unsigned long thread, const struct hosted_address *from,
			       const struct hosted_address *to);
	long (*socket_here)(unsigned long link, struct hosted_address *here);
	long (*link_error)(unsigned long link);
	void (*link_counts)(unsigned long link, unsigned long *came, unsigned long *waits);
	void (*link_finish)(unsigned long link);
	void (*link_set)(unsigned long link, unsigned long which, unsigned long value);
	/*
	 * Datagrams that leave the computer. datagram_open gets a socket as socket_connect does,
	 * at the address `at`, and returns a number as for a connection, or a negative error
	 * number. The host chooses the port when `at` has none. `wanted` is of HOSTED_DATAGRAM_*.
	 * socket_here says its address, link_state says HOSTED_LINK_SPACE while the host takes datagrams, link_set and
	 * link_close are as for a connection, and the same interrupt tells of news.
	 *
	 * datagram_peer has datagrams come from one address alone and go there, or from anyone
	 * again with NULL. datagram_send sends one, to the peer when `to` is NULL; -EAGAIN while
	 * the host takes none. datagram_receive takes the next and returns its length, or a negative
	 * error number. Only a call that returned -EAGAIN has the interrupt tell of the next one.
	 */
	long (*datagram_open)(unsigned long thread, const struct hosted_address *at,
			      unsigned long wanted);
	long (*datagram_peer)(unsigned long link, const struct hosted_address *to);
	long (*datagram_send)(unsigned long link, const struct hosted_address *to,
			      const void *bytes, unsigned long length);
	long (*datagram_receive)(unsigned long link, void *to, unsigned long room,
				 struct hosted_address *from);
	/*
	 * Connections that come in. socket_bind takes the address `at` of the host for a socket of
	 * the process as socket_connect does, with a port the host chooses when it has none, and
	 * returns a number as for a connection, or a negative error number. With `ipv6_alone` the
	 * address that stands for all is not for IPv4 as well. socket_here says the address.
	 * socket_listen lets others connect to it, and the host keeps so many of them.
	 *
	 * link_state says HOSTED_LINK_BYTES while one waits, and the interrupt tells of it.
	 * socket_accept returns its number, a connection's like any other, and writes whose it is.
	 * -EAGAIN when there is none, and -ECONNABORTED when it left again. link_close gives
	 * the address up.
	 */
	long (*socket_bind)(unsigned long thread, const struct hosted_address *at,
			    unsigned long ipv6_alone);
	long (*socket_listen)(unsigned long thread, unsigned long place, unsigned long backlog);
	long (*socket_accept)(unsigned long thread, unsigned long place,
			      struct hosted_address *from);
	/*
	 * The addresses of the host, those it would rather reach the internet by first: as many as
	 * there is `room` for in `to`. Returns how many there are. The host sets HOSTED_IRQ_NETWORK
	 * in the first processor's word when there are others. It does not wait.
	 */
	unsigned long (*networks)(struct hosted_network *to, unsigned long room);
	/*
	 * The socket for datagrams hears what is sent to the group at the address `group`, on the
	 * host's network of its `scope`, or not any more with `join` 0. 0, or a negative error
	 * number.
	 */
	long (*datagram_group)(unsigned long link, const struct hosted_address *group,
			       unsigned long join);
	/*
	 * Names are answered by the host, which is asked by the process of the guest thread
	 * `thread`, any one there is. Returns a number as link_open does, for a connection that is
	 * made already, or a negative error number. A DNS message goes over it as over TCP, behind
	 * its length in two bytes, and its answer comes back so: one a program takes in a datagram,
	 * with `datagrams`. The end comes without one when there is no answer.
	 */
	long (*names_open)(unsigned long thread, unsigned long datagrams);
	/*
	 * A connection to the proxy that the process of the guest thread `thread` is, any one
	 * there is, for a program of the guest. Returns a number as link_open does, for a connection
	 * that is made already, or a negative error number. Once the beginning of a request has
	 * been sent over it (a CONNECT, or a request for a whole address), the process finds the
	 * way there as the host's settings have it, and the connection goes there from then on.
	 */
	long (*proxy_open)(unsigned long thread);
	/*
	 * Echo requests of ICMP (IPv4) or ICMPv6 (`ipv6`), which the process of the guest thread
	 * `thread` sends to the host, any one there is. echo_open returns a number as for a
	 * connection, or a negative error number; link_close is as for one, and the same interrupt
	 * tells of news. echo_send sends `length` bytes after the request's header, as `echo` says,
	 * for the guest thread `thread`, whose process opens the host another handle for the socket
	 * when there is to be one: 0, or a negative error number. echo_receive takes what came
	 * back for one into `echo`, and the bytes of an answer into `to`: their length, or a
	 * negative error number. -EAGAIN when nothing is there; only such a call has the interrupt
	 * tell of the next one.
	 */
	long (*echo_open)(unsigned long thread, unsigned long ipv6);
	long (*echo_send)(unsigned long link, unsigned long thread, const struct hosted_echo *echo,
			  const void *bytes, unsigned long length);
	long (*echo_receive)(unsigned long link, struct hosted_echo *echo, void *to,
			     unsigned long room);
	/*
	 * The bytes of a page that one process alone uses, where the host keeps them: in that
	 * process's memory (page_owners). page_reach reads (`write` 0) or writes `length` bytes
	 * at `bytes`, of the kernel's own, from byte `at` of the kernel's memory, inside one page.
	 * page_copy puts a copy of the page at `from` into the page at `to`, which the kernel just
	 * took for the process of the guest thread `thread` alone, in that process's memory: `to` is
	 * its own from then on. With `thread` 0 the copy is for the process whose own page `from`
	 * is (the kernel moves the page). Both return 0 when the host did not, and the kernel
	 * brings the page and does it itself. Either may be called with any lock held.
	 */
	unsigned long (*page_reach)(unsigned long at, void *bytes, unsigned long length,
				    unsigned long write);
	unsigned long (*page_copy)(unsigned long to, unsigned long from, unsigned long thread);
	/*
	 * page_copy_for is page_copy for the address space `space` (mm->context.space), whose
	 * process does not run now: the child of a fork. The host keeps a copy for a space with no
	 * process yet in mind, and moves it into that process's memory when the process starts;
	 * it returns 0 then, and the kernel makes the copy itself.
	 */
	unsigned long (*page_copy_for)(unsigned long to, unsigned long from, unsigned long space);
	/*
	 * A futex's atomic operation on the word at `address` of the process of the guest thread
	 * `thread`, which waits in the kernel: done by that thread, in the process's own memory,
	 * where a word of a page that is the process's own is. `op` is a FUTEX_OP_* with `operand`,
	 * or HOSTED_WORD_CMPXCHG, which writes `operand` where the word held `expected`. Returns
	 * what the word held before, with bit 32 set; 0 when the thread did not, and the kernel
	 * brings the page and does it itself.
	 */
	unsigned long (*user_word)(unsigned long thread, unsigned long address, unsigned long op,
				   unsigned long operand, unsigned long expected);
	/*
	 * The page at `at`, whose bytes are in the kernel's memory, goes into the memory of the
	 * process of the address space `space`, the only one that maps it, at `address`: the kernel
	 * took it to use it and is done. No table maps it meanwhile (a migration entry stands in
	 * for it) and its count is frozen, so nothing touches it while the host waits for the
	 * process to copy it. 0 when the host did not, and the page stays where it is.
	 */
	unsigned long (*page_home)(unsigned long at, unsigned long space, unsigned long address);
	/*
	 * The piece of the kernel's memory at `at` (HOSTED_PIECE_SHIFT) holds pages of the process
	 * of the address space `space` alone, which only that process and the kernel map: the
	 * host counts it as that process's own while no other process was given it. With `space`
	 * 0 it does not any more.
	 */
	void (*piece_own)(unsigned long at, unsigned long space);
	/*
	 * Memory that a connection's two sides both map. link_share has the host map the `count`
	 * pieces of HOSTED_SHARE_PIECE bytes at the physical addresses in `pieces`, one after the
	 * other, for the program of the host that serves connection `link`. 0, or a negative error
	 * number: -EOPNOTSUPP for a program that runs elsewhere and maps nothing of the kernel's. The
	 * pieces are the host's from then on, until it lets go of them: link_shares_gone then puts
	 * `cookie`, as link_share was given it, among those it returns, up to `capacity`, and the
	 * kernel may free the pieces. The host sets HOSTED_IRQ_LINK when there are any.
	 */
	long (*link_share)(unsigned long link, const unsigned long *pieces, unsigned long count,
			   unsigned long cookie);
	unsigned long (*link_shares_gone)(unsigned long *cookies, unsigned long capacity);
	/*
	 * Where a processor that runs the kernel's own code with interrupts on goes when one waits
	 * for it (kernel/interrupt.S). The host turns its interrupts off, writes the flags and the
	 * address it was at below its stack pointer and its registers as a struct pt_regs below
	 * those, and has it go on at `entry` with the stack pointer at that record. From `on`, the
	 * processor takes interrupts again; `out`, `flags` and `ret` are its last three
	 * instructions. A processor at one of those is not given a second record. The kernel says
	 * it once, before it first takes interrupts.
	 */
	void (*interrupt_entry)(unsigned long entry, unsigned long on, unsigned long out,
				unsigned long flags, unsigned long ret);
};

/* A piece of the kernel's memory, which the host gives a process as a whole. */
#define HOSTED_PIECE_SHIFT	16

#define HOSTED_WORD_CMPXCHG	16UL

/* The pieces memory is shared with the host in: as many bytes as the host maps at a time. */
#define HOSTED_SHARE_PIECE	(64UL << 10)

#define HOSTED_LINK_BYTES	1UL	/* some came and wait */
#define HOSTED_LINK_SPACE	2UL	/* more can be sent */
#define HOSTED_LINK_MADE	4UL	/* the program answered */
#define HOSTED_LINK_ENDED	8UL	/* no more come than wait */
#define HOSTED_LINK_BROKEN	16UL	/* what is sent goes nowhere */

/* How a socket for datagrams is to have its address. */
#define HOSTED_DATAGRAM_EXACT	1	/* with that port, or not at all */
#define HOSTED_DATAGRAM_SHARED	2	/* others that want it so too may have the same */
#define HOSTED_DATAGRAM_V6ONLY	4	/* one for IPv6 is not for IPv4 as well */

/* What can be set of a connection that leaves the computer. */
#define HOSTED_SOCKET_NODELAY	1UL	/* 1 sends small pieces at once */
#define HOSTED_SOCKET_KEEPALIVE	2UL	/* HOSTED_KEEPALIVE(), or 0 for never */
#define HOSTED_SOCKET_RESET	3UL	/* closing it breaks the connection off */
#define HOSTED_SOCKET_WHOLE	4UL	/* 1 never sends a datagram in pieces */
#define HOSTED_SOCKET_BROADCAST	5UL	/* 1 may send to everybody on a network */
/*
 * Asks after so many quiet seconds whether the other side is there, again after `again` seconds
 * without an answer, and takes it for gone after so many questions.
 */
#define HOSTED_KEEPALIVE(quiet, again, questions)	((unsigned long)(u32)(quiet) | \
	(unsigned long)min_t(u32, again, U16_MAX) << 32 | \
	(unsigned long)min_t(u32, questions, U8_MAX) << 48)
/*
 * How datagrams to a group go, for IPv4 and for IPv6: the host's network, 0 for the one it
 * chooses, from bit 32 on how many networks they cross at most, and bit 40 when the members on
 * this computer get them too.
 */
#define HOSTED_SOCKET_GROUPS4	6UL
#define HOSTED_SOCKET_GROUPS6	7UL
#define HOSTED_GROUPS_HOPS	32
#define HOSTED_GROUPS_HERE	(1UL << 40)

#define HOSTED_READY_SHIFT	16	/* a part of memory_ready */

#define HOSTED_ACCESS_READ	1U
#define HOSTED_ACCESS_WRITE	2U
#define HOSTED_ACCESS_EXECUTE	4U

#define HOSTED_IRQ_TIMER	1UL
/* What one processor asks of another (interrupt_send). */
#define HOSTED_IRQ_RESCHEDULE	2UL
#define HOSTED_IRQ_CALL		4UL
#define HOSTED_IRQ_STOP		8UL
/* Bytes for the console wait at the host (input). Only the first processor gets it. */
#define HOSTED_IRQ_INPUT	16UL
/* A processor's own work for when it takes interrupts. It sets the bit itself. */
#define HOSTED_IRQ_WORK		32UL
/* Connections are in another state (link_news). Only the first processor gets it. */
#define HOSTED_IRQ_LINK		64UL
/* The host asks the kernel to power off. Only the first processor gets it. */
#define HOSTED_IRQ_POWER	128UL
/* The host has other addresses (networks). Only the first processor gets it. */
#define HOSTED_IRQ_NETWORK	256UL

/* The code the kernel halts with when it panicked. */
#define HOSTED_HALT_PANIC	2

extern const struct hosted_host *hosted_host;

/*
 * Stop the kernel at a part of the architecture that is not written yet, and say which. A
 * part that is missing never returns as if it had worked.
 */
/* The timer ran out: called with interrupts off, inside irq_enter(). */
void hosted_timer_interrupt(void);

/* Gives the calling processor, `cpu`, its timer. */
void hosted_timer_start(unsigned int cpu);

/* The calling processor stops for good, as another one asked: its thread leaves the kernel. */
void hosted_stop_this_cpu(void) __attribute__((noreturn));

/* Stops the other processors, then ends the kernel with `code`. */
void hosted_halt(int code) __attribute__((noreturn));

void hosted_not_yet(const char *what) __attribute__((noreturn));

struct console;
struct tty_driver;

/* The terminal behind the kernel's console, for /dev/console. NULL until it is made. */
struct tty_driver *hosted_console_device(struct console *console, int *index);

/* Wakes those who wait for connections the host has news of (HOSTED_IRQ_LINK). */
#ifdef CONFIG_NET
void hosted_link_interrupt(void);
#else
static inline void hosted_link_interrupt(void)
{
}
#endif

/* Has the host asked for its addresses again (HOSTED_IRQ_NETWORK). */
#ifdef CONFIG_INET
void hosted_network_interrupt(void);
#else
static inline void hosted_network_interrupt(void)
{
}
#endif

/* Takes the bytes the host has for the console into its terminal (HOSTED_IRQ_INPUT). */
#ifdef CONFIG_TTY
void hosted_console_input(void);
#else
static inline void hosted_console_input(void)
{
}
#endif

#endif
