//! The metadata the codecs do not carry by themselves: IPTC-IIM, and the AI disclosure.
//!
//! IPTC travels in [`Metadata::photoshop_resources`] as Photoshop's resource 0x0404, the form
//! Photoshop itself writes: the TIFF encoder writes those resources (tag 34377) and
//! [`jpeg_with_resources`] puts them back in a JPEG's APP13 segment.

use anyhow::Context;
use lightcraft_meta::MergeRules;
use lightcraft_tiff::{Tiff, Value, tags};
use photocraft_codecs::{Format, Metadata};

use crate::app::OpenDoc;

const PHOTOSHOP: &[u8] = b"Photoshop 3.0\0";
/// Photoshop resource holding an IPTC-IIM stream.
const IPTC_RESOURCE: u16 = 0x0404;
const SOURCE_TYPE: &str = "Iptc4xmpExt:DigitalSourceType";
const GENERATED: &str = "http://cv.iptc.org/newscodes/digitalsourcetype/trainedAlgorithmicMedia";
const COMPOSITE: &str = "http://cv.iptc.org/newscodes/digitalsourcetype/compositeWithTrainedAlgorithmicMedia";

/// Moves the file's IPTC-IIM into `meta.photoshop_resources`, where saving finds it.
pub(super) fn keep_iptc(format: Format, file: &[u8], meta: &mut Metadata) {
    match format {
        Format::Jpeg => meta.photoshop_resources = jpeg_resources(file),
        Format::Tiff => {
            let resources = meta.photoshop_resources.get_or_insert_default();
            if let Some(iim) = tiff_iptc(file).filter(|_| !has_resource(resources, IPTC_RESOURCE)) {
                push_resource(resources, IPTC_RESOURCE, &iim);
            }
            if resources.is_empty() {
                meta.photoshop_resources = None;
            }
        }
        _ => {}
    }
}

/// The APP13 Photoshop resources of a JPEG, joined across segments.
fn jpeg_resources(file: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for (marker, payload) in jpeg_segments(file) {
        if marker == 0xed
            && let Some(resources) = payload.strip_prefix(PHOTOSHOP)
        {
            out.extend_from_slice(resources);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The segments before the image data, as (marker, payload).
fn jpeg_segments(file: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut at = 2;
    std::iter::from_fn(move || {
        let header = file.get(at..at + 4).filter(|h| h[0] == 0xff && h[1] != 0xda)?;
        let end = at + 2 + usize::from(u16::from_be_bytes([header[2], header[3]]));
        let payload = file.get(at + 4..end)?;
        at = end;
        Some((header[1], payload))
    })
}

fn tiff_iptc(file: &[u8]) -> Option<Vec<u8>> {
    let tiff = Tiff::parse(file).ok()?;
    // Photoshop stores IPTC-NAA as LONG, so other types are taken as their bytes in the file.
    Some(match tiff.ifds.first()?.value(tags::IPTC_NAA)? {
        Value::Byte(bytes) | Value::Undefined(bytes) => bytes.clone(),
        other => lightcraft_tiff::writer::encode(tiff.order, other),
    })
}

/// Whether a Photoshop resource stream (`8BIM` records) has resource `wanted`.
fn has_resource(mut resources: &[u8], wanted: u16) -> bool {
    while let Some(header) = resources.get(..7).filter(|h| h.starts_with(b"8BIM")) {
        // The Pascal-string name is padded to an even length, and so is the data.
        let size_at = 6 + (1 + usize::from(header[6])).next_multiple_of(2);
        let Some(size) = resources.get(size_at..size_at + 4) else { return false };
        let size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize;
        let data_end = size_at + 4 + size;
        if data_end > resources.len() {
            return false;
        }
        if u16::from_be_bytes([header[4], header[5]]) == wanted {
            return true;
        }
        resources = resources.get(data_end + size % 2..).unwrap_or_default();
    }
    false
}

fn push_resource(resources: &mut Vec<u8>, id: u16, data: &[u8]) {
    resources.extend_from_slice(b"8BIM");
    resources.extend_from_slice(&id.to_be_bytes());
    resources.extend_from_slice(&[0, 0]);
    resources.extend_from_slice(&(data.len() as u32).to_be_bytes());
    resources.extend_from_slice(data);
    if data.len() % 2 == 1 {
        resources.push(0);
    }
}

/// `jpeg` with `resources` in APP13 segments after its other APPn segments.
pub(super) fn jpeg_with_resources(jpeg: &[u8], resources: &[u8]) -> anyhow::Result<Vec<u8>> {
    let app_end = jpeg_segments(jpeg).take_while(|(marker, _)| (0xe0..=0xef).contains(marker)).fold(2, |at, (_, payload)| at + 4 + payload.len());
    let mut out = Vec::with_capacity(jpeg.len() + resources.len() + 64);
    out.extend_from_slice(jpeg.get(..app_end).context("the encoded JPEG is truncated")?);
    for chunk in resources.chunks(usize::from(u16::MAX) - 2 - PHOTOSHOP.len()) {
        out.extend_from_slice(&[0xff, 0xed]);
        out.extend_from_slice(&((2 + PHOTOSHOP.len() + chunk.len()) as u16).to_be_bytes());
        out.extend_from_slice(PHOTOSHOP);
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&jpeg[app_end..]);
    Ok(out)
}

/// The IPTC DigitalSourceType of `open` as saved, or `None` when no AI touched it: a document
/// with no original was made by a job, and one with a visible AI layer is a composite.
pub(super) fn ai_source(open: &OpenDoc) -> Option<&'static str> {
    if open.path.is_none() {
        return Some(GENERATED);
    }
    let ai_layer = open.doc.layers().iter().any(|l| l.visible && l.opacity > 0.0 && l.kind != li_ai_doc::JobKind::QuickHeal);
    ai_layer.then_some(COMPOSITE)
}

/// `xmp` (or a new packet) stating `source` as its DigitalSourceType, everything else unchanged.
pub(super) fn disclose(xmp: Option<&str>, source: &str) -> anyhow::Result<String> {
    let fresh = format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF \
         xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n  <rdf:Description rdf:about=\"\" \
         xmlns:Iptc4xmpExt=\"http://iptc.org/std/Iptc4xmpExt/2008-02-29/\">\n   \
         <{SOURCE_TYPE}>{source}</{SOURCE_TYPE}>\n  </rdf:Description>\n </rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
    );
    let Some(existing) = xmp.filter(|x| !x.trim().is_empty()) else { return Ok(fresh) };
    lightcraft_meta::merge_xmp(existing, &fresh, MergeRules { owned: &[SOURCE_TYPE], owned_if_present: &[] })
        .context("the file's XMP metadata is damaged, so the AI disclosure could not be added; save without it")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_stream_is_searched_past_odd_names_and_sizes() {
        let mut resources = b"8BIM\x04\x0a\x03abc\0\0\0\x01\x07\0".to_vec();
        assert!(!has_resource(&resources, IPTC_RESOURCE));
        push_resource(&mut resources, IPTC_RESOURCE, b"iim");
        assert!(has_resource(&resources, IPTC_RESOURCE));
        assert!(!has_resource(&resources[..resources.len() - 6], IPTC_RESOURCE), "a truncated record is not found");
    }
}
