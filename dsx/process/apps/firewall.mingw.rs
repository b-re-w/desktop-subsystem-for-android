//! The rules of Windows' firewall for a program.

use std::path::Path;

use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, INetFwRules, NetFwPolicy2, NetFwRule, NET_FW_ACTION,
    NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK, NET_FW_IP_PROTOCOL_ANY, NET_FW_PROFILE2_DOMAIN,
    NET_FW_PROFILE2_PRIVATE, NET_FW_PROFILE2_PUBLIC, NET_FW_PROFILE_TYPE2, NET_FW_RULE_DIR_IN,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Variant::VARIANT;

use super::{Made, Mark, Network, Rules};

/// Windows' name for the kind of network.
pub fn profile(network: Network) -> NET_FW_PROFILE_TYPE2 {
    match network {
        Network::Private => NET_FW_PROFILE2_PRIVATE,
        Network::Public => NET_FW_PROFILE2_PUBLIC,
        Network::Domain => NET_FW_PROFILE2_DOMAIN,
    }
}

/// What the firewall does with connections from such a network.
pub fn action(network: Network) -> NET_FW_ACTION {
    if network.is_allowed() {
        NET_FW_ACTION_ALLOW
    } else {
        NET_FW_ACTION_BLOCK
    }
}

/// Whether `rule`, the program a rule names, is `program`. A rule may name it with a variable
/// (Windows' own console writes `%ProgramFiles%`) and in any case.
pub fn names_program(rule: &str, program: &Path) -> bool {
    let plain = |text: &str| text.replace('/', "\\").to_lowercase();
    !rule.is_empty() && plain(&expanded(rule)) == plain(&program.to_string_lossy())
}

/// `text` with its environment variables filled in, or as it is when Windows cannot.
fn expanded(text: &str) -> String {
    use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut buffer = vec![0u16; 32768];
    // SAFETY: NUL-terminated text and a buffer of the length given.
    let length = unsafe {
        ExpandEnvironmentStringsW(wide.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32)
    } as usize;
    // The length counts the NUL at the end; 0 is a failure.
    match length {
        1.. if length <= buffer.len() => String::from_utf16_lossy(&buffer[..length - 1]),
        _ => text.to_string(),
    }
}

/// Makes the rules of the program that a subsystem's guest runs as, once.
pub fn make_once(wanted: &Rules<'_>, mark: &dyn Mark) -> Result<Made, String> {
    if mark.is_set() {
        return Ok(Made::Before);
    }
    make_and(wanted, || mark.set()).map(|made| match made {
        true => Made::Rules,
        false => Made::Answered,
    })
}

/// Takes back what [`make_once`] did in an installation that fails. Setup runs it only where no
/// earlier installation had made the rules. Rules the program had before that are not touched:
/// [`make_once`] left them, and recorded nothing.
pub fn undo(program: &Path, mark: &dyn Mark) -> Result<(), String> {
    match mark.is_set() {
        true => remove_and_forget(program, mark),
        false => Ok(()),
    }
}

/// Removes every rule of `program`: the ones [`make_once`] made, as the user left them, and any
/// that Windows or the user added for it.
pub fn remove_and_forget(program: &Path, mark: &dyn Mark) -> Result<(), String> {
    let removed = remove(&[program]);
    mark.clear()?;
    removed
}

/// Makes the rules of a program that has none. One that was there before is the user's, and then
/// this changes nothing. Says whether it made them.
pub fn make(wanted: &Rules<'_>) -> Result<bool, String> {
    make_and(wanted, || Ok(()))
}

/// [`make`], and `then` once they are there.
fn make_and(wanted: &Rules<'_>, then: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
    with_com(|| {
        let rules = rules()?;
        if !rules_of(&rules, &[wanted.program])?.is_empty() {
            return Ok(false);
        }
        let made = Network::ALL
            .into_iter()
            .try_for_each(|network| add(&rules, wanted, network))
            .and_then(|()| then());
        // All of them, or none: with a part of them Windows would still ask.
        match made {
            Ok(()) => Ok(true),
            Err(why) => Err(match remove_all(&rules, &[wanted.program]) {
                Ok(()) => why,
                Err(left) => format!("{why}; {left}"),
            }),
        }
    })
}

/// Has the rules of the program `from` name the program `to`. `renamed` gives the new name of a
/// rule by the one it has, or none for a rule whose name stays.
pub fn follow(
    from: &Path,
    to: &Path,
    renamed: impl Fn(&str) -> Option<String>,
) -> Result<(), String> {
    with_com(|| {
        let program = BSTR::from(to.to_string_lossy().as_ref());
        for rule in rules_of(&rules()?, &[from])? {
            // SAFETY: plain COM calls on a rule of the firewall's.
            let changed = unsafe {
                rule.SetApplicationName(&program).and_then(|()| {
                    match renamed(&rule.Name()?.to_string()) {
                        Some(name) => rule.SetName(&BSTR::from(name)),
                        None => Ok(()),
                    }
                })
            };
            changed.map_err(|why| format!("a rule of {} stays: {why}", from.display()))?;
        }
        Ok(())
    })
}

/// Removes every rule of `programs`.
pub fn remove(programs: &[&Path]) -> Result<(), String> {
    if programs.is_empty() {
        return Ok(());
    }
    with_com(|| remove_all(&rules()?, programs))
}

/// Runs `work` with COM started on this thread for it, and stopped after.
fn with_com<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    // SAFETY: COM for this thread only; it is stopped below, once `work` has dropped every
    // object it made.
    let started = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if started.is_err() {
        return Err(format!("COM did not start on this thread: {started}"));
    }
    let done = work();
    // SAFETY: matches the start above.
    unsafe { CoUninitialize() };
    done
}

/// This computer's own rules.
fn rules() -> Result<INetFwRules, String> {
    // SAFETY: plain COM calls on this thread's apartment.
    unsafe {
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("Windows' firewall is not available: {e}"))?;
        policy.Rules()
    }
    .map_err(|e| format!("reading the firewall's rules: {e}"))
}

/// The rules that name one of `programs`, for connections in and out.
fn rules_of(rules: &INetFwRules, programs: &[&Path]) -> Result<Vec<INetFwRule>, String> {
    let failed = |e: windows::core::Error| format!("listing the firewall's rules: {e}");
    let mut found = Vec::new();
    // SAFETY: plain COM calls; each VARIANT is this function's and clears itself.
    unsafe {
        let each: IEnumVARIANT = rules
            ._NewEnum()
            .and_then(|each| each.cast())
            .map_err(failed)?;
        loop {
            let mut next = [VARIANT::default()];
            let mut count = 0;
            each.Next(&mut next, &mut count).ok().map_err(failed)?;
            if count == 0 {
                return Ok(found);
            }
            let rule: INetFwRule = IDispatch::try_from(&next[0])
                .and_then(|rule| rule.cast())
                .map_err(failed)?;
            // A rule for every program names none.
            let named = rule.ApplicationName().unwrap_or_default().to_string();
            if (programs.iter()).any(|program| names_program(&named, program)) {
                found.push(rule);
            }
        }
    }
}

fn add(rules: &INetFwRules, wanted: &Rules<'_>, network: Network) -> Result<(), String> {
    let name = (wanted.name)(network);
    let make = || -> windows::core::Result<()> {
        // SAFETY: plain COM calls on a rule that is no part of the firewall until it is added.
        unsafe {
            let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
            rule.SetName(&BSTR::from(name.as_str()))?;
            rule.SetDescription(&BSTR::from(wanted.description))?;
            rule.SetApplicationName(&BSTR::from(wanted.program.to_string_lossy().as_ref()))?;
            // Every protocol, port and address: a guest's program listens with TCP and UDP, over IPv4 and
            // IPv6, on ports of its own choice.
            rule.SetProtocol(NET_FW_IP_PROTOCOL_ANY.0)?;
            rule.SetDirection(NET_FW_RULE_DIR_IN)?;
            rule.SetProfiles(profile(network).0)?;
            rule.SetAction(action(network))?;
            // What comes from the internet through a tunnel (Teredo) is dropped without a question:
            // it is not from the private network.
            rule.SetEdgeTraversal(VARIANT_FALSE)?;
            rule.SetEnabled(VARIANT_TRUE)?;
            rules.Add(&rule)
        }
    };
    make().map_err(|e| format!("adding the rule {name}: {e}"))
}

/// Removes every rule of `programs`, going on past one that cannot be removed.
fn remove_all(rules: &INetFwRules, programs: &[&Path]) -> Result<(), String> {
    let mut failed = Vec::new();
    for (index, rule) in rules_of(rules, programs)?.iter().enumerate() {
        // The firewall removes a rule by its name, which other programs' rules may share, so
        // the rule first gets a name that no other has.
        let name = BSTR::from(format!("dsx-remove-{}-{index}", std::process::id()));
        // SAFETY: plain COM calls on a rule of the firewall's.
        let removed = unsafe { rule.SetName(&name).and_then(|()| rules.Remove(&name)) };
        if let Err(why) = removed {
            failed.push(format!("removing a rule of {programs:?}: {why}"));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}
