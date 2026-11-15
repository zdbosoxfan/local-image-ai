//! The pixel work of a removal, on the job's thread: read a window around the frozen selection
//! from the flattened image, repair it, and return the selection's rectangle as a result patch.
//! Only selected pixels change; the document applies the selection's coverage to the patch.

use anyhow::Context;
use image::GrayImage;
use li_ai::{JobControl, RemoveEngine};
use li_ai_doc::Job;
use li_raster::{Region, RgbFrame};
use photocraft_algo::content_aware::{FillOptions, fill_with};
use photocraft_codecs::{ChannelLayout, Image};

/// How a selection is repaired.
pub enum Repair {
    /// Content-aware fill on the CPU: no AI, no ComfyUI.
    QuickHeal,
    /// Through the ComfyUI server Local Image is set up with, or LaMa on the CPU.
    Ai(RemoveEngine),
}

/// Repairs `job`'s selection in `image` (the flattened document) and returns the patch for it.
pub fn run(repair: &Repair, image: &Image, job: &Job, seed: u64, ctl: &JobControl) -> anyhow::Result<Image> {
    let rect = job.rect();
    let window = match repair {
        // Local Image's Content-Aware Fill samples this margin around the hole.
        Repair::QuickHeal => inflate(rect, (extent(rect) * 3 / 4).max(32), image),
        // As Local Image's AI Remove: generous context, which li-ai crops further itself.
        Repair::Ai(_) => inflate(rect, (extent(rect) * 2).max(640), image),
    };
    let pixels = read(image, window);
    let (w, h) = (pixels.width, pixels.height);
    let (ox, oy) = ((rect.x0 - window.x0) as usize, (rect.y0 - window.y0) as usize);
    let mask = job.mask();
    let coverage = |x: usize, y: usize| {
        let inside = (ox..ox + mask.width).contains(&x) && (oy..oy + mask.height).contains(&y);
        if inside { mask.get(x - ox, y - oy) } else { 0 }
    };
    let repaired = match repair {
        Repair::QuickHeal => {
            let hole: Vec<bool> = (0..w * h).map(|i| coverage(i % w, i / w) > 0).collect();
            let source = vec![true; w * h];
            let opts = FillOptions { seed, ..FillOptions::default() };
            let filled = ctl.stage(0.0, 1.0, "Quick Heal", |interrupt| fill_with(w, h, 3, pixels.data.as_flattened(), &hole, &source, &opts, interrupt))?;
            RgbFrame::from_vec(w, h, filled.as_chunks::<3>().0.to_vec()).context("the fill returned the wrong size")?
        }
        Repair::Ai(engine) => {
            let gray = GrayImage::from_fn(w as u32, h as u32, |x, y| image::Luma([coverage(x as usize, y as usize)]));
            li_ai::service().remove_patch_frame(&pixels, &gray, engine, seed, ctl)?
        }
    };
    let selected = repaired.crop(ox, oy, mask.width, mask.height);
    let rgba: Vec<f32> = selected.data.iter().flat_map(|&[r, g, b]| [r, g, b, 1.0]).collect();
    Ok(Image::from_normalized(rect.width(), rect.height(), ChannelLayout::Rgba, image.sample_type(), &rgba)?)
}

fn extent(rect: Region) -> i32 {
    rect.width().max(rect.height()) as i32
}

/// `rect` grown by `pad` on every side, kept inside the image.
fn inflate(rect: Region, pad: i32, image: &Image) -> Region {
    let (width, height) = image.dimensions();
    // li-ai-doc only opens images whose sides fit in an i32.
    let (width, height) = (width as i32, height as i32);
    Region::new((rect.x0 - pad).max(0), (rect.y0 - pad).max(0), (rect.x1 + pad).min(width), (rect.y1 + pad).min(height))
}

/// The window's normalized RGB; an alpha channel is left out.
fn read(image: &Image, window: Region) -> RgbFrame {
    let (stride, channels) = (image.width() as usize, image.layout().channels());
    let (x0, y0) = (window.x0 as usize, window.y0 as usize);
    RgbFrame::from_fn(window.width() as usize, window.height() as usize, |x, y| {
        let at = ((y0 + y) * stride + x0 + x) * channels;
        [0, 1, 2].map(|c| image.sample_normalized(at + c))
    })
}
