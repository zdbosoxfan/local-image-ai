//! CPU flatten: straight-alpha "over" of each visible layer's picked patch, in normalized f32.

use li_raster::frame::quantize_u16;
use li_raster::quantize_u8;
use photocraft_codecs::{Image, SampleType};

use crate::Layer;

pub(crate) fn flatten(base: &Image, layers: &[Layer]) -> Image {
    let mut out = base.clone();
    for layer in layers.iter().filter(|l| l.visible && l.opacity > 0.0) {
        blend(&mut out, layer);
    }
    out
}

fn blend(out: &mut Image, layer: &Layer) {
    let patch = &layer.picked_candidate().patch;
    let stride = out.width() as usize;
    let channels = out.layout().channels();
    let has_alpha = out.layout().has_alpha();
    let sample = out.sample_type();
    let (x0, y0) = (layer.rect.x0 as usize, layer.rect.y0 as usize);
    for y in 0..layer.mask.height {
        for x in 0..layer.mask.width {
            let coverage = layer.mask.get(x, y);
            if coverage == 0 {
                continue;
            }
            let src = (y * layer.mask.width + x) * 4;
            let a = f32::from(coverage) / 255.0 * patch.sample_normalized(src + 3) * layer.opacity;
            if a <= 0.0 {
                continue;
            }
            let dst = ((y0 + y) * stride + x0 + x) * channels;
            let dst_a = if has_alpha { out.sample_normalized(dst + 3) } else { 1.0 };
            let below = dst_a * (1.0 - a);
            let out_a = a + below;
            for c in 0..3 {
                let v = (patch.sample_normalized(src + c) * a + out.sample_normalized(dst + c) * below) / out_a;
                write(out.data_mut(), sample, dst + c, v);
            }
            if has_alpha {
                write(out.data_mut(), sample, dst + 3, out_a);
            }
        }
    }
}

/// `Document::open` admits only 8- and 16-bit bases.
fn write(data: &mut [u8], sample: SampleType, index: usize, v: f32) {
    if sample == SampleType::U8 {
        data[index] = quantize_u8(v);
    } else {
        data[index * 2..index * 2 + 2].copy_from_slice(&quantize_u16(v).to_ne_bytes());
    }
}
