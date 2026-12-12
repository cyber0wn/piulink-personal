const COLORSPACE_REC_601: i32 = 0;
const COLORSPACE_REC_709: i32 = 1;
const COLORSPACE_REC_2020: i32 = 2;

pub const DXGI_444_OTHER: i32 = 0;
pub const DXGI_444_AYUV: i32 = 1;
pub const DXGI_444_Y410: i32 = 2;

pub const SHADER_GENERIC_YUV_420: u32 = 0;
pub const SHADER_BT_601_LIMITED_YUV_420: u32 = 1;
pub const SHADER_BT_2020_LIMITED_YUV_420: u32 = 2;
pub const SHADER_GENERIC_AYUV: u32 = 3;
pub const SHADER_GENERIC_Y410: u32 = 4;
pub const SHADER_UNSUPPORTED: u32 = u32::MAX;

const BT601_LIMITED: [f32; 9] = [
    1.1644, 1.1644, 1.1644, 0.0, -0.3917, 2.0172, 1.5960, -0.8129, 0.0,
];
const BT601_FULL: [f32; 9] = [1.0, 1.0, 1.0, 0.0, -0.3441, 1.7720, 1.4020, -0.7141, 0.0];
const BT709_LIMITED: [f32; 9] = [
    1.1644, 1.1644, 1.1644, 0.0, -0.2132, 2.1124, 1.7927, -0.5329, 0.0,
];
const BT709_FULL: [f32; 9] = [1.0, 1.0, 1.0, 0.0, -0.1873, 1.8556, 1.5748, -0.4681, 0.0];
const BT2020_LIMITED: [f32; 9] = [
    1.1644, 1.1644, 1.1644, 0.0, -0.1874, 2.1418, 1.6781, -0.6505, 0.0,
];
const BT2020_FULL: [f32; 9] = [1.0, 1.0, 1.0, 0.0, -0.1646, 1.8814, 1.4746, -0.5714, 0.0];

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderColorInput {
    pub colorspace: i32,
    pub full_range: u8,
    pub yuv444: u8,
    pub dxgi_444_format: i32,
    pub has_previous: u8,
    pub previous_colorspace: i32,
    pub previous_full_range: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RenderColorPlan {
    pub shader_id: u32,
    pub update_constants: u8,
    pub matrix_valid: u8,
    pub csc_matrix: [f32; 12],
    pub offsets: [f32; 3],
}

impl Default for RenderColorPlan {
    fn default() -> Self {
        Self {
            shader_id: SHADER_UNSUPPORTED,
            update_constants: 0,
            matrix_valid: 0,
            csc_matrix: [0.0; 12],
            offsets: [0.0; 3],
        }
    }
}

fn matrix_for(colorspace: i32, full_range: bool) -> Option<&'static [f32; 9]> {
    match (colorspace, full_range) {
        (COLORSPACE_REC_601, false) => Some(&BT601_LIMITED),
        (COLORSPACE_REC_601, true) => Some(&BT601_FULL),
        (COLORSPACE_REC_709, false) => Some(&BT709_LIMITED),
        (COLORSPACE_REC_709, true) => Some(&BT709_FULL),
        (COLORSPACE_REC_2020, false) => Some(&BT2020_LIMITED),
        (COLORSPACE_REC_2020, true) => Some(&BT2020_FULL),
        _ => None,
    }
}

fn plan(input: &RenderColorInput) -> RenderColorPlan {
    let full_range = input.full_range != 0;
    let yuv444 = input.yuv444 != 0;
    let shader_id = if !yuv444 && !full_range && input.colorspace == COLORSPACE_REC_601 {
        SHADER_BT_601_LIMITED_YUV_420
    } else if !yuv444 && !full_range && input.colorspace == COLORSPACE_REC_2020 {
        SHADER_BT_2020_LIMITED_YUV_420
    } else if yuv444 {
        match input.dxgi_444_format {
            DXGI_444_AYUV => SHADER_GENERIC_AYUV,
            DXGI_444_Y410 => SHADER_GENERIC_Y410,
            // The pinned renderer only reaches these two 4:4:4 formats.
            _ => return RenderColorPlan::default(),
        }
    } else {
        SHADER_GENERIC_YUV_420
    };

    let mut output = RenderColorPlan {
        shader_id,
        ..RenderColorPlan::default()
    };

    if shader_id == SHADER_BT_601_LIMITED_YUV_420 || shader_id == SHADER_BT_2020_LIMITED_YUV_420 {
        // These fixed shaders contain the conversion and need no constant buffer.
        return output;
    }

    // The native renderer always chooses the shader first. It only repacks the
    // immutable constant buffer when the color space or range changed.
    let needs_constants = input.has_previous == 0
        || input.previous_colorspace != input.colorspace
        || (input.previous_full_range != 0) != full_range;
    if !needs_constants {
        return output;
    }

    output.update_constants = 1;
    let Some(raw_matrix) = matrix_for(input.colorspace, full_range) else {
        return output;
    };

    // Match d3d11va.cpp: transpose row-major constants into padded HLSL
    // column-major float3 rows. The final padding lane in each row stays zero.
    for row in 0..3 {
        for column in 0..3 {
            output.csc_matrix[row * 4 + column] = raw_matrix[column * 3 + row];
        }
    }
    output.offsets = if full_range {
        [0.0, 128.0 / 255.0, 128.0 / 255.0]
    } else {
        [16.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0]
    };
    output.matrix_valid = 1;
    output
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_render_color_plan(
    input: *const RenderColorInput,
    output: *mut RenderColorPlan,
) -> bool {
    let Some(input) = input.as_ref() else {
        return false;
    };
    if output.is_null() {
        return false;
    }
    let result = plan(input);
    output.write(result);
        result.shader_id != SHADER_UNSUPPORTED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(colorspace: i32, full_range: bool, yuv444: bool, dxgi: i32) -> RenderColorInput {
        RenderColorInput {
            colorspace,
            full_range: u8::from(full_range),
            yuv444: u8::from(yuv444),
            dxgi_444_format: dxgi,
            has_previous: 0,
            previous_colorspace: -1,
            previous_full_range: 0,
        }
    }

    #[test]
    fn limited_420_selects_the_two_native_fast_paths() {
        let rec601 = plan(&input(COLORSPACE_REC_601, false, false, 0));
        assert_eq!(rec601.shader_id, SHADER_BT_601_LIMITED_YUV_420);
        assert_eq!(rec601.update_constants, 0);
        let rec2020 = plan(&input(COLORSPACE_REC_2020, false, false, 0));
        assert_eq!(rec2020.shader_id, SHADER_BT_2020_LIMITED_YUV_420);
        assert_eq!(rec2020.update_constants, 0);
        let rec709 = plan(&input(COLORSPACE_REC_709, false, false, 0));
        assert_eq!(rec709.shader_id, SHADER_GENERIC_YUV_420);
        assert_eq!(rec709.update_constants, 1);
    }

    #[test]
    fn all_six_colorspace_range_combinations_pack_exact_matrices_and_offsets() {
        for (space, full, raw) in [
            (COLORSPACE_REC_601, false, &BT601_LIMITED),
            (COLORSPACE_REC_601, true, &BT601_FULL),
            (COLORSPACE_REC_709, false, &BT709_LIMITED),
            (COLORSPACE_REC_709, true, &BT709_FULL),
            (COLORSPACE_REC_2020, false, &BT2020_LIMITED),
            (COLORSPACE_REC_2020, true, &BT2020_FULL),
        ] {
            let output = plan(&input(space, full, false, 0));
            if !full && (space == COLORSPACE_REC_601 || space == COLORSPACE_REC_2020) {
                assert_eq!(output.matrix_valid, 0);
                assert_eq!(output.update_constants, 0);
                continue;
            }
            assert_eq!(output.matrix_valid, 1);
            assert_eq!(output.update_constants, 1);
            for row in 0..3 {
                for column in 0..3 {
                    assert_eq!(output.csc_matrix[row * 4 + column], raw[column * 3 + row]);
                }
                assert_eq!(output.csc_matrix[row * 4 + 3].to_bits(), 0);
            }
            let expected: [f32; 3] = if full {
                [0.0, 128.0 / 255.0, 128.0 / 255.0]
            } else {
                [16.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0]
            };
            for index in 0..3 {
                assert_eq!(output.offsets[index].to_bits(), expected[index].to_bits());
            }
        }
    }

    #[test]
    fn packed_format_ids_select_ayuv_and_y410_and_reject_unknown() {
        assert_eq!(
            plan(&input(COLORSPACE_REC_709, false, true, DXGI_444_AYUV)).shader_id,
            SHADER_GENERIC_AYUV
        );
        assert_eq!(
            plan(&input(COLORSPACE_REC_709, false, true, DXGI_444_Y410)).shader_id,
            SHADER_GENERIC_Y410
        );
        let unsupported = plan(&input(COLORSPACE_REC_709, false, true, DXGI_444_OTHER));
        assert_eq!(unsupported.shader_id, SHADER_UNSUPPORTED);
        assert_eq!(unsupported.update_constants, 0);
        assert_eq!(unsupported.matrix_valid, 0);
    }

    #[test]
    fn generic_constant_updates_follow_native_colorspace_range_cache() {
        let mut config = input(COLORSPACE_REC_709, false, false, 0);
        let first = plan(&config);
        assert_eq!(first.update_constants, 1);
        config.has_previous = 1;
        config.previous_colorspace = COLORSPACE_REC_709;
        config.previous_full_range = 0;
        let unchanged = plan(&config);
        assert_eq!(unchanged.update_constants, 0);
        assert_eq!(unchanged.shader_id, SHADER_GENERIC_YUV_420);
        config.previous_full_range = 1;
        assert_eq!(plan(&config).update_constants, 1);
        config.colorspace = -1;
        let unknown = plan(&config);
        assert_eq!(unknown.update_constants, 1);
        assert_eq!(unknown.matrix_valid, 0);
    }
}
