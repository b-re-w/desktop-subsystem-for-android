//! The devices' large data through the generated codec without a copy: encoded as parts that
//! leave it where the sender has it, and decoded as slices of the frame it came in.

use dsx_protocol::control::envelope::Body;
use dsx_protocol::control::{AudioPcm, CameraFrame, Envelope};
use dsx_protocol::{decode, decode_bytes, encode, encode_parts, with_borrowed};
use prost::bytes::Bytes;

fn sound(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7) as u8).collect()
}

#[test]
fn d5_a_frame_as_parts_is_the_frame_with_its_data_left_where_it_was() {
    let data = Bytes::from(sound(4000));
    let envelope = Envelope {
        body: Some(Body::AudioPcm(AudioPcm {
            position: 96_000,
            data: data.clone(),
        })),
    };
    let parts = encode_parts(&envelope);
    assert_eq!(parts.slices().concat(), encode(&envelope));
    assert_eq!(parts.len(), encode(&envelope).len());
    // The sound is a part of its own, and is the sender's bytes, not a copy of them.
    assert!(parts
        .slices()
        .iter()
        .any(|part| part.as_ptr() == data.as_ptr() && part.len() == data.len()));
}

#[test]
fn d5_small_data_is_written_with_the_rest_of_the_frame() {
    let envelope = Envelope {
        body: Some(Body::AudioPcm(AudioPcm {
            position: 1,
            data: Bytes::from(sound(16)),
        })),
    };
    let parts = encode_parts(&envelope);
    assert_eq!(parts.slices().len(), 1);
    assert_eq!(parts.slices().concat(), encode(&envelope));
}

#[test]
fn d5_a_frame_decoded_as_shared_bytes_hands_its_data_on_without_a_copy() {
    let envelope = Envelope {
        body: Some(Body::CameraFrame(CameraFrame {
            sequence: 3,
            width: 64,
            height: 32,
            stride: 64,
            nv12: Bytes::from(sound(64 * 48)),
            ..CameraFrame::default()
        })),
    };
    let frame = Bytes::from(encode(&envelope));
    let span = frame.as_ptr() as usize..frame.as_ptr() as usize + frame.len();
    let decoded = decode_bytes(frame.clone()).unwrap();
    assert_eq!(decoded, envelope);
    let Some(Body::CameraFrame(picture)) = decoded.body else {
        panic!("not a picture");
    };
    assert!(span.contains(&(picture.nv12.as_ptr() as usize)));
    assert_eq!(decode(&frame).unwrap(), envelope);
}

#[test]
fn d5_data_lent_for_a_send_goes_out_as_it_is() {
    let recorded = sound(1920);
    let sent = with_borrowed(&recorded, |data| {
        let parts = encode_parts(&Envelope {
            body: Some(Body::AudioPcm(AudioPcm { position: 0, data })),
        });
        assert!(parts
            .slices()
            .iter()
            .any(|part| part.as_ptr() == recorded.as_ptr()));
        parts.slices().concat()
    });
    let expected = Envelope {
        body: Some(Body::AudioPcm(AudioPcm {
            position: 0,
            data: Bytes::from(recorded.clone()),
        })),
    };
    assert_eq!(sent, encode(&expected));
}
