//! Who the user is, said to a proxy that asks.
//!
//! A proxy that answers 407 may ask for the user's own sign-in (Negotiate, which is Kerberos or
//! NTLM, or NTLM alone), and the host's programs give it without asking the user: the host makes
//! the tokens for the user who is signed in. A program of the guest is not that user to the
//! host, and the process it runs in may have no right to the user's sign-in, so a [`Signer`]
//! makes the tokens wherever the user's rights are: in this process, or in another one that
//! answers over a stream ([`Remote`], [`serve`]).
//!
//! What goes over such a stream, each piece behind its length in four bytes (little-endian):
//! first the scheme (1 for Negotiate, 2 for NTLM) and the proxy's name, then for each step what
//! the proxy said (nothing for the first), each answered by 0 and the token, or by 1 alone when
//! there is none.

use std::io::{self, ErrorKind, Read, Write};

#[cfg(windows)]
#[path = "sign.mingw.rs"]
mod host;
#[cfg(windows)]
pub use host::User;

/// How the user is to be known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// Kerberos where the proxy has it, NTLM otherwise.
    Negotiate,
    Ntlm,
}

impl Scheme {
    /// As the proxy's `Proxy-Authenticate` and the answer's `Proxy-Authorization` write it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Negotiate => "Negotiate",
            Self::Ntlm => "NTLM",
        }
    }

    fn number(self) -> u8 {
        match self {
            Self::Negotiate => 1,
            Self::Ntlm => 2,
        }
    }

    fn of(number: u8) -> Option<Self> {
        match number {
            1 => Some(Self::Negotiate),
            2 => Some(Self::Ntlm),
            _ => None,
        }
    }
}

/// The tokens for one connection to a proxy, one for each step.
pub trait Signing: Send {
    /// The next token, for what the proxy said (nothing at first), and whether the proxy is to
    /// need no other after it.
    fn next(&mut self, said: &[u8]) -> io::Result<Token>;
}

/// A token, and whether it is the last one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub bytes: Vec<u8>,
    pub done: bool,
}

/// Makes the tokens of the user for a proxy.
pub trait Signer: Sync {
    /// Begins for the proxy at `proxy`, a name or an address.
    fn begin(&self, scheme: Scheme, proxy: &str) -> io::Result<Box<dyn Signing>>;
}

/// Nobody: a proxy that asks hears no answer from here, and the program is told that it asked.
pub struct Nobody;

impl Signer for Nobody {
    fn begin(&self, _: Scheme, _: &str) -> io::Result<Box<dyn Signing>> {
        Err(ErrorKind::Unsupported.into())
    }
}

/// The longest piece that goes over the stream: tokens are a few kilobytes at most.
const LONGEST_PIECE: usize = 64 * 1024;

fn put(stream: &mut impl Write, pieces: &[&[u8]]) -> io::Result<()> {
    let length: usize = pieces.iter().map(|piece| piece.len()).sum();
    let length = u32::try_from(length).map_err(|_| ErrorKind::InvalidInput)?;
    let mut all = length.to_le_bytes().to_vec();
    for piece in pieces {
        all.extend_from_slice(piece);
    }
    stream.write_all(&all)
}

/// The next piece, `None` at the end of the stream.
fn take(stream: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    match stream.read_exact(&mut length) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > LONGEST_PIECE {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut piece = vec![0; length];
    stream.read_exact(&mut piece)?;
    Ok(Some(piece))
}

/// Makes tokens in another process, over a stream that `open` gives for each connection to a
/// proxy.
pub struct Remote<F>(pub F);

struct Asking<S>(S);

impl<S: Read + Write + Send> Signing for Asking<S> {
    fn next(&mut self, said: &[u8]) -> io::Result<Token> {
        put(&mut self.0, &[said])?;
        let answer = take(&mut self.0)?.ok_or(ErrorKind::UnexpectedEof)?;
        match answer.split_first() {
            Some((0, rest)) => {
                let (&done, token) = rest.split_first().ok_or(ErrorKind::InvalidData)?;
                Ok(Token {
                    bytes: token.to_vec(),
                    done: done != 0,
                })
            }
            _ => Err(ErrorKind::PermissionDenied.into()),
        }
    }
}

impl<F, S> Signer for Remote<F>
where
    F: Fn() -> io::Result<S> + Sync,
    S: Read + Write + Send + 'static,
{
    fn begin(&self, scheme: Scheme, proxy: &str) -> io::Result<Box<dyn Signing>> {
        let mut stream = (self.0)()?;
        put(&mut stream, &[&[scheme.number()], proxy.as_bytes()])?;
        Ok(Box::new(Asking(stream)))
    }
}

/// Answers one connection of a [`Remote`] with the tokens that `signer` makes, until it ends.
pub fn serve(stream: &mut (impl Read + Write), signer: &dyn Signer) -> io::Result<()> {
    let Some(first) = take(stream)? else {
        return Ok(());
    };
    let (scheme, proxy) = first.split_first().ok_or(ErrorKind::InvalidData)?;
    let scheme = Scheme::of(*scheme).ok_or(ErrorKind::InvalidData)?;
    let proxy = std::str::from_utf8(proxy).map_err(|_| ErrorKind::InvalidData)?;
    let mut signing = signer.begin(scheme, proxy);
    while let Some(said) = take(stream)? {
        let token = match &mut signing {
            Ok(signing) => signing.next(&said),
            Err(_) => Err(ErrorKind::PermissionDenied.into()),
        };
        match token {
            Ok(token) => put(stream, &[&[0, u8::from(token.done)], &token.bytes])?,
            Err(_) => {
                put(stream, &[&[1]])?;
                return Ok(());
            }
        }
    }
    Ok(())
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// A token as a header has it (base64).
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let word = three.iter().enumerate().fold(0u32, |word, (at, &byte)| {
            word | u32::from(byte) << (16 - 8 * at)
        });
        for at in 0..4 {
            if at <= three.len() {
                text.push(LETTERS[(word >> (18 - 6 * at) & 63) as usize].into());
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// What a header's token is (base64). `None` for what is none.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim().trim_end_matches('=');
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let mut word = 0u32;
    let mut bits = 0;
    for letter in text.bytes() {
        let value = LETTERS.iter().position(|&it| it == letter)? as u32;
        word = word << 6 | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((word >> bits) as u8);
        }
    }
    Some(bytes)
}
