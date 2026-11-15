use super::*;

#[test]
fn small_mip_levels_are_redrawn_whole() {
    // A 3 × 3 dab at (800, 500) of a 1791 × 1083 tile, at mip 1 (895 × 541): halved and padded.
    assert_eq!(mip_damage([800, 500, 803, 503], 895, 541), [399, 249, 403, 253]);
    // At most 128 px on either side: the whole level, wherever the damage is.
    assert_eq!(mip_damage([100, 60, 102, 63], 111, 67), [0, 0, 111, 67]);
    assert_eq!(mip_damage([0, 0, 1, 1], 128, 2), [0, 0, 128, 2]);
    assert_eq!(mip_damage([0, 0, 1, 1], 129, 2), [0, 0, 2, 2]);
}

#[test]
fn filter_modes() {
    assert_eq!(filter_mode(0.25), (0.0, 2.0));
    assert_eq!(filter_mode(1.0).0, 2.0);
    assert_eq!(filter_mode(1.5).0, 1.0);
    assert_eq!(filter_mode(3.3).0, 2.0);
}

#[test]
fn mips_and_premultiply() {
    assert_eq!(mip_count(1, 1), 1);
    assert_eq!(mip_count(4096, 100), 13);
    assert_eq!(mip_count(5, 3), 3);
    assert_eq!(premultiply_rgba8(&[[1.0, 0.5, 0.0, 0.5]]), vec![128, 64, 0, 128]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn half_floats() {
    // Every finite half survives the round trip; ties round to even; overflow saturates.
    for h in 0..=u16::MAX {
        if h & 0x7c00 != 0x7c00 && h != 0x8000 {
            assert_eq!(f32_to_f16(half::f16::from_bits(h).to_f32()), h, "{h:#06x}");
        }
    }
    assert_eq!(f32_to_f16(1.0), 0x3c00);
    assert_eq!(f32_to_f16(1.0 + 2f32.powi(-11)), 0x3c00);
    assert_eq!(f32_to_f16(1.0 + 3.0 * 2f32.powi(-11)), 0x3c02);
    assert_eq!(f32_to_f16(2f32.powi(-24)), 1);
    assert_eq!(f32_to_f16(2f32.powi(-26)), 0);
    assert_eq!(f32_to_f16(65504.0), 0x7bff);
    assert_eq!(f32_to_f16(1e9), 0x7bff);
    assert_eq!(f32_to_f16(f32::INFINITY), 0x7bff);
    assert_eq!(f32_to_f16(f32::NAN), 0);
    assert_eq!(f32_to_f16(-2.0), 0xc000);
    assert_eq!(premultiply_rgba16f(&[[2.0, -1.0, f32::NAN, 0.5]]), [0x00, 0x3c, 0, 0, 0, 0, 0x00, 0x38]);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn shaders_validate() {
    use wgpu::naga;
    for (name, src) in [("canvas", CANVAS_WGSL), ("mip", MIP_WGSL)] {
        let src = if name == "mip" { src.to_string() } else { li_gpu::wgsl::source(src) };
        let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&src)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
    }
}
