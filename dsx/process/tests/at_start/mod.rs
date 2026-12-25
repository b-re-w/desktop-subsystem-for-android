//! Which libraries Windows loads with a program, read from its file: for the test of each program
//! of a guest process, this package's own and the one each subsystem ships.

/// What a guest process cannot start without, in lower case: the system's base, the hypervisor's
/// library, the random numbers of Rust's maps, and the C runtime where it is not in the program.
const NEEDED: [&str; 6] = [
    "ntdll.dll",
    "kernel32.dll",
    "winhvplatform.dll",
    "bcryptprimitives.dll",
    "vcruntime140.dll",
    "vcruntime140_1.dll",
];

/// Names that stand for the base's own libraries, or for the C runtime's.
const NEEDED_SETS: [&str; 3] = [
    "api-ms-win-core-synch-",
    "api-ms-win-core-memory-",
    "api-ms-win-crt-",
];

/// Finds that `program` loads nothing else as it starts.
pub fn check(program: &str) {
    let loaded = loaded_with(&std::fs::read(program).unwrap());
    assert!(
        loaded.iter().any(|name| name == "winhvplatform.dll"),
        "this is not the list of what it loads: {loaded:?}"
    );
    let others: Vec<_> = (loaded.iter())
        .filter(|name| !NEEDED.contains(&name.as_str()))
        .filter(|name| !NEEDED_SETS.iter().any(|set| name.starts_with(set)))
        .collect();
    assert!(
        others.is_empty(),
        "every guest process would load {others:?} as it starts, which costs each of them time and \
         memory. A library that only some need belongs in the list of dsx/process/link_guest_program.rs"
    );
}

/// The libraries in the import table of the 64-bit program `file`, in lower case. Those that are
/// loaded later are in another table.
fn loaded_with(file: &[u8]) -> Vec<String> {
    let half = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap()) as usize;
    let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
    let header = word(0x3C);
    assert_eq!(&file[header..header + 4], b"PE\0\0");
    let (sections, optional) = (half(header + 6), header + 24);
    assert_eq!(half(optional), 0x20B, "a 64-bit program");
    let first = optional + half(header + 20);
    // Where in the file what is at `address` in the loaded program is.
    let place = |address: usize| {
        (0..sections)
            .map(|index| first + index * 40)
            .find_map(|at| {
                let (start, len) = (word(at + 12), word(at + 16));
                (start..start + len)
                    .contains(&address)
                    .then(|| address - start + word(at + 20))
            })
            .unwrap()
    };
    // The second of the tables that the header names, of records of 20 bytes with the name fourth.
    (place(word(optional + 112 + 8))..)
        .step_by(20)
        .map(|record| word(record + 12))
        .take_while(|&name| name != 0)
        .map(|name| {
            let bytes = file[place(name)..].split(|&byte| byte == 0).next();
            String::from_utf8_lossy(bytes.unwrap()).to_lowercase()
        })
        .collect()
}
