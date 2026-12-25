//! The rules of Windows' firewall for the program Android's processes run as.
//!
//! An Android app that listens for others listens with a socket of its own host process, so the
//! firewall knows it by that program (`dsa-process.exe`). Where no rule covers the program,
//! Windows asks the user the first time it listens, and names the program rather than the app.
//! The installer decides instead ([`make`], `dsa-hostd set-firewall-rules`): connections from
//! private networks are allowed, and those from public and domain networks are blocked.
//!
//! Each app's processes run from a program of the app's own ([`crate::app_programs`]), which gets
//! the same rules under the app's name as it is made ([`OfApps`]), and loses them with the app. The
//! rules of `dsa-process.exe` are for Android's own processes, and for an app without a program.
//!
//! No other program of DSA's listens on an address that other computers reach, so none gets a
//! rule.
//!
//! The rules are the user's from then on. They are made once: a value in DSA's registry key
//! says so, and an update or a repair that finds it changes nothing, so a rule the user changed
//! stays changed and one the user removed stays away. Uninstalling removes every rule of the
//! program ([`remove`]), whatever its name is by then.

use std::path::{Path, PathBuf};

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

use dsa_exe_resources::shell::FIREWALL_RULE_DESCRIPTION;

use crate::host_config::GUEST_PROGRAM;
use crate::paths::{read_dsa_value, remove_dsa_value, write_dsa_value};

/// The value of DSA's registry key that says the rules were made.
pub const MADE: &str = "FirewallRules";

/// What the firewall does with connections from one kind of network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    /// The rule's name in Windows' list of rules.
    pub name: &'static str,
    pub profile: NET_FW_PROFILE_TYPE2,
    pub action: NET_FW_ACTION,
}

/// A rule for each kind of network, so that the user changes one without the others. Every kind
/// has one: where a program has no rule for the network the computer is on, Windows asks.
pub const NETWORKS: [Network; 3] = [
    Network {
        name: "Desktop Subsystem for Android apps (private networks)",
        profile: NET_FW_PROFILE2_PRIVATE,
        action: NET_FW_ACTION_ALLOW,
    },
    Network {
        name: "Desktop Subsystem for Android apps (public networks)",
        profile: NET_FW_PROFILE2_PUBLIC,
        action: NET_FW_ACTION_BLOCK,
    },
    Network {
        name: "Desktop Subsystem for Android apps (domain networks)",
        profile: NET_FW_PROFILE2_DOMAIN,
        action: NET_FW_ACTION_BLOCK,
    },
];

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

/// What [`make`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    /// The rules are there now.
    Rules,
    /// They were made before, and are the user's to change.
    Before,
    /// The program had rules already: the user answered Windows' question before DSA made rules.
    /// The answer stays.
    Answered,
}

/// Makes the rules for the program in `program_folder`, once.
pub fn make(program_folder: &Path) -> Result<Made, String> {
    if read_dsa_value(MADE).is_some() {
        return Ok(Made::Before);
    }
    with_com(|| {
        let program = program_folder.join(GUEST_PROGRAM);
        let rules = rules()?;
        if !rules_of(&rules, &[&program])?.is_empty() {
            return Ok(Made::Answered);
        }
        let made = NETWORKS
            .iter()
            .try_for_each(|network| {
                let description = described_in(program_folder);
                add(&rules, network, network.name, &description, &program)
            })
            .and_then(|()| write_dsa_value(MADE, "1"));
        // All of them, or none: with a part of them Windows would still ask.
        if let Err(why) = made {
            let left = remove_all(&rules, &[&program]);
            return Err(match left {
                Ok(()) => why,
                Err(left) => format!("{why}; {left}"),
            });
        }
        Ok(Made::Rules)
    })
}

/// Removes every rule of the program in `program_folder`: the ones [`make`] made, as the user
/// left them, and any that Windows or the user added for it.
pub fn remove(program_folder: &Path) -> Result<(), String> {
    let removed = with_com(|| remove_all(&rules()?, &[&program_folder.join(GUEST_PROGRAM)]));
    remove_dsa_value(MADE)?;
    removed
}

/// Takes back what [`make`] did in an installation that fails. Setup runs it only where no
/// earlier installation had made the rules. Rules the program had before that are not touched:
/// [`make`] left them, and recorded nothing.
pub fn undo(program_folder: &Path) -> Result<(), String> {
    match read_dsa_value(MADE) {
        Some(_) => remove(program_folder),
        None => Ok(()),
    }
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

/// What the rules say of themselves, which Windows shows each user in their own language.
fn described_in(program_folder: &Path) -> String {
    format!(
        "@{},-{FIREWALL_RULE_DESCRIPTION}",
        program_folder.join("dsa-app-window.exe").display()
    )
}

/// The name of an app's rule for `network`. It never starts with the app's own words: Windows reads
/// a name that starts with `@` as the place of a text in some file.
pub fn rule_name(app: &str, network: &Network) -> String {
    let kind = network.name.rsplit('(').next().unwrap_or_default();
    // Windows keeps a rule as text with `|` between its parts.
    format!("DSA: {} ({kind}", app.replace('|', " "))
}

/// The rules of the apps' own programs.
pub struct OfApps {
    /// Where DSA's programs are.
    pub program_folder: PathBuf,
}

impl crate::app_programs::Rules for OfApps {
    fn make(&self, program: &Path, app: &str) -> Result<(), String> {
        with_com(|| {
            let rules = rules()?;
            // One that was there before, as when an app is installed again after its folder was
            // lost, is the user's.
            if !rules_of(&rules, &[program])?.is_empty() {
                return Ok(());
            }
            let description = described_in(&self.program_folder);
            let made = NETWORKS.iter().try_for_each(|network| {
                let name = rule_name(app, network);
                add(&rules, network, &name, &description, program)
            });
            // All of them, or none: with a part of them Windows would still ask.
            made.map_err(|why| match remove_all(&rules, &[program]) {
                Ok(()) => why,
                Err(left) => format!("{why}; {left}"),
            })
        })
    }

    fn follow(&self, from: &Path, to: &Path, app: &str) -> Result<(), String> {
        with_com(|| {
            let program = BSTR::from(to.to_string_lossy().as_ref());
            for rule in rules_of(&rules()?, &[from])? {
                // SAFETY: plain COM calls on a rule of the firewall's.
                let changed = unsafe {
                    rule.SetApplicationName(&program).and_then(|()| {
                        // One the user made has a name of the user's.
                        let name = rule.Name()?.to_string();
                        match (NETWORKS.iter())
                            .find(|network| name.starts_with("DSA: ") && ends_for(&name, network))
                        {
                            Some(network) => rule.SetName(&BSTR::from(rule_name(app, network))),
                            None => Ok(()),
                        }
                    })
                };
                changed.map_err(|why| format!("a rule of {} stays: {why}", from.display()))?;
            }
            Ok(())
        })
    }

    fn remove(&self, programs: &[PathBuf]) -> Result<(), String> {
        if programs.is_empty() {
            return Ok(());
        }
        let programs: Vec<&Path> = programs.iter().map(PathBuf::as_path).collect();
        with_com(|| remove_all(&rules()?, &programs))
    }
}

/// Whether a rule named `name` is the one for `network`.
fn ends_for(name: &str, network: &Network) -> bool {
    let kind = network.name.rsplit('(').next().unwrap_or_default();
    name.ends_with(&format!("({kind}"))
}

fn add(
    rules: &INetFwRules,
    network: &Network,
    name: &str,
    description: &str,
    program: &Path,
) -> Result<(), String> {
    let make = || -> windows::core::Result<()> {
        // SAFETY: plain COM calls on a rule that is no part of the firewall until it is added.
        unsafe {
            let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
            rule.SetName(&BSTR::from(name))?;
            rule.SetDescription(&BSTR::from(description))?;
            rule.SetApplicationName(&BSTR::from(program.to_string_lossy().as_ref()))?;
            // Every protocol, port and address: an app listens with TCP and UDP, over IPv4 and
            // IPv6, on ports of its own choice.
            rule.SetProtocol(NET_FW_IP_PROTOCOL_ANY.0)?;
            rule.SetDirection(NET_FW_RULE_DIR_IN)?;
            rule.SetProfiles(network.profile.0)?;
            rule.SetAction(network.action)?;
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
        let name = BSTR::from(format!("dsa-remove-{}-{index}", std::process::id()));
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
