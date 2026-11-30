//! WIA scan frame geometry, without COM.

use craft_scan::{PlannedFrame, Region, ScanError, fit_region, pixels_for, rescale_extent};

/// A crop is in physical units. An existing frame is in pixels at the driver's old resolution.
pub(crate) fn planned_frame(
    (old_width, old_height): (u32, u32),
    (from_x, from_y): (u32, u32),
    (to_x, to_y): (u32, u32),
    region: Option<Region>,
    max: Option<(u32, u32)>,
) -> Result<PlannedFrame, ScanError> {
    if let Some(region) = region {
        let region = fit_region(region, max)?;
        let width = pixels_for(region.width, to_x);
        let height = pixels_for(region.height, to_y);
        if width == 0 || height == 0 {
            return Err(ScanError::Failed("the scan region has no size".into()));
        }
        return Ok(PlannedFrame { x: pixels_for(region.left, to_x), y: pixels_for(region.top, to_y), width, height, move_origin: true });
    }
    let mut frame = craft_scan::planned_frame(old_width, old_height, from_x, to_x, None, None)?;
    frame.height = rescale_extent(old_height, from_y, to_y);
    Ok(frame)
}

/// A crop whose requested settings agree with the driver's readback.
#[derive(Clone, Copy)]
pub(crate) struct VerifiedCrop {
    extent: (u32, u32),
    pub(crate) dpi: (u32, u32),
    wsd_clip: bool,
}

impl VerifiedCrop {
    pub(crate) fn from_readback(extent: (u32, u32), dpi: (u32, u32), read_extent: (u32, u32), read_dpi: (u32, u32), wsd_clip: bool) -> Option<Self> {
        let crop = Self { extent, dpi, wsd_clip };
        (read_dpi == dpi && crop.matches_extent(read_extent)).then_some(crop)
    }

    fn matches_extent(self, measured: (u32, u32)) -> bool {
        if measured == self.extent {
            return true;
        }
        let axis_matches = |wanted: u32, observed, dpi| {
            wanted.checked_sub(observed).is_some_and(|difference| observed > 0 && difference <= wsd_clip_limit(wanted, dpi))
        };
        self.wsd_clip && axis_matches(self.extent.0, measured.0, self.dpi.0) && axis_matches(self.extent.1, measured.1, self.dpi.1)
    }

    /// Some regional grayscale BMPs carry the display default of 3780 pels per metre
    /// on both axes. Correct those fields only when the raster also matches the verified
    /// crop. The correction precedes the shared page builder and keeps the CLI image in sync.
    pub(crate) fn correct_bmp_density(self, bytes: &mut [u8]) -> bool {
        const DEFAULT_PELS_PER_METRE: i32 = 3780;
        let Some(info) = craft_scan::bmp::parse(bytes) else { return false };
        if info.header_size < 40 || !self.matches_extent((info.width, info.height)) || self.dpi == (96, 96) {
            return false;
        }
        let Some(fields) = bytes.get_mut(38..46) else { return false };
        let default = DEFAULT_PELS_PER_METRE.to_le_bytes();
        if fields[..4] != default || fields[4..] != default {
            return false;
        }
        // 0.0254 metres per inch, rounded to the nearest pel per metre.
        let pels_per_metre = |dpi| i32::try_from((u64::from(dpi) * 10_000 + 127) / 254).ok();
        let (Some(x), Some(y)) = (pels_per_metre(self.dpi.0), pels_per_metre(self.dpi.1)) else { return false };
        fields[..4].copy_from_slice(&x.to_le_bytes());
        fields[4..].copy_from_slice(&y.to_le_bytes());
        true
    }
}

/// The Brother WSD driver can shave up to a quarter inch off a region at the bed edge.
/// A separate 3% cap keeps the tolerance narrow for small crops.
fn wsd_clip_limit(extent: u32, dpi: u32) -> u32 {
    (dpi / 4).min(extent.saturating_mul(3) / 100)
}

/// When rotation readback is unavailable, a near-square crop cannot rule out a quarter turn.
pub(crate) fn distinguish_wsd_axes((width, height): (u32, u32), (dpi_x, dpi_y): (u32, u32)) -> bool {
    width.abs_diff(height) > wsd_clip_limit(width, dpi_x).max(wsd_clip_limit(height, dpi_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_uses_each_requested_dpi_for_its_origin_and_extent() {
        let region = Region { left: 1_000, top: 2_000, width: 3_000, height: 4_000 };
        let frame = planned_frame((1_700, 4_400), (200, 400), (300, 150), Some(region), Some((10_000, 5_000))).unwrap();
        assert_eq!(frame, PlannedFrame { x: 300, y: 300, width: 900, height: 450, move_origin: true });
    }

    #[test]
    fn full_frame_scales_each_axis_from_its_own_old_dpi() {
        let frame = planned_frame((1_700, 4_400), (200, 400), (300, 150), None, None).unwrap();
        assert_eq!(frame, PlannedFrame { x: 0, y: 0, width: 2_550, height: 1_650, move_origin: false });
    }

    #[test]
    fn verified_crop_repairs_the_default_bmp_density_before_building_the_page() {
        let mut bytes = vec![0; 78]; // Two 24-bit pixels per row, three 8-byte rows.
        bytes[..2].copy_from_slice(b"BM");
        for (offset, value) in [(2, 78u32), (10, 54), (14, 40), (18, 2), (22, 3), (34, 24), (38, 3780), (42, 3780)] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[26] = 1;
        bytes[28] = 24;
        let settings = craft_scan::ScanSettings { dpi: 300, dpi_y: Some(150), ..Default::default() };
        let rule = craft_scan::bw::PageRule::for_settings(&settings);
        let (original, _) = craft_scan::bw::page_for(&bytes, rule);
        assert_eq!((original.dpi, original.dpi_y), (96, 96));
        assert!(!VerifiedCrop::from_readback((2, 4), (300, 150), (2, 4), (300, 150), false).unwrap().correct_bmp_density(&mut bytes));
        assert_eq!(bytes, original.bytes);

        let crop = VerifiedCrop::from_readback((2, 3), (300, 150), (2, 3), (300, 150), false).unwrap();
        assert!(crop.correct_bmp_density(&mut bytes));
        assert_eq!(bytes[..38], original.bytes[..38]);
        assert_eq!(bytes[46..], original.bytes[46..]);
        let (page, _) = craft_scan::bw::page_for(&bytes, rule);
        assert_eq!((page.dpi, page.dpi_y, page.length.length_mils), (300, 150, Some(20)));
        assert!(!crop.correct_bmp_density(&mut bytes), "an accurate tag is kept");
    }

    #[test]
    fn corrects_brother_wsd_a4_edge_clipping_but_keeps_a_true_96_dpi_raster() {
        let requested = (2480, 3507);
        let dpi = (300, 300);
        let crop = VerifiedCrop::from_readback(requested, dpi, (2432, 3472), dpi, true).unwrap();
        assert!(distinguish_wsd_axes(requested, dpi));
        assert!(!distinguish_wsd_axes((2480, 2484), dpi));
        assert!(VerifiedCrop::from_readback(requested, dpi, (2432, 3472), dpi, false).is_none());
        assert!(VerifiedCrop::from_readback(requested, dpi, requested, (96, 96), true).is_none());
        assert!(VerifiedCrop::from_readback(requested, dpi, (2480, 3425), dpi, true).is_none());
        assert!(VerifiedCrop::from_readback((450, 600), dpi, (435, 600), dpi, true).is_none());

        let bmp_header = |width: u32, height: u32| {
            let mut bytes = [0; 54];
            bytes[..2].copy_from_slice(b"BM");
            for (offset, value) in [(10, 54u32), (14, 40), (18, width), (22, height), (38, 3780), (42, 3780)] {
                bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            bytes[26] = 1;
            bytes[28] = 24;
            bytes
        };
        let mut clipped = bmp_header(2432, 3472);
        let unadjusted_readback = VerifiedCrop::from_readback(requested, dpi, requested, dpi, true).unwrap();
        assert!(unadjusted_readback.correct_bmp_density(&mut clipped));
        assert_eq!(craft_scan::bmp_size(&clipped), Some((2432, 3472)));
        assert_eq!(clipped[38..42], 11811i32.to_le_bytes());
        assert_eq!(clipped[42..46], 11811i32.to_le_bytes());

        let mut lower_dpi = bmp_header(794, 1122);
        assert!(!crop.correct_bmp_density(&mut lower_dpi));
        assert_eq!(lower_dpi, bmp_header(794, 1122));
        let mut rotated = bmp_header(3472, 2432);
        assert!(!crop.correct_bmp_density(&mut rotated));
    }
}
