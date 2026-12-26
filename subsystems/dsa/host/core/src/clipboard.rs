//! The clipboard the host and the guest share: text and images.
//!
//! Text copied on one side becomes the other side's clipboard text, and an image copied on one
//! side becomes the other side's clipboard image, as long as the user has not turned sharing
//! off. Images cross as PNG. Every host turns its own image formats into PNG with the rules
//! here ([`dib_to_png`] and [`png_to_dib`] for the device independent bitmaps of Windows), so
//! a host never keeps its own copy of them. Other formats stay where they were copied.
//!
//! On the control channel an image goes in pieces ([`image_pieces`], put back together by
//! [`ImageAssembler`]), so other messages pass between them and one large image does not hold
//! up input or window messages.

use dsa_protocol::control;

// What a clip is and the limits it keeps to cross are the shared core's, as every host's
// clipboard and every desktop's data offers make clips.
pub use dsx_hal::clipboard::*;

/// The longest piece of an image on the control channel, in bytes.
pub const IMAGE_PIECE_BYTES: usize = 256 * 1024;

/// The pieces an image goes in on the control channel, in order, each naming `clip_id` and the
/// whole length.
pub fn image_pieces(
    clip_id: u32,
    png: &[u8],
) -> impl Iterator<Item = control::ClipboardImage> + '_ {
    let size = png.len() as u64;
    png.chunks(IMAGE_PIECE_BYTES)
        .scan(0u64, move |offset, data| {
            let piece = control::ClipboardImage {
                clip_id,
                size,
                offset: *offset,
                data: data.to_vec(),
            };
            *offset += data.len() as u64;
            Some(piece)
        })
}

/// Puts the pieces of the images the other side sends back together.
#[derive(Debug, Default)]
pub struct ImageAssembler {
    /// The clip being put together, its whole length, and what came of it so far.
    current: Option<(u32, u64, Vec<u8>)>,
    /// A clip that was refused, whose later pieces are dropped without a word.
    refused: Option<u32>,
}

impl ImageAssembler {
    /// Takes one piece. `Ok(Some(png))` once a clip is whole, `Ok(None)` while it is not, and an
    /// error, once, when the clip is refused: longer than [`MAX_IMAGE_BYTES`], or with pieces
    /// that do not follow one another. A piece of another clip drops one that was not whole.
    pub fn take(&mut self, piece: control::ClipboardImage) -> Result<Option<Vec<u8>>, String> {
        if self.refused == Some(piece.clip_id) {
            return Ok(None);
        }
        if self.current.as_ref().map(|(id, _, _)| *id) != Some(piece.clip_id) {
            if piece.size > MAX_IMAGE_BYTES as u64 {
                return Err(self.refuse(
                    piece.clip_id,
                    format!(
                        "{} bytes of PNG, more than the {MAX_IMAGE_BYTES} that cross",
                        piece.size
                    ),
                ));
            }
            self.current = Some((piece.clip_id, piece.size, Vec::new()));
        }
        let Some((clip_id, size, have)) = self
            .current
            .as_ref()
            .map(|(clip_id, size, data)| (*clip_id, *size, data.len() as u64))
        else {
            return Ok(None);
        };
        if piece.size != size || piece.offset != have {
            return Err(self.refuse(
                clip_id,
                format!(
                    "a piece at {} of {} bytes came after {have} of {size}",
                    piece.offset, piece.size
                ),
            ));
        }
        if have + piece.data.len() as u64 > size {
            return Err(self.refuse(clip_id, format!("its pieces are longer than {size} bytes")));
        }
        let Some((_, _, data)) = self.current.as_mut() else {
            return Ok(None);
        };
        data.extend_from_slice(&piece.data);
        if data.len() as u64 == size {
            let (_, _, png) = self.current.take().unwrap_or_default();
            return Ok(Some(png));
        }
        Ok(None)
    }

    /// Forgets a clip that was not whole, as when the connection is new.
    pub fn reset(&mut self) {
        self.current = None;
        self.refused = None;
    }

    fn refuse(&mut self, clip_id: u32, why: String) -> String {
        self.current = None;
        self.refused = Some(clip_id);
        why
    }
}

/// How long [`sync`] waits for the service to answer.
const SYNC_ANSWER: std::time::Duration = std::time::Duration::from_secs(2);

/// Keeps the user's clipboard on a host and their Android's in step until `stop`, over the
/// service's local API, named `build` there. Every host runs it in the user's session.
///
/// `changes` carries each clip the user copies on the host. Each new connection to the service
/// first passes what the clipboard holds then, so the service has it for an Android that
/// starts later. A connection that breaks is made again; what is copied meanwhile is not lost,
/// since the next connection passes the clipboard's clip. A clip Android copied that the host
/// put on its clipboard is not sent back when the clipboard says it changed. A clip that may
/// not cross ([`Clip::check`]) is logged through `note` and left out. The service decides
/// whether anything crosses, from the user's clipboard setting.
///
/// A thread of the connection's own waits for Android's clips with no time limit; this
/// thread, which holds the clipboard, sleeps until a clip from either side rings it. A
/// connection that could not be made is tried again when `starts` says the service has begun
/// listening, so a service that is away wakes nothing.
pub fn sync(
    mut connector: Box<dyn dsa_transport::Connector>,
    build: &str,
    clipboard: &mut dyn HostClipboard,
    changes: crate::queue::Receiver<Clip>,
    stop: &dsa_transport::Stop,
    starts: &mut dyn crate::follower::ServiceStarts,
    note: &dyn Fn(&str),
) {
    let mut last_error = String::new();
    // What Android copied that the host put on the clipboard last.
    let mut from_android: Option<Clip> = None;
    let offer = |clip: &Clip| match clip.check("host") {
        Ok(()) => true,
        Err(why) => {
            note(&why);
            false
        }
    };
    let send =
        |sender: &mut crate::host_api::StreamSender, clip: &Clip| match sender.send_clip(clip) {
            Ok(()) => true,
            Err(crate::host_api::ClientError::Malformed(why)) => {
                note(&format!(
                    "clipboard: dropped an image copied on the host: {why}"
                ));
                true
            }
            Err(_) => false,
        };
    // A connection that just ended is tried again at once: the service may still be there.
    let mut try_now = true;
    while !stop.is_stopped() {
        if !try_now {
            starts.wait(stop);
            if stop.is_stopped() {
                return;
            }
        }
        starts.arm();
        let stream = crate::host_api::HostApiClient::connect(&mut *connector, build, SYNC_ANSWER)
            .and_then(|client| client.watch_clipboard())
            .and_then(|stream| {
                let closer = stream.closer()?;
                let sender = stream.sender()?;
                Ok((stream, closer, sender))
            });
        let (mut stream, closer, mut sender) = match stream {
            Ok(stream) => stream,
            Err(error) => {
                let error = error.to_string();
                if error != last_error {
                    note(&format!("the clipboard cannot reach Android: {error}"));
                    last_error = error;
                }
                // What was copied meanwhile is on the clipboard for the next connection.
                while changes.try_recv().is_ok() {}
                try_now = false;
                continue;
            }
        };
        last_error.clear();
        try_now = true;
        if let Some(clip) = clipboard
            .read()
            .filter(|clip| from_android.as_ref() != Some(clip))
        {
            if offer(&clip) && !send(&mut sender, &clip) {
                continue;
            }
        }
        let bell = crate::queue::Bell::new();
        changes.ring(&bell);
        let (copied, from_service) = crate::queue::channel::<Result<Clip, String>>();
        from_service.ring(&bell);
        let _closing = stop.close_on_stop(closer.clone());
        let _ringing = stop.close_on_stop(bell.closer());
        std::thread::scope(|scope| {
            let reading = std::thread::Builder::new()
                .name("dsa-clipboard-in".into())
                .spawn_scoped(scope, move || loop {
                    match stream.next_clip(crate::host_api::UNTIL_CLOSED) {
                        Ok(None) => {}
                        Ok(Some(clip)) => {
                            if copied.send(Ok(clip)).is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            let _ = copied.send(Err(error.to_string()));
                            return;
                        }
                    }
                });
            if let Err(why) = reading {
                note(&format!("could not start the clipboard's reader: {why}"));
                return;
            }
            let mut seen = 0;
            'connected: loop {
                for clip in from_service.try_iter() {
                    match clip {
                        Ok(clip) => {
                            if let Err(why) = clipboard.write(&clip) {
                                note(&format!(
                                    "could not put what Android copied on the clipboard: {why}"
                                ));
                            }
                            from_android = Some(clip);
                        }
                        Err(error) => {
                            if !stop.is_stopped() {
                                note(&format!(
                                    "the clipboard's connection to the service ended: {error}"
                                ));
                            }
                            break 'connected;
                        }
                    }
                }
                while let Ok(clip) = changes.try_recv() {
                    if from_android.as_ref() == Some(&clip) || !offer(&clip) {
                        continue;
                    }
                    if !send(&mut sender, &clip) {
                        break 'connected;
                    }
                }
                if !bell.wait(&mut seen) {
                    break;
                }
            }
            // The reader ends with the connection.
            closer.close();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr13_an_image_larger_than_the_cap_does_not_cross() {
        // One black pixel, as a bitmap of 24 bits.
        let mut dib = [0u8; 44];
        (dib[0], dib[4], dib[8], dib[12], dib[14]) = (40, 1, 1, 1, 24);
        let png = dib_to_png(&dib).unwrap();
        assert!(check_image(&png).is_ok());
        let mut long = png.clone();
        long.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(check_image(&long).is_err());
        assert!(check_image(b"GIF89a").is_err());
        let mut assembler = ImageAssembler::default();
        let piece = control::ClipboardImage {
            clip_id: 1,
            size: MAX_IMAGE_BYTES as u64 + 1,
            offset: 0,
            data: vec![0; 10],
        };
        assert!(assembler.take(piece.clone()).is_err());
        // The rest of a refused clip is dropped without another word.
        assert_eq!(assembler.take(piece), Ok(None));
    }

    #[test]
    fn fr13_pieces_put_back_together_are_the_image() {
        let png: Vec<u8> = (0..IMAGE_PIECE_BYTES * 2 + 7).map(|i| i as u8).collect();
        let pieces: Vec<_> = image_pieces(3, &png).collect();
        assert_eq!(pieces.len(), 3);
        let mut assembler = ImageAssembler::default();
        let mut whole = None;
        for piece in pieces {
            assert!(piece.data.len() <= IMAGE_PIECE_BYTES);
            whole = assembler.take(piece).unwrap();
        }
        assert_eq!(whole, Some(png));
    }

    #[test]
    fn fr13_a_new_clip_drops_one_that_was_not_whole() {
        let png = vec![7u8; IMAGE_PIECE_BYTES + 1];
        let mut first = image_pieces(1, &png);
        let mut assembler = ImageAssembler::default();
        assert_eq!(assembler.take(first.next().unwrap()), Ok(None));
        let other = vec![9u8; 5];
        let piece = image_pieces(2, &other).next().unwrap();
        assert_eq!(assembler.take(piece), Ok(Some(other)));
    }
}
