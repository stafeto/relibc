//! Checked AArch64 layout for the allocation-free native TCB builder.

/// Immutable executable TLS image, published before the layer attaches main.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Descriptor {
    pub version: usize,
    pub image: *const u8,
    pub image_len: usize,
    pub tls_len: usize,
    pub tls_align: usize,
    pub tcb_len: usize,
    pub tcb_align: usize,
    /// The second template (libc.so's, of a dynamically linked program with a
    /// `PT_TLS`): its image, the bytes of it, the bytes of the block (0 for
    /// none) and the block's offset from the thread pointer.
    pub second_image: *const u8,
    pub second_image_len: usize,
    pub second_len: usize,
    pub second_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) tp: usize,
    pub(super) tls: usize,
    pub(super) tls_len: usize,
    pub(super) tcb: usize,
    pub(super) master: usize,
    pub(super) dtv: usize,
    pub(super) end: usize,
}

fn align(value: usize, alignment: usize) -> Option<usize> {
    if !alignment.is_power_of_two() {
        return None;
    }
    value
        .checked_add(alignment - 1)
        .map(|v| v & !(alignment - 1))
}

/// Where the two static templates of a dynamically linked program lie from the
/// thread pointer, and where the second ends (AArch64, variant 1): the first at
/// `max(16, first_align)`, as lld resolves the program's local-exec accesses,
/// and the second at the next multiple of its own alignment. The loader's
/// relocations use the same rule (stafeto's `dynlink`). None for an alignment
/// that is no power of two, or a sum that wraps.
pub(crate) fn module_offsets(
    first_len: usize,
    first_align: usize,
    second_len: usize,
    second_align: usize,
) -> Option<(usize, usize, usize)> {
    let first = align(16, first_align.max(1))?;
    let second = align(first.checked_add(first_len)?, second_align.max(1))?;
    Some((first, second, second.checked_add(second_len)?))
}

pub(super) fn checked(d: &Descriptor, length: usize) -> Option<Layout> {
    if d.version != 1 || d.image_len > d.tls_len || (d.image_len != 0 && d.image.is_null()) {
        return None;
    }
    // AArch64 TLS starts at TP + max(16, alignment), as lld writes it; the
    // alignment padding belongs to the same page.
    if !d.tls_align.is_power_of_two() {
        return None;
    }
    let gap = d.tls_align.max(16);
    let tls = align(gap, gap)?;
    let mut blocks = tls.checked_add(d.tls_len)?;
    if d.second_len != 0 {
        if d.second_image_len > d.second_len
            || (d.second_image_len != 0 && d.second_image.is_null())
            || d.second_offset < blocks
        {
            return None;
        }
        blocks = d.second_offset.checked_add(d.second_len)?;
    }
    let tcb = align(blocks, d.tcb_align)?;
    let master = align(tcb.checked_add(d.tcb_len)?, 8)?;
    // Two masters and two DTV entries with two templates.
    let count = if d.second_len != 0 { 2 } else { 1 };
    let dtv = align(master.checked_add(32 * count)?, 8)?;
    let end = dtv.checked_add(8 * count)?;
    (end <= length).then_some(Layout {
        tp: tls - gap,
        tls,
        tls_len: tcb - tls,
        tcb,
        master,
        dtv,
        end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn descriptor() -> Descriptor {
        Descriptor {
            version: 1,
            image: 1usize as *const u8,
            image_len: 32,
            tls_len: 84,
            tls_align: 8,
            tcb_len: 384,
            tcb_align: 16,
            second_image: core::ptr::null(),
            second_image_len: 0,
            second_len: 0,
            second_offset: 0,
        }
    }
    #[test]
    fn the_second_template_follows_the_first() {
        // (first length and alignment, second length and alignment, offsets and end)
        for (first_len, first_align, second_len, second_align, want) in [
            (0, 1, 8, 8, (16, 16, 24)),
            (84, 8, 40, 16, (16, 112, 152)),
            (4, 64, 40, 8, (64, 72, 112)),
            (4, 8, 40, 64, (16, 64, 104)),
            (4096, 4096, 8, 8, (4096, 8192, 8200)),
        ] {
            assert_eq!(
                module_offsets(first_len, first_align, second_len, second_align),
                Some(want)
            );
        }
        assert_eq!(module_offsets(usize::MAX - 8, 8, 8, 8), None);
        assert_eq!(module_offsets(8, 8, usize::MAX, 8), None);
        assert_eq!(module_offsets(8, 3, 8, 8), None);
        assert_eq!(module_offsets(8, 8, 8, 24), None);
    }
    #[test]
    fn a_native_page_holds_both_templates() {
        let mut d = descriptor();
        d.second_image = 1usize as *const u8;
        d.second_image_len = 8;
        d.second_len = 40;
        d.second_offset = 112;
        let l = checked(&d, 4096).unwrap();
        assert_eq!((l.tp, l.tls, l.tcb), (0, 16, 160));
        assert!(l.dtv >= l.master + 64 && l.end >= l.dtv + 16);
        // The second block overlaps the first, or its image is larger.
        d.second_offset = 96;
        assert!(checked(&d, 4096).is_none());
        d.second_offset = 112;
        d.second_image_len = 41;
        assert!(checked(&d, 4096).is_none());
        d.second_image_len = 8;
        d.second_len = 4096;
        assert!(checked(&d, 4096).is_none());
    }
    #[test]
    fn errno_and_resident_regions_are_disjoint() {
        let d = descriptor();
        let l = checked(&d, 4096).unwrap();
        assert_eq!(l.tcb, 112);
        assert!(96 < 16 + d.tls_len);
        assert!(l.master >= l.tcb + d.tcb_len);
        assert!(l.dtv >= l.master + 32);
        assert!(l.end <= 4096);
    }
    #[test]
    fn oversized_image_alignment_and_overflow_are_rejected() {
        let mut d = descriptor();
        d.image_len = 85;
        assert!(checked(&d, 4096).is_none());
        d = descriptor();
        d.tls_len = usize::MAX;
        assert!(checked(&d, 4096).is_none());
        d = descriptor();
        d.tcb_len = usize::MAX;
        assert!(checked(&d, 4096).is_none());
        d = descriptor();
        d.tls_len = 4096;
        assert!(checked(&d, 4096).is_none());
        d = descriptor();
        d.tls_align = 4096;
        assert!(checked(&d, 4096).is_none());
        d = descriptor();
        d.tcb_align = 3;
        assert!(checked(&d, 4096).is_none());
    }
    #[test]
    fn larger_alignment_keeps_tp_tls_spacing() {
        let mut d = descriptor();
        d.tls_align = 32;
        let l = checked(&d, 4096).unwrap();
        assert_eq!(l.tp, 0);
        assert_eq!(l.tls, 32);
        assert_eq!(l.tcb, 128);
    }
    #[test]
    fn tp_sits_max_16_and_alignment_below_the_block() {
        // (alignment, tp, tls): the thread pointer stays a multiple of the
        // alignment and the block starts a gap above it.
        for (alignment, tp, tls) in [
            (1, 0, 16),
            (16, 0, 16),
            (32, 0, 32),
            (64, 0, 64),
            (2048, 0, 2048),
        ] {
            let mut d = descriptor();
            d.tls_align = alignment;
            d.tls_len = 84;
            let l = checked(&d, 4096).unwrap_or_else(|| panic!("alignment {alignment}"));
            assert_eq!((l.tp, l.tls), (tp, tls), "alignment {alignment}");
            assert_eq!(l.tls - l.tp, alignment.max(16));
            assert_eq!(l.tp % alignment, 0);
        }
        // 4096 leaves no room in the native page.
        let mut d = descriptor();
        d.tls_align = 4096;
        assert!(checked(&d, 4096).is_none());
        // A larger page holds it.
        let l = checked(&d, 16384).unwrap();
        assert_eq!((l.tp, l.tls), (0, 4096));
    }
    #[test]
    fn exact_page_boundary_and_zero_image() {
        let mut d = descriptor();
        let l = checked(&d, 4096).unwrap();
        assert!(checked(&d, l.end).is_some());
        assert!(checked(&d, l.end - 1).is_none());
        d.image_len = 0;
        d.image = core::ptr::null();
        assert!(checked(&d, 4096).is_some());
    }
}
