//! How much GPU memory one canvas's display textures may take.

/// Floor of the compositor's memory budget: enough for a viewport's pages of a dozen layers.
pub const MIN_GPU_BUDGET: u64 = 512 << 20;

/// The share of a discrete GPU's memory each of the compositor's memory budget and [`canvas_budget`] may plan
/// for: three eighths, so together they leave a quarter of the card to the window and other
/// applications.
pub fn vram_share(vram: u64) -> u64 {
    vram / 8 * 3
}

/// GPU bytes one document's display texture set (every tile and mip level) may take: a quarter
/// of physical memory (`ram`; 16 GB assumed when unknown) and at most [`vram_share`] of a discrete
/// GPU's own memory, at least [`MIN_GPU_BUDGET`]. The set covers the whole canvas at full
/// resolution, so its size follows the declared canvas, not the layer pixels.
pub fn canvas_budget(ram: Option<u64>, vram: Option<u64>) -> u64 {
    (ram.unwrap_or(16 << 30) / 4).min(vram.map_or(u64::MAX, vram_share)).max(MIN_GPU_BUDGET)
}

/// Price every tile and mip level without allocating or iterating over the canvas area.
pub fn canvas_texture_bytes(size: [u32; 2], tile: u32, bpp: u64) -> u64 {
    if tile == 0 {
        return u64::MAX;
    }
    let [w, h] = size;
    let axis = |side| [(tile, u64::from(side / tile)), (side % tile, 1)];
    let mut bytes = 0u64;
    for (w, nx) in axis(w) {
        for (h, ny) in axis(h) {
            if w == 0 || h == 0 {
                continue;
            }
            let (mut w, mut h) = (w, h);
            let mut pixels = 0u64;
            loop {
                pixels = pixels.saturating_add(u64::from(w) * u64::from(h));
                if w == 1 && h == 1 {
                    break;
                }
                w = (w / 2).max(1);
                h = (h / 2).max(1);
            }
            bytes = bytes.saturating_add(pixels.saturating_mul(nx).saturating_mul(ny).saturating_mul(bpp));
        }
    }
    bytes
}

/// Physical memory of this machine in bytes, if known. `PHOTOCRAFT_RAM_MB` overrides it (to
/// simulate a smaller machine).
pub fn physical_memory() -> Option<u64> {
    static RAM: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *RAM.get_or_init(|| {
        if let Some(mb) = std::env::var("PHOTOCRAFT_RAM_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
            return mb.checked_mul(1 << 20);
        }
        detect_physical_memory()
    })
}

#[cfg(target_os = "macos")]
fn detect_physical_memory() -> Option<u64> {
    let out = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
    String::from_utf8(out.stdout).ok()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn detect_physical_memory() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = info.lines().find_map(|l| l.strip_prefix("MemTotal:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
    kb.checked_mul(1024)
}

#[cfg(target_os = "freebsd")]
fn detect_physical_memory() -> Option<u64> {
    let out = std::process::Command::new("/sbin/sysctl").args(["-n", "hw.physmem"]).output().ok()?;
    String::from_utf8(out.stdout).ok()?.trim().parse().ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "freebsd")))]
fn detect_physical_memory() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_pricing_counts_partial_tiles_and_mips_without_overflow() {
        for size in [[1, 1], [5, 3], [17, 25], [128, 128]] {
            for tile in [1, 3, 16, 256] {
                let mut expected = 0;
                for y in (0..size[1]).step_by(tile as usize) {
                    for x in (0..size[0]).step_by(tile as usize) {
                        let (w, h) = (tile.min(size[0] - x), tile.min(size[1] - y));
                        for level in 0..crate::mip_count(w, h) {
                            expected += u64::from((w >> level).max(1)) * u64::from((h >> level).max(1)) * 8;
                        }
                    }
                }
                assert_eq!(canvas_texture_bytes(size, tile, 8), expected);
            }
        }
        assert_eq!(canvas_texture_bytes([u32::MAX; 2], 8192, 8), u64::MAX);
        assert!(canvas_texture_bytes([300_000; 2], 8192, 4) > canvas_budget(Some(1 << 40), None));
    }
}
