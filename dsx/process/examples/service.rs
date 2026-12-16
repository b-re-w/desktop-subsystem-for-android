//! Starts itself in a container as another user, the way a service does for a user it serves,
//! and says what it is there. For the test of that, which the host's SYSTEM user runs.
//!
//!     service <user's SID> <file for what is said>
//!
//! Ends with 0 when the program inside ran as the user, could make compartments and was refused
//! the user's files.

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    use dsx_base::user::current_user_sid;
    use dsx_process::contain::Container;
    use std::fs::File;
    use std::path::Path;
    use std::process::exit;

    const NAME: &str = "dsx.test.service";
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    if let ["inside", user] = words[..] {
        let own = current_user_sid().expect("who this is");
        let home = std::env::var_os("USERPROFILE").expect("the user's folder is named");
        let files = std::fs::read_dir(&home).map(|_| ());
        let compartments = dsx_syscall::Compartment::available();
        println!("inside as {own}; compartments: {compartments}; files of {home:?}: {files:?}");
        exit(i32::from(own != user || !compartments || files.is_ok()));
    }
    let [user, said] = words[..] else {
        eprintln!("usage: service <user's SID> <file for what is said>");
        exit(64);
    };
    let mut output = File::create(said).expect("the file for what is said");
    let run = || -> std::io::Result<u32> {
        let program = std::env::current_exe()?;
        let folder = program.parent().unwrap_or(Path::new("."));
        let container = Container::open_for(NAME, user)?;
        container.admit(folder)?;
        let ended = File::open("NUL")
            .and_then(|input| container.start_into(&program, &["inside", user], &input, &output))
            .and_then(|inside| inside.wait());
        container.dismiss(folder)?;
        ended
    };
    let ended = run();
    use std::io::Write;
    let own = current_user_sid();
    writeln!(output, "started by {own:?}; ended with {ended:?}").expect("the file can be written");
    exit(ended.map_or(1, |code| code as i32));
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("only a service on Windows starts a guest for another user so far");
}
