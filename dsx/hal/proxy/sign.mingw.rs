//! The tokens of the user that this thread runs as, made by Windows (SSPI), as its own programs
//! have them made for a proxy.

use super::{Scheme, Signer, Signing, Token};
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{SEC_E_OK, SEC_I_CONTINUE_NEEDED};
use windows_sys::Win32::Security::Authentication::Identity::{
    AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer, FreeCredentialsHandle,
    InitializeSecurityContextW, SecBuffer, SecBufferDesc, ISC_REQ_ALLOCATE_MEMORY,
    ISC_REQ_CONNECTION, SECBUFFER_TOKEN, SECBUFFER_VERSION, SECPKG_CRED_OUTBOUND,
    SECURITY_NATIVE_DREP,
};
use windows_sys::Win32::Security::Credentials::SecHandle;

/// The user this thread runs as, also one it acts as for a while.
pub struct User;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

impl Signer for User {
    fn begin(&self, scheme: Scheme, proxy: &str) -> io::Result<Box<dyn Signing>> {
        let package = wide(scheme.name());
        let mut credentials = SecHandle {
            dwLower: 0,
            dwUpper: 0,
        };
        let mut expiry = 0;
        // SAFETY: the name ends with a zero, and no name of a user and nothing else is given, so
        // the credentials are those of whom this thread runs as.
        let result = unsafe {
            AcquireCredentialsHandleW(
                null(),
                package.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                null(),
                null(),
                None,
                null(),
                &mut credentials,
                &mut expiry,
            )
        };
        if result != SEC_E_OK {
            return Err(io::Error::from_raw_os_error(result));
        }
        Ok(Box::new(Context {
            credentials,
            context: None,
            // A proxy is a service of HTTP to Kerberos, by the name it was reached by.
            target: wide(&format!("HTTP/{proxy}")),
        }))
    }
}

struct Context {
    credentials: SecHandle,
    context: Option<SecHandle>,
    target: Vec<u16>,
}

impl Signing for Context {
    fn next(&mut self, said: &[u8]) -> io::Result<Token> {
        let mut given = SecBuffer {
            cbBuffer: u32::try_from(said.len()).map_err(|_| io::ErrorKind::InvalidData)?,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: said.as_ptr().cast_mut().cast(),
        };
        let input = SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 1,
            pBuffers: &mut given,
        };
        let mut made = SecBuffer {
            cbBuffer: 0,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: null_mut(),
        };
        let mut output = SecBufferDesc {
            ulVersion: SECBUFFER_VERSION,
            cBuffers: 1,
            pBuffers: &mut made,
        };
        let mut new = self.context.unwrap_or(SecHandle {
            dwLower: 0,
            dwUpper: 0,
        });
        let (mut attributes, mut expiry) = (0, 0);
        let first = self.context.is_none();
        // SAFETY: the handles are this value's own, the name ends with a zero, what the proxy
        // said is read before the call returns, and Windows makes the room for the token.
        let result = unsafe {
            InitializeSecurityContextW(
                &self.credentials,
                self.context
                    .as_ref()
                    .map_or(null(), |context| context as *const SecHandle),
                self.target.as_ptr(),
                ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_CONNECTION,
                0,
                SECURITY_NATIVE_DREP,
                if first { null() } else { &input },
                0,
                &mut new,
                &mut output,
                &mut attributes,
                &mut expiry,
            )
        };
        if first && result >= 0 {
            self.context = Some(new);
        }
        let bytes = if made.pvBuffer.is_null() {
            Vec::new()
        } else {
            // SAFETY: Windows made the token, as long as it says, and it is freed once.
            unsafe {
                let bytes =
                    std::slice::from_raw_parts(made.pvBuffer.cast::<u8>(), made.cbBuffer as usize)
                        .to_vec();
                FreeContextBuffer(made.pvBuffer);
                bytes
            }
        };
        match result {
            SEC_E_OK => Ok(Token { bytes, done: true }),
            SEC_I_CONTINUE_NEEDED => Ok(Token { bytes, done: false }),
            // Steps that the proxy's schemes never ask of a program that connects.
            result => Err(io::Error::from_raw_os_error(result)),
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the handles are this value's own, and each is let go of once.
        unsafe {
            if let Some(context) = &self.context {
                DeleteSecurityContext(context);
            }
            FreeCredentialsHandle(&self.credentials);
        }
    }
}
