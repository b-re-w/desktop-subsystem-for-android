//! An H.264 or HEVC stream's NAL units, for a host decoder that takes each picture as NAL units
//! with a length in front of each and the parameter sets apart.
//!
//! The guest's codec HAL sends a stream as the guest's codec interface takes it: Annex B, each
//! NAL unit after a start code, with the parameter sets in a codec configuration packet or in
//! line before a key frame. Such a decoder takes a format made from the parameter sets and each
//! picture's NAL units with a 4-byte length in front of each, so the stream is split here
//! ([`nal_units`]), the parameter sets are kept ([`ParameterSets`]) and the rest is rewritten
//! ([`length_prefixed`]).
//!
//! Nothing here names a host operating system API.

use crate::video::Codec;

/// One NAL unit's role, as far as the decoder needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NalKind {
    /// HEVC's video parameter set.
    Vps,
    Sps,
    Pps,
    /// An access unit delimiter, which a decoder fed whole pictures does not need.
    Delimiter,
    /// Anything else: slices, SEI, the end of a sequence.
    Other,
}

/// The kind of the NAL unit `nal` in `codec`'s syntax.
pub fn nal_kind(codec: Codec, nal: &[u8]) -> NalKind {
    let Some(&header) = nal.first() else {
        return NalKind::Other;
    };
    match codec {
        Codec::H264 => match header & 0x1f {
            7 => NalKind::Sps,
            8 => NalKind::Pps,
            9 => NalKind::Delimiter,
            _ => NalKind::Other,
        },
        Codec::Hevc => match (header >> 1) & 0x3f {
            32 => NalKind::Vps,
            33 => NalKind::Sps,
            34 => NalKind::Pps,
            35 => NalKind::Delimiter,
            _ => NalKind::Other,
        },
        Codec::Vp9 | Codec::Av1 => NalKind::Other,
    }
}

/// Where the start code at `at` ends, if one starts there (`00 00 01` or `00 00 00 01`).
fn start_code_end(data: &[u8], at: usize) -> Option<usize> {
    match data.get(at..) {
        Some([0, 0, 1, ..]) => Some(at + 3),
        Some([0, 0, 0, 1, ..]) => Some(at + 4),
        _ => None,
    }
}

/// The NAL units of `data`. Annex B (start codes) is what the guest sends; a packet without a
/// start code in front is read as NAL units with a 4-byte big-endian length each when that
/// fits it exactly, and as one NAL unit otherwise. Empty units are left out.
pub fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    if start_code_end(data, 0).is_none() {
        if let Some(units) = length_prefixed_units(data) {
            return units;
        }
        return if data.is_empty() {
            Vec::new()
        } else {
            vec![data]
        };
    }
    let mut units = Vec::new();
    let mut start = None;
    let mut at = 0;
    while at < data.len() {
        if let Some(end) = start_code_end(data, at) {
            if let Some(from) = start {
                units.push(&data[from..at]);
            }
            start = Some(end);
            at = end;
        } else {
            at += 1;
        }
    }
    if let Some(from) = start {
        units.push(&data[from..]);
    }
    units
        .into_iter()
        // The zero bytes before a 4-byte start code belong to neither unit.
        .map(|unit| {
            let mut end = unit.len();
            while end > 0 && unit[end - 1] == 0 {
                end -= 1;
            }
            &unit[..end]
        })
        .filter(|unit| !unit.is_empty())
        .collect()
}

fn length_prefixed_units(data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut units = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let (len, after) = rest.split_first_chunk::<4>()?;
        let len = u32::from_be_bytes(*len) as usize;
        if len == 0 || len > after.len() {
            return None;
        }
        units.push(&after[..len]);
        rest = &after[len..];
    }
    (!units.is_empty()).then_some(units)
}

/// The NAL units that make a picture, each with a 4-byte big-endian length in front, as
/// a decoder that takes length-prefixed samples reads one. Parameter sets and delimiters are left out: the parameter
/// sets are in the format description.
pub fn length_prefixed(codec: Codec, units: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        if nal_kind(codec, unit) != NalKind::Other {
            continue;
        }
        out.extend_from_slice(&(unit.len() as u32).to_be_bytes());
        out.extend_from_slice(unit);
    }
    out
}

/// The parameter sets of a stream, the latest of each kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParameterSets {
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
}

impl ParameterSets {
    /// Takes the parameter sets among `units`. True when any of them changed.
    pub fn take(&mut self, codec: Codec, units: &[&[u8]]) -> bool {
        let mut changed = false;
        for unit in units {
            let slot = match nal_kind(codec, unit) {
                NalKind::Vps => &mut self.vps,
                NalKind::Sps => &mut self.sps,
                NalKind::Pps => &mut self.pps,
                _ => continue,
            };
            if slot.as_deref() != Some(*unit) {
                *slot = Some(unit.to_vec());
                changed = true;
            }
        }
        changed
    }

    /// The sets a format description is made from, in the order decoders take them:
    /// SPS and PPS for H.264, VPS, SPS and PPS for HEVC. `None` until all are known.
    pub fn for_format(&self, codec: Codec) -> Option<Vec<&[u8]>> {
        let (sps, pps) = (self.sps.as_deref()?, self.pps.as_deref()?);
        match codec {
            Codec::H264 => Some(vec![sps, pps]),
            Codec::Hevc => Some(vec![self.vps.as_deref()?, sps, pps]),
            Codec::Vp9 | Codec::Av1 => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H264_SPS: &[u8] = &[0x67, 0x42, 0x00, 0x1e, 0x95];
    const H264_PPS: &[u8] = &[0x68, 0xce, 0x38, 0x80];
    const H264_IDR: &[u8] = &[0x65, 0x88, 0x84, 0x00, 0x33];

    fn annex_b(units: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, unit) in units.iter().enumerate() {
            // Both start code lengths, as encoders mix them.
            if i % 2 == 0 {
                out.extend_from_slice(&[0, 0, 0, 1]);
            } else {
                out.extend_from_slice(&[0, 0, 1]);
            }
            out.extend_from_slice(unit);
        }
        out
    }

    #[test]
    fn pr4_a_streams_nal_units_are_found_between_start_codes() {
        let data = annex_b(&[H264_SPS, H264_PPS, H264_IDR]);
        assert_eq!(nal_units(&data), vec![H264_SPS, H264_PPS, H264_IDR]);
        assert!(nal_units(&[]).is_empty());
        assert!(nal_units(&[0, 0, 0, 1]).is_empty());
    }

    #[test]
    fn pr4_a_length_prefixed_packet_is_read_as_it_is() {
        let mut data = Vec::new();
        for unit in [H264_SPS, H264_IDR] {
            data.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            data.extend_from_slice(unit);
        }
        assert_eq!(nal_units(&data), vec![H264_SPS, H264_IDR]);
        // Neither start codes nor lengths that fit: one unit.
        assert_eq!(nal_units(&[0x65, 1, 2]), vec![&[0x65u8, 1, 2][..]]);
    }

    #[test]
    fn pr4_a_picture_reaches_videotoolbox_with_lengths_and_without_its_parameter_sets() {
        let units = [&[0x09u8, 0xf0][..], H264_SPS, H264_PPS, H264_IDR];
        let data = length_prefixed(Codec::H264, &units);
        let mut expected = (H264_IDR.len() as u32).to_be_bytes().to_vec();
        expected.extend_from_slice(H264_IDR);
        assert_eq!(data, expected);
    }

    #[test]
    fn pr4_the_parameter_sets_make_a_format_once_all_have_come() {
        let mut sets = ParameterSets::default();
        assert!(sets.take(Codec::H264, &[H264_SPS]));
        assert!(sets.for_format(Codec::H264).is_none());
        assert!(sets.take(Codec::H264, &[H264_PPS, H264_IDR]));
        assert_eq!(sets.for_format(Codec::H264), Some(vec![H264_SPS, H264_PPS]));
        // The same sets again change nothing; a new one does.
        assert!(!sets.take(Codec::H264, &[H264_SPS, H264_PPS]));
        assert!(sets.take(Codec::H264, &[&[0x68, 0xce, 0x3c, 0x80]]));
    }

    #[test]
    fn pr4_hevc_needs_its_video_parameter_set_too() {
        let vps: &[u8] = &[0x40, 0x01, 0x0c];
        let sps: &[u8] = &[0x42, 0x01, 0x01];
        let pps: &[u8] = &[0x44, 0x01, 0xc1];
        let idr: &[u8] = &[0x26, 0x01, 0xaf];
        assert_eq!(nal_kind(Codec::Hevc, vps), NalKind::Vps);
        assert_eq!(nal_kind(Codec::Hevc, idr), NalKind::Other);
        let mut sets = ParameterSets::default();
        sets.take(Codec::Hevc, &[sps, pps]);
        assert!(sets.for_format(Codec::Hevc).is_none());
        sets.take(Codec::Hevc, &[vps]);
        assert_eq!(sets.for_format(Codec::Hevc), Some(vec![vps, sps, pps]));
    }
}
