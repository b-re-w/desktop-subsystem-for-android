//! What lets programs of the host connect to programs inside an app container over the host's
//! own addresses: 127.0.0.1, ::1 and the host's addresses on its networks, which Windows carries
//! the same way.
//!
//! Windows' firewall drops every connection and datagram over those addresses that comes to a
//! socket of an app container from a program outside it, as the socket accepts it. Its
//! exemption for an app opens the other way only, a program inside connecting out, and opens
//! that too wide: a program inside would reach every program of the host that listens only on
//! the host's own addresses.
//!
//! So this adds the one rule that is missing, through the host's filtering platform: at the layer
//! where a socket accepts a connection or a first datagram, a permit for sockets of this container
//! for what comes over the host's own addresses. It is the only filter of a sublayer of its own
//! that the host weighs before every other, and it cannot be overridden: the firewall's own block
//! of that traffic is in a sublayer it weighs after. Nothing changes where a connection is made,
//! so a program inside still reaches no program of the host over those addresses. Connections
//! from other computers do not come over them, so for those the firewall decides by the
//! program, as before.
//!
//! The sublayer and its filters belong to a session of the platform that ends with the handle:
//! when this is dropped, and when this process ends however it does, the host takes them away.

use std::io::{Error, Result};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0, FwpmSubLayerAdd0, FwpmTransactionAbort0,
    FwpmTransactionBegin0, FwpmTransactionCommit0, FWPM_ACTION0, FWPM_CONDITION_ALE_PACKAGE_ID,
    FWPM_CONDITION_FLAGS, FWPM_DISPLAY_DATA0, FWPM_FILTER0, FWPM_FILTER_CONDITION0,
    FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4,
    FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6, FWPM_SESSION0, FWPM_SESSION_FLAG_DYNAMIC, FWPM_SUBLAYER0,
    FWP_ACTION_PERMIT, FWP_CONDITION_FLAG_IS_LOOPBACK, FWP_CONDITION_VALUE0,
    FWP_CONDITION_VALUE0_0, FWP_MATCH_EQUAL, FWP_MATCH_FLAGS_ALL_SET, FWP_SID, FWP_UINT32,
};
use windows_sys::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, PSID};
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_WINNT;

/// The weight of the sublayer: the highest there is, above the firewall's.
const FIRST: u16 = u16::MAX;

/// An open session of the host's filtering platform, which holds the permit.
pub(crate) struct Reachable(HANDLE);

// SAFETY: the handle is of the platform's session, which any thread may use and close.
unsafe impl Send for Reachable {}
// SAFETY: as above.
unsafe impl Sync for Reachable {}

fn checked(result: u32) -> Result<()> {
    match result {
        0 => Ok(()),
        error => Err(Error::from_raw_os_error(error as i32)),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

impl Reachable {
    /// Lets programs of the host reach sockets of the container `container` over the host's own
    /// addresses, while this is kept. Only an administrator may.
    pub(crate) fn open(container: PSID) -> Result<Self> {
        let session = FWPM_SESSION0 {
            flags: FWPM_SESSION_FLAG_DYNAMIC,
            ..Default::default()
        };
        let mut engine = null_mut();
        // SAFETY: this computer's platform, the caller's own rights, and a session that outlives
        // the call.
        checked(unsafe {
            FwpmEngineOpen0(null(), RPC_C_AUTHN_WINNT, null(), &session, &mut engine)
        })?;
        let this = Self(engine);
        // SAFETY: a session this value owns.
        checked(unsafe { FwpmTransactionBegin0(this.0, 0) })?;
        // Both filters are there, or none is.
        if let Err(why) = this.add(container) {
            // SAFETY: the transaction begun above.
            unsafe { FwpmTransactionAbort0(this.0) };
            return Err(why);
        }
        // SAFETY: as above.
        checked(unsafe { FwpmTransactionCommit0(this.0) })?;
        Ok(this)
    }

    fn add(&self, container: PSID) -> Result<()> {
        let sublayer = key(container)?;
        let mut name = wide("Programs of the host reach programs in a container");
        let mut about = wide(
            "Lets sockets of one app container accept what programs outside it send over the \
             host's own addresses. Nothing else.",
        );
        let shown = FWPM_DISPLAY_DATA0 {
            name: name.as_mut_ptr(),
            description: about.as_mut_ptr(),
        };
        let layer = FWPM_SUBLAYER0 {
            subLayerKey: sublayer,
            displayData: shown,
            weight: FIRST,
            ..Default::default()
        };
        // SAFETY: an open session, and a sublayer whose names outlive the call.
        checked(unsafe { FwpmSubLayerAdd0(self.0, &layer, null_mut()) })?;
        let mut conditions = [
            // The socket that accepts is one of the container's.
            FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_ALE_PACKAGE_ID,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: FWP_CONDITION_VALUE0 {
                    r#type: FWP_SID,
                    Anonymous: FWP_CONDITION_VALUE0_0 {
                        sid: container.cast(),
                    },
                },
            },
            // What comes, comes over the host's own addresses.
            FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_FLAGS,
                matchType: FWP_MATCH_FLAGS_ALL_SET,
                conditionValue: FWP_CONDITION_VALUE0 {
                    r#type: FWP_UINT32,
                    Anonymous: FWP_CONDITION_VALUE0_0 {
                        uint32: FWP_CONDITION_FLAG_IS_LOOPBACK,
                    },
                },
            },
        ];
        for layer in [
            FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4,
            FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6,
        ] {
            let filter = FWPM_FILTER0 {
                displayData: shown,
                // A permit nothing weighed later turns into a block.
                flags: FWPM_FILTER_FLAG_CLEAR_ACTION_RIGHT,
                layerKey: layer,
                subLayerKey: sublayer,
                numFilterConditions: conditions.len() as u32,
                filterCondition: conditions.as_mut_ptr(),
                action: FWPM_ACTION0 {
                    r#type: FWP_ACTION_PERMIT,
                    ..Default::default()
                },
                ..Default::default()
            };
            // SAFETY: an open session, and a filter whose names, conditions and identifier
            // outlive the call. The platform keeps copies.
            checked(unsafe { FwpmFilterAdd0(self.0, &filter, null_mut(), null_mut()) })?;
        }
        Ok(())
    }
}

impl Drop for Reachable {
    fn drop(&mut self) {
        // SAFETY: the session is this value's own. Its sublayer and filters go with it.
        unsafe { FwpmEngineClose0(self.0) };
    }
}

/// A key for a sublayer that no other has: four numbers of the container's identifier, this
/// process's number and how many sublayers it made before. The same container may be opened for
/// two users at once, and each gets a sublayer of its own.
fn key(container: PSID) -> Result<GUID> {
    static MADE: AtomicU32 = AtomicU32::new(0);
    // SAFETY: the container's identifier, which the caller keeps; the host answers within it.
    let numbers: Vec<u32> = unsafe {
        let count = *GetSidSubAuthorityCount(container);
        (0..u32::from(count))
            .map(|index| *GetSidSubAuthority(container, index))
            .collect()
    };
    // An app container's identifier has eight numbers after its kind: the first says it is one.
    let [_, a, b, c, ..] = numbers[..] else {
        return Err(Error::new(
            std::io::ErrorKind::InvalidInput,
            "the identifier is not one of an app container",
        ));
    };
    let made = MADE.fetch_add(1, Ordering::Relaxed);
    Ok(GUID {
        data1: a,
        data2: b as u16,
        data3: (b >> 16) as u16,
        data4: [
            c as u8,
            (c >> 8) as u8,
            std::process::id() as u8,
            (std::process::id() >> 8) as u8,
            (std::process::id() >> 16) as u8,
            made as u8,
            (made >> 8) as u8,
            (made >> 16) as u8,
        ],
    })
}
