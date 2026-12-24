//! The pixels of a cutout: the subject model's matte, refined and decontaminated the way Local
//! Image's Remove Background does it, then turned into the chosen output. Everything but Qwen Image
//! 2.1 itself runs on the CPU.

use std::borrow::Cow;
use std::path::Path;

use anyhow::Context;
use li_ai::JobControl;
use li_ai::ops::CutoutRun;
use li_matte::RgbImage;
use li_matte::cf_matting::{MattingParams, closed_form_matting_tiled, estimate_foreground, trimap_from_mask};
use photocraft_codecs::{ChannelLayout, Image};

use super::{Cutout, Output, Tier};

/// The subject's coverage, one byte per pixel, straight from the model, and how the model on ComfyUI,
/// the only one that uses `seed`, made it.
pub(super) fn matte(base: &Image, tier: Tier, models: &Path, seed: u64, control: &JobControl) -> anyhow::Result<(Vec<u8>, Option<CutoutRun>)> {
    let (width, height) = base.dimensions();
    let rgba = image::RgbaImage::from_raw(width, height, base.to_rgba8()).context("the image is too large for the subject model")?;
    Ok(match tier {
        Tier::Qwen => {
            let (matte, run) = li_ai::service().cutout(&rgba, seed, control)?;
            (matte.into_raw(), Some(run))
        }
        Tier::Fast | Tier::Better => (li_ai::ops::cpu_cutout(&rgba, tier == Tier::Better, models, control)?.into_raw(), None),
    })
}

/// Turns `matte` into `settings.output`, at the base's bit depth. A colour or blur background is
/// a whole-image patch that is transparent over the solid subject, so those pixels keep the base
/// exactly; transparent and mask outputs are new images.
pub fn cut_out(base: &Image, matte: Vec<u8>, settings: &Cutout, control: &JobControl) -> anyhow::Result<Image> {
    let (width, height) = base.dimensions();
    let (w, h) = (width as usize, height as usize);
    let channels = base.layout().channels();
    let samples = base.to_normalized();
    let guide = RgbImage { w, h, px: Cow::Owned(samples.chunks_exact(channels).map(|p| [p[0], p[1], p[2]]).collect()) };
    let matte = if settings.refine {
        control.report(0.9, "Refining edges");
        refine(&guide, &matte)
    } else {
        matte
    };
    control.check()?;
    let foreground = if settings.decontaminate && settings.output != Output::Mask {
        control.report(0.93, "Cleaning edge colours");
        Cow::Owned(decontaminate(&guide, &matte))
    } else {
        Cow::Borrowed(&*guide.px)
    };
    control.check()?;
    let coverage = |i: usize| f32::from(matte[i]) / 255.0;
    let (layout, values): (ChannelLayout, Vec<f32>) = match settings.output {
        Output::Transparent => {
            let base_alpha = |i: usize| if base.layout().has_alpha() { samples[i * channels + 3] } else { 1.0 };
            let values = (0..w * h)
                .flat_map(|i| {
                    let a = coverage(i) * base_alpha(i);
                    let [r, g, b] = foreground[i];
                    if a > 0.0 { [r, g, b, a] } else { [0.0; 4] }
                })
                .collect();
            (ChannelLayout::Rgba, values)
        }
        Output::Mask => (ChannelLayout::Rgb, (0..w * h).flat_map(|i| [coverage(i); 3]).collect()),
        Output::Colour | Output::Blur => {
            let blurred = (settings.output == Output::Blur && settings.blur > 0.0).then(|| {
                control.report(0.96, "Blurring background");
                blur(&guide, settings.blur)
            });
            control.check()?;
            let background = |i: usize| match (settings.output, &blurred) {
                (Output::Colour, _) => settings.colour,
                (_, Some(blurred)) => blurred[i],
                (_, None) => guide.px[i],
            };
            let values = (0..w * h)
                .flat_map(|i| {
                    let a = coverage(i);
                    if a >= 1.0 {
                        return [0.0; 4];
                    }
                    let (f, b) = (foreground[i], background(i));
                    [f[0] * a + b[0] * (1.0 - a), f[1] * a + b[1] * (1.0 - a), f[2] * a + b[2] * (1.0 - a), 1.0]
                })
                .collect();
            (ChannelLayout::Rgba, values)
        }
    };
    let image = Image::from_normalized(width, height, layout, base.sample_type(), &values)?;
    Ok(match settings.output {
        Output::Mask => image,
        _ => image.with_icc(base.icc.clone()).with_meta(base.meta.clone()),
    })
}

/// Local Image's edge refinement: closed-form matting in a band about 1/160 of the short side
/// wide, plus every pixel the model left undecided.
fn refine(guide: &RgbImage<'_>, matte: &[u8]) -> Vec<u8> {
    let (w, h) = (guide.w, guide.h);
    let matte: Vec<f32> = matte.iter().map(|&v| f32::from(v) / 255.0).collect();
    let band = ((w.min(h) as f32 / 160.0).round() as usize).clamp(3, 24);
    let mut trimap = trimap_from_mask(&matte, w, h, band);
    for (t, a) in trimap.iter_mut().zip(&matte) {
        if (0.1..0.9).contains(a) {
            *t = 0.5;
        }
    }
    let alpha = closed_form_matting_tiled(guide, &trimap, &MattingParams::default(), 384, 24);
    alpha.iter().map(|a| (a.clamp(0.0, 1.0) * 255.0).round() as u8).collect()
}

/// The subject's own colours along a soft edge, without the old background's spill. Solid
/// subject pixels keep their colour exactly.
fn decontaminate(guide: &RgbImage<'_>, matte: &[u8]) -> Vec<[f32; 3]> {
    let alpha: Vec<f32> = matte.iter().map(|&v| f32::from(v) / 255.0).collect();
    let estimated = estimate_foreground(guide, &alpha);
    guide.px.iter().zip(estimated.px.iter()).zip(matte).map(|((&kept, &clean), &a)| if a > 0 && a < 255 { clean } else { kept }).collect()
}

/// The photo under a Gaussian blur whose sigma is `sigma` pixels, as Local Image's Blur
/// background amount.
fn blur(guide: &RgbImage<'_>, sigma: f32) -> Vec<[f32; 3]> {
    let plane = |c: usize| li_matte::matting::gaussian_blur(&guide.px.iter().map(|p| p[c]).collect::<Vec<_>>(), guide.w, guide.h, sigma);
    let (r, g, b) = (plane(0), plane(1), plane(2));
    r.into_iter().zip(g).zip(b).map(|((r, g), b)| [r, g, b]).collect()
}
