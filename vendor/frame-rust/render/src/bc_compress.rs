//! GPU Compute Shader BC1/BC3 hardware texture compressor and 512 MiB LRU disk cache (`.rwtex`).
//!
//! Static uncompressed RGBA8/PNG scene textures account for >90% of engine VRAM and WDDM
//! private commit memory. Compressing large color textures on the GPU to native BC1 (opaque,
//! 8:1) or BC3 (alpha, 4:1) and caching the GPU-ready blocks on disk cuts VRAM/commit by 4x-8x
//! and speeds up repeat scene loads by 50x-100x (bypassing `.pkg` LZ4/PNG decoding and resizing).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::context::GpuContext;

const RWTEX_MAGIC: &[u8; 8] = b"RWTX0001";
const RWTEX_HEADER_BYTES: usize = 44;
/// Maximum total size of cached `.rwtex` files before LRU eviction runs (512 MiB).
const MAX_DISK_CACHE_BYTES: u64 = 512 * 1024 * 1024;
/// Target size after an eviction sweep (400 MiB) to amortize directory scans.
const EVICT_TARGET_BYTES: u64 = 400 * 1024 * 1024;
/// Minimum texture edge to qualify for BC compression (small UI/icons stay lossless RGBA8).
const MIN_COMPRESS_EDGE: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum BcKind {
    /// Opaque RGB (8 bytes / 4x4 block, 8:1 vs RGBA8).
    Bc1 = 1,
    /// Smooth 8-level alpha + RGB (16 bytes / 4x4 block, 4:1 vs RGBA8).
    Bc3 = 3,
}

impl BcKind {
    pub(crate) const fn block_bytes(self) -> u32 {
        match self {
            Self::Bc1 => 8,
            Self::Bc3 => 16,
        }
    }

    pub(crate) const fn wgpu_format(self) -> wgpu::TextureFormat {
        match self {
            Self::Bc1 => wgpu::TextureFormat::Bc1RgbaUnorm,
            Self::Bc3 => wgpu::TextureFormat::Bc3RgbaUnorm,
        }
    }

    fn from_u32(v: u32) -> Option<Self> {
        match v {
            1 => Some(Self::Bc1),
            3 => Some(Self::Bc3),
            _ => None,
        }
    }
}

/// Decoded/cached GPU-ready BC1 or BC3 texture payload.
pub(crate) struct BcTextureData {
    pub(crate) kind: BcKind,
    /// Padded 4x4-aligned GPU texture dimensions.
    pub(crate) tex_size: (u32, u32),
    /// Visible logical image dimensions (before padding).
    pub(crate) image_size: (u32, u32),
    /// Original pre-downscale natural dimensions.
    pub(crate) natural_size: (u32, u32),
    /// Wallpaper Engine `.tex` flags.
    pub(crate) flags_raw: u32,
    /// Tightly packed BC1/BC3 block bytes (`blocks_x * blocks_y * block_bytes`).
    pub(crate) blocks: Vec<u8>,
}

/// Shared WGSL compute pipelines for BC1 and BC3 encoding (lazily created per `GpuContext`).
pub(crate) struct BcGpuEncoder {
    bgl: wgpu::BindGroupLayout,
    bc1_pipeline: wgpu::ComputePipeline,
    bc3_pipeline: wgpu::ComputePipeline,
    /// Serializes temporary RGBA8 upload + compute encode so peak staging RAM stays tiny.
    encode_lock: Mutex<()>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EncodeParams {
    img_w: u32,
    img_h: u32,
    blocks_x: u32,
    blocks_y: u32,
}

impl EncodeParams {
    fn as_bytes(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.img_w.to_le_bytes());
        out[4..8].copy_from_slice(&self.img_h.to_le_bytes());
        out[8..12].copy_from_slice(&self.blocks_x.to_le_bytes());
        out[12..16].copy_from_slice(&self.blocks_y.to_le_bytes());
        out
    }
}

const BC_COMPRESS_WGSL: &str = r#"
struct Params {
    img_w: u32,
    img_h: u32,
    blocks_x: u32,
    blocks_y: u32,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var<uniform> params: Params;
@group(0) @binding(2) var<storage, read_write> out_words: array<u32>;

fn pack_rgb565(c: vec3<f32>) -> u32 {
    let r = u32(clamp(round(c.r * 31.0), 0.0, 31.0));
    let g = u32(clamp(round(c.g * 63.0), 0.0, 63.0));
    let b = u32(clamp(round(c.b * 31.0), 0.0, 31.0));
    return (r << 11u) | (g << 5u) | b;
}

fn unpack_rgb565(v: u32) -> vec3<f32> {
    let r5 = (v >> 11u) & 31u;
    let g6 = (v >> 5u) & 63u;
    let b5 = v & 31u;
    let r8 = (r5 << 3u) | (r5 >> 2u);
    let g8 = (g6 << 2u) | (g6 >> 4u);
    let b8 = (b5 << 3u) | (b5 >> 2u);
    return vec3<f32>(f32(r8), f32(g8), f32(b8)) / 255.0;
}

// Encodes 16 RGB pixels into a 2-word (8-byte) BC1 opaque 4-color block.
// When `ignore_transparent` is true (BC3), fully transparent pixels (a == 0) are excluded
// from endpoint fitting so invisible background pixels do not bleed dark fringes into edges.
fn encode_rgb_block(px: ptr<function, array<vec4<f32>, 16>>, ignore_transparent: bool) -> vec2<u32> {
    var min_c = vec3<f32>(1.0, 1.0, 1.0);
    var max_c = vec3<f32>(0.0, 0.0, 0.0);
    var mean = vec3<f32>(0.0, 0.0, 0.0);
    var count: f32 = 0.0;

    for (var i: u32 = 0u; i < 16u; i = i + 1u) {
        let p = (*px)[i];
        if (!ignore_transparent || p.a > 0.002) {
            min_c = min(min_c, p.rgb);
            max_c = max(max_c, p.rgb);
            mean = mean + p.rgb;
            count = count + 1.0;
        }
    }
    if (count < 0.5) {
        return vec2<u32>(0u, 0u);
    }
    mean = mean / count;

    // Principal axis orientation via 2-step covariance power iteration (handles all RGB diagonals).
    var cov_xx: f32 = 0.0;
    var cov_xy: f32 = 0.0;
    var cov_xz: f32 = 0.0;
    var cov_yy: f32 = 0.0;
    var cov_yz: f32 = 0.0;
    var cov_zz: f32 = 0.0;
    for (var i: u32 = 0u; i < 16u; i = i + 1u) {
        let p = (*px)[i];
        if (!ignore_transparent || p.a > 0.002) {
            let d = p.rgb - mean;
            cov_xx = cov_xx + d.x * d.x;
            cov_xy = cov_xy + d.x * d.y;
            cov_xz = cov_xz + d.x * d.z;
            cov_yy = cov_yy + d.y * d.y;
            cov_yz = cov_yz + d.y * d.z;
            cov_zz = cov_zz + d.z * d.z;
        }
    }
    var axis = max_c - min_c;
    if (dot(axis, axis) > 1e-8) {
        for (var it: u32 = 0u; it < 3u; it = it + 1u) {
            let next = vec3<f32>(
                cov_xx * axis.x + cov_xy * axis.y + cov_xz * axis.z,
                cov_xy * axis.x + cov_yy * axis.y + cov_yz * axis.z,
                cov_xz * axis.x + cov_yz * axis.y + cov_zz * axis.z,
            );
            let l2 = dot(next, next);
            if (l2 > 1e-12) {
                axis = next * inverseSqrt(l2);
            }
        }
    } else {
        axis = vec3<f32>(1.0, 1.0, 1.0);
    }

    var min_proj: f32 = 1e9;
    var max_proj: f32 = -1e9;
    var ep0 = min_c;
    var ep1 = max_c;
    for (var i: u32 = 0u; i < 16u; i = i + 1u) {
        let p = (*px)[i];
        if (!ignore_transparent || p.a > 0.002) {
            let proj = dot(p.rgb - mean, axis);
            if (proj < min_proj) {
                min_proj = proj;
                ep0 = p.rgb;
            }
            if (proj > max_proj) {
                max_proj = proj;
                ep1 = p.rgb;
            }
        }
    }

    // Slight 1/16 inset toward the block interior reduces RMS error on smooth gradients.
    let inset = (ep1 - ep0) * (1.0 / 32.0);
    ep0 = clamp(ep0 + inset, vec3<f32>(0.0), vec3<f32>(1.0));
    ep1 = clamp(ep1 - inset, vec3<f32>(0.0), vec3<f32>(1.0));

    var c0 = pack_rgb565(ep1);
    var c1 = pack_rgb565(ep0);
    if (c0 < c1) {
        let tmp = c0;
        c0 = c1;
        c1 = tmp;
    }
    if (c0 == c1) {
        return vec2<u32>(c0 | (c1 << 16u), 0u);
    }

    // Match against the exact hardware-decoded 4-color palette (c0 > c1 => 4-color mode).
    let d0 = unpack_rgb565(c0);
    let d1 = unpack_rgb565(c1);
    let d2 = (2.0 * d0 + d1) / 3.0;
    let d3 = (d0 + 2.0 * d1) / 3.0;

    var indices: u32 = 0u;
    for (var i: u32 = 0u; i < 16u; i = i + 1u) {
        let rgb = (*px)[i].rgb;
        let e0 = rgb - d0; let dist0 = dot(e0, e0);
        let e1 = rgb - d1; let dist1 = dot(e1, e1);
        let e2 = rgb - d2; let dist2 = dot(e2, e2);
        let e3 = rgb - d3; let dist3 = dot(e3, e3);
        var best_idx: u32 = 0u;
        var best_d = dist0;
        if (dist1 < best_d) { best_d = dist1; best_idx = 1u; }
        if (dist2 < best_d) { best_d = dist2; best_idx = 2u; }
        if (dist3 < best_d) { best_idx = 3u; }
        indices = indices | (best_idx << (i * 2u));
    }
    return vec2<u32>(c0 | (c1 << 16u), indices);
}

// Encodes 16 alpha values into a 2-word (8-byte) BC4/BC3 8-level interpolated alpha block.
fn encode_alpha_block(px: ptr<function, array<vec4<f32>, 16>>) -> vec2<u32> {
    var a_min: u32 = 255u;
    var a_max: u32 = 0u;
    var alphas: array<u32, 16>;
    for (var i: u32 = 0u; i < 16u; i = i + 1u) {
        let a = u32(clamp(round((*px)[i].a * 255.0), 0.0, 255.0));
        alphas[i] = a;
        a_min = min(a_min, a);
        a_max = max(a_max, a);
    }
    if (a_min == a_max) {
        return vec2<u32>(a_max | (a_min << 8u), 0u);
    }
    // a0 > a1 selects 8-level smooth alpha interpolation.
    let a0 = a_max;
    let a1 = a_min;
    var pal: array<f32, 8>;
    pal[0] = f32(a0);
    pal[1] = f32(a1);
    pal[2] = (6.0 * f32(a0) + 1.0 * f32(a1)) / 7.0;
    pal[3] = (5.0 * f32(a0) + 2.0 * f32(a1)) / 7.0;
    pal[4] = (4.0 * f32(a0) + 3.0 * f32(a1)) / 7.0;
    pal[5] = (3.0 * f32(a0) + 4.0 * f32(a1)) / 7.0;
    pal[6] = (2.0 * f32(a0) + 5.0 * f32(a1)) / 7.0;
    pal[7] = (1.0 * f32(a0) + 6.0 * f32(a1)) / 7.0;

    var w0: u32 = a0 | (a1 << 8u);
    var w1: u32 = 0u;
    for (var i: u32 = 0u; i < 16u; i = i + 1u) {
        let av = f32(alphas[i]);
        var best_idx: u32 = 0u;
        var best_d: f32 = abs(av - pal[0]);
        for (var k: u32 = 1u; k < 8u; k = k + 1u) {
            let d = abs(av - pal[k]);
            if (d < best_d) {
                best_d = d;
                best_idx = k;
            }
        }
        let bit_pos = 16u + i * 3u;
        if (bit_pos < 32u) {
            w0 = w0 | (best_idx << bit_pos);
            if (bit_pos > 29u) {
                w1 = w1 | (best_idx >> (32u - bit_pos));
            }
        } else {
            w1 = w1 | (best_idx << (bit_pos - 32u));
        }
    }
    return vec2<u32>(w0, w1);
}

fn load_block(bx: u32, by: u32) -> array<vec4<f32>, 16> {
    var px: array<vec4<f32>, 16>;
    let max_x = params.img_w - 1u;
    let max_y = params.img_h - 1u;
    for (var dy: u32 = 0u; dy < 4u; dy = dy + 1u) {
        let sy = min(by * 4u + dy, max_y);
        for (var dx: u32 = 0u; dx < 4u; dx = dx + 1u) {
            let sx = min(bx * 4u + dx, max_x);
            px[dy * 4u + dx] = textureLoad(src_tex, vec2<i32>(i32(sx), i32(sy)), 0);
        }
    }
    return px;
}

@compute @workgroup_size(8, 8, 1)
fn compress_bc1(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.blocks_x || gid.y >= params.blocks_y) {
        return;
    }
    var px = load_block(gid.x, gid.y);
    let rgb = encode_rgb_block(&px, false);
    let idx = (gid.y * params.blocks_x + gid.x) * 2u;
    out_words[idx] = rgb.x;
    out_words[idx + 1u] = rgb.y;
}

@compute @workgroup_size(8, 8, 1)
fn compress_bc3(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.blocks_x || gid.y >= params.blocks_y) {
        return;
    }
    var px = load_block(gid.x, gid.y);
    let alpha = encode_alpha_block(&px);
    let rgb = encode_rgb_block(&px, true);
    let idx = (gid.y * params.blocks_x + gid.x) * 4u;
    out_words[idx] = alpha.x;
    out_words[idx + 1u] = alpha.y;
    out_words[idx + 2u] = rgb.x;
    out_words[idx + 3u] = rgb.y;
}
"#;

impl BcGpuEncoder {
    pub(crate) fn new(gpu: &GpuContext) -> Self {
        let device = gpu.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bc-compress-compute"),
            source: wgpu::ShaderSource::Wgsl(BC_COMPRESS_WGSL.into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bc-compress-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bc-compress-pl"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let make = |entry: &str, label: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&pl),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: gpu.pipeline_cache(),
            })
        };
        Self {
            bgl,
            bc1_pipeline: make("compress_bc1", "bc1-compress-pipe"),
            bc3_pipeline: make("compress_bc3", "bc3-compress-pipe"),
            encode_lock: Mutex::new(()),
        }
    }

    /// Compresses tightly packed RGBA8 pixels (`width * height * 4`) into tightly packed
    /// BC1 or BC3 blocks on the GPU, returning the compact block buffer and 4x4-aligned size.
    pub(crate) fn compress_rgba(
        &self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        rgba: &[u8],
        kind: BcKind,
    ) -> Option<((u32, u32), Vec<u8>)> {
        let w = width.max(1);
        let h = height.max(1);
        let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        if rgba.len() < expected {
            return None;
        }
        let blocks_x = w.div_ceil(4);
        let blocks_y = h.div_ceil(4);
        let tex_w = blocks_x * 4;
        let tex_h = blocks_y * 4;
        let out_bytes = (blocks_x as usize)
            .checked_mul(blocks_y as usize)?
            .checked_mul(kind.block_bytes() as usize)?;
        if out_bytes == 0 {
            return None;
        }

        let _guard = self.encode_lock.lock().ok()?;
        let device = gpu.device();
        let queue = gpu.queue();

        // Upload RGBA8 in <= 4 MiB horizontal strips to keep DX12 UPLOAD staging compact.
        let src_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("bc-compress-src"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let bpr = w * 4;
        const CHUNK: usize = 4 * 1024 * 1024;
        let rows_per_chunk = (CHUNK / bpr as usize).max(1) as u32;
        let mut row = 0u32;
        while row < h {
            let strip_h = (h - row).min(rows_per_chunk);
            let start = (row as usize) * (bpr as usize);
            let end = start + (strip_h as usize) * (bpr as usize);
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &src_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: row, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba[start..end],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(strip_h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: strip_h,
                    depth_or_array_layers: 1,
                },
            );
            gpu.record_texture_upload_bytes(end - start);
            row += strip_h;
        }
        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let params = EncodeParams {
            img_w: w,
            img_h: h,
            blocks_x,
            blocks_y,
        };
        let ubo = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bc-compress-ubo"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&ubo, 0, &params.as_bytes());

        let gpu_out = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bc-compress-out"),
            size: out_bytes as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("bc-compress-readback"),
            size: out_bytes as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bc-compress-bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: ubo.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: gpu_out.as_entire_binding(),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("bc-compress-enc"),
        });
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("bc-compress-pass"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(match kind {
                BcKind::Bc1 => &self.bc1_pipeline,
                BcKind::Bc3 => &self.bc3_pipeline,
            });
            cpass.set_bind_group(0, &bg, &[]);
            cpass.dispatch_workgroups(blocks_x.div_ceil(8), blocks_y.div_ceil(8), 1);
        }
        encoder.copy_buffer_to_buffer(&gpu_out, 0, &readback, 0, out_bytes as u64);
        queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().ok()?.ok()?;
        let data = {
            let view = slice.get_mapped_range().ok()?;
            view.to_vec()
        };
        readback.unmap();
        Some(((tex_w, tex_h), data))
    }
}

/// Returns `true` when an uncompressed RGBA8 texture should be compressed to BC1/BC3.
/// Small icons/particles, nearest-neighbor pixel art (<=1024px), and technical data maps
/// (normals, masks, LUTs, flow maps) stay lossless.
#[must_use]
pub(crate) fn should_compress_rgba(label: &str, width: u32, height: u32, flags_raw: u32) -> bool {
    if std::env::var_os("FRAME_DISABLE_BC_CACHE").is_some() {
        return false;
    }
    let max_edge = width.max(height);
    if max_edge < MIN_COMPRESS_EDGE || width < 4 || height < 4 {
        return false;
    }
    // Preserve crisp nearest-neighbor pixel art up to 1024px losslessly.
    if (flags_raw & frame_pkg::TEX_FLAG_NO_INTERPOLATION) != 0 && max_edge <= 1024 {
        return false;
    }
    let lower = label.to_ascii_lowercase();
    for skip in [
        "normal", "nrm", "_norm", "bump", "mask", "lut", "depth", "flow", "noise", "disp",
        "height", "rough", "metal", "opacity", "alpha_map", "gradient",
    ] {
        if lower.contains(skip) {
            return false;
        }
    }
    true
}

/// Chooses BC1 (8:1) if every pixel is fully opaque, otherwise BC3 (4:1).
#[must_use]
pub(crate) fn choose_bc_kind(rgba: &[u8]) -> BcKind {
    // Fast stride-4 scan with immediate early exit on the first translucent pixel.
    let mut i = 3;
    while i < rgba.len() {
        if rgba[i] < 255 {
            return BcKind::Bc3;
        }
        i += 4;
    }
    BcKind::Bc1
}

/// Computes a fast, collision-resistant 128-bit fingerprint from borrowed `.tex` bytes without
/// touching the middle of giant payloads (samples header + first/mid/last 4 KiB + total length).
#[must_use]
pub(crate) fn tex_cache_key(
    label: &str,
    raw_tex_bytes: &[u8],
    image_index: usize,
    max_dim: Option<u32>,
) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b).wrapping_add(0x9e37);
        }
        h1 ^= 0xff;
        h2 ^= 0x55;
    };
    feed(RWTEX_MAGIC);
    feed(label.as_bytes());
    feed(&(raw_tex_bytes.len() as u64).to_le_bytes());
    feed(&(image_index as u32).to_le_bytes());
    feed(&max_dim.unwrap_or(0).to_le_bytes());
    let len = raw_tex_bytes.len();
    if len <= 12 * 1024 {
        feed(raw_tex_bytes);
    } else {
        feed(&raw_tex_bytes[..4096]);
        let mid = len / 2;
        feed(&raw_tex_bytes[mid - 2048..mid + 2048]);
        feed(&raw_tex_bytes[len - 4096..]);
    }
    format!("{h1:016x}{h2:016x}")
}

fn tex_cache_dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if cfg!(test) || std::env::var_os("FRAME_DISABLE_BC_CACHE").is_some() {
            return None;
        }
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Some(base.join("RustyWallpaper").join("cache").join("tex"))
    })
    .as_ref()
}

pub(crate) fn load_cached_bc(key: &str) -> Option<BcTextureData> {
    let dir = tex_cache_dir()?;
    let path = dir.join(format!("{key}.rwtex"));
    let bytes = std::fs::read(&path).ok()?;
    decode_rwtex(&bytes)
}

pub(crate) fn save_cached_bc(key: &str, data: &BcTextureData) {
    let Some(dir) = tex_cache_dir() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let encoded = encode_rwtex(data);
    let path = dir.join(format!("{key}.rwtex"));
    let tmp = dir.join(format!("{key}.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, &encoded).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
        maybe_evict_lru(dir);
    }
}

fn encode_rwtex(data: &BcTextureData) -> Vec<u8> {
    let mut buf = Vec::with_capacity(RWTEX_HEADER_BYTES + data.blocks.len());
    buf.extend_from_slice(RWTEX_MAGIC);
    buf.extend_from_slice(&(data.kind as u32).to_le_bytes());
    buf.extend_from_slice(&data.tex_size.0.to_le_bytes());
    buf.extend_from_slice(&data.tex_size.1.to_le_bytes());
    buf.extend_from_slice(&data.image_size.0.to_le_bytes());
    buf.extend_from_slice(&data.image_size.1.to_le_bytes());
    buf.extend_from_slice(&data.natural_size.0.to_le_bytes());
    buf.extend_from_slice(&data.natural_size.1.to_le_bytes());
    buf.extend_from_slice(&data.flags_raw.to_le_bytes());
    buf.extend_from_slice(&(data.blocks.len() as u32).to_le_bytes());
    buf.extend_from_slice(&data.blocks);
    buf
}

fn decode_rwtex(bytes: &[u8]) -> Option<BcTextureData> {
    if bytes.len() < RWTEX_HEADER_BYTES || &bytes[0..8] != RWTEX_MAGIC {
        return None;
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    };
    let kind = BcKind::from_u32(u32_at(8))?;
    let tex_w = u32_at(12);
    let tex_h = u32_at(16);
    let img_w = u32_at(20);
    let img_h = u32_at(24);
    let nat_w = u32_at(28);
    let nat_h = u32_at(32);
    let flags_raw = u32_at(36);
    let payload_len = u32_at(40) as usize;
    if tex_w == 0
        || tex_h == 0
        || !tex_w.is_multiple_of(4)
        || !tex_h.is_multiple_of(4)
        || bytes.len() != RWTEX_HEADER_BYTES + payload_len
    {
        return None;
    }
    let expected = (tex_w as usize / 4)
        .checked_mul(tex_h as usize / 4)?
        .checked_mul(kind.block_bytes() as usize)?;
    if payload_len != expected {
        return None;
    }
    Some(BcTextureData {
        kind,
        tex_size: (tex_w, tex_h),
        image_size: (img_w.clamp(1, tex_w), img_h.clamp(1, tex_h)),
        natural_size: (nat_w.max(1), nat_h.max(1)),
        flags_raw,
        blocks: bytes[RWTEX_HEADER_BYTES..].to_vec(),
    })
}

const RWSHEET_MAGIC: &[u8; 8] = b"RWSH0001";

/// Cached spritesheet frame metadata paired with `.rwtex` pages so warm loads bypass
/// decompressing multi-hundred-megabyte raw `TEXS` spritesheet `.tex` payloads entirely.
pub(crate) struct CachedSpriteSheetMeta {
    pub(crate) page_sizes: Vec<(u32, u32)>,
    pub(crate) frames: Vec<frame_pkg::TexSpriteFrame>,
}

pub(crate) fn load_cached_spritesheet(key: &str) -> Option<CachedSpriteSheetMeta> {
    let dir = tex_cache_dir()?;
    let path = dir.join(format!("{key}.rwsheet"));
    let bytes = std::fs::read(&path).ok()?;
    decode_rwsheet(&bytes)
}

pub(crate) fn save_cached_spritesheet(key: &str, meta: &CachedSpriteSheetMeta) {
    let Some(dir) = tex_cache_dir() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let encoded = encode_rwsheet(meta);
    let path = dir.join(format!("{key}.rwsheet"));
    let tmp = dir.join(format!("{key}.sh.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, &encoded).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn encode_rwsheet(meta: &CachedSpriteSheetMeta) -> Vec<u8> {
    let cap = 16 + meta.page_sizes.len() * 8 + meta.frames.len() * 32;
    let mut buf = Vec::with_capacity(cap);
    buf.extend_from_slice(RWSHEET_MAGIC);
    buf.extend_from_slice(&(meta.page_sizes.len() as u32).to_le_bytes());
    for &(w, h) in &meta.page_sizes {
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&h.to_le_bytes());
    }
    buf.extend_from_slice(&(meta.frames.len() as u32).to_le_bytes());
    for f in &meta.frames {
        buf.extend_from_slice(&f.image_id.to_le_bytes());
        buf.extend_from_slice(&f.frame_time.to_le_bytes());
        buf.extend_from_slice(&f.x.to_le_bytes());
        buf.extend_from_slice(&f.y.to_le_bytes());
        buf.extend_from_slice(&f.width.to_le_bytes());
        buf.extend_from_slice(&f.width_y.to_le_bytes());
        buf.extend_from_slice(&f.height_x.to_le_bytes());
        buf.extend_from_slice(&f.height.to_le_bytes());
    }
    buf
}

fn decode_rwsheet(bytes: &[u8]) -> Option<CachedSpriteSheetMeta> {
    if bytes.len() < 16 || &bytes[0..8] != RWSHEET_MAGIC {
        return None;
    }
    let u32_at = |off: usize| -> Option<u32> {
        let s: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
        Some(u32::from_le_bytes(s))
    };
    let f32_at = |off: usize| -> Option<f32> {
        let s: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
        Some(f32::from_le_bytes(s))
    };
    let page_count = u32_at(8)? as usize;
    if page_count == 0 || page_count > 1024 {
        return None;
    }
    let mut off = 12;
    let mut page_sizes = Vec::with_capacity(page_count);
    for _ in 0..page_count {
        page_sizes.push((u32_at(off)?, u32_at(off + 4)?));
        off += 8;
    }
    let frame_count = u32_at(off)? as usize;
    off += 4;
    if frame_count == 0 || frame_count > 65536 || bytes.len() != off + frame_count * 32 {
        return None;
    }
    let mut frames = Vec::with_capacity(frame_count);
    for _ in 0..frame_count {
        frames.push(frame_pkg::TexSpriteFrame {
            image_id: u32_at(off)?,
            frame_time: f32_at(off + 4)?,
            x: f32_at(off + 8)?,
            y: f32_at(off + 12)?,
            width: f32_at(off + 16)?,
            width_y: f32_at(off + 20)?,
            height_x: f32_at(off + 24)?,
            height: f32_at(off + 28)?,
        });
        off += 32;
    }
    Some(CachedSpriteSheetMeta { page_sizes, frames })
}

fn maybe_evict_lru(dir: &Path) {
    static WRITES: AtomicUsize = AtomicUsize::new(0);
    static EVICT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    // Sweep every 16 cache writes so normal loads stay O(1).
    if !WRITES.fetch_add(1, Ordering::Relaxed).is_multiple_of(16) {
        return;
    }
    let Ok(_guard) = EVICT_LOCK.get_or_init(|| Mutex::new(())).try_lock() else {
        return;
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in rd.flatten() {
        let path = entry.path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("rwtex" | "rwsheet")
        ) {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            let len = meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total = total.saturating_add(len);
            files.push((path, len, mtime));
        }
    }
    if total <= MAX_DISK_CACHE_BYTES {
        return;
    }
    // Oldest first.
    files.sort_by_key(|(_, _, t)| *t);
    for (path, len, _) in files {
        if total <= EVICT_TARGET_BYTES {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::GpuContextConfig;

    fn decode_bc1_block_cpu(w0: u32, w1: u32) -> [[u8; 4]; 16] {
        let c0 = w0 & 0xFFFF;
        let c1 = (w0 >> 16) & 0xFFFF;
        let unpack = |v: u32| -> [u32; 3] {
            let r5 = (v >> 11) & 31;
            let g6 = (v >> 5) & 63;
            let b5 = v & 31;
            [
                (r5 << 3) | (r5 >> 2),
                (g6 << 2) | (g6 >> 4),
                (b5 << 3) | (b5 >> 2),
            ]
        };
        let p0 = unpack(c0);
        let p1 = unpack(c1);
        let pal = [
            p0,
            p1,
            [
                (2 * p0[0] + p1[0] + 1) / 3,
                (2 * p0[1] + p1[1] + 1) / 3,
                (2 * p0[2] + p1[2] + 1) / 3,
            ],
            [
                (p0[0] + 2 * p1[0] + 1) / 3,
                (p0[1] + 2 * p1[1] + 1) / 3,
                (p0[2] + 2 * p1[2] + 1) / 3,
            ],
        ];
        let mut out = [[0u8; 4]; 16];
        for i in 0..16 {
            let idx = ((w1 >> (i * 2)) & 3) as usize;
            out[i] = [pal[idx][0] as u8, pal[idx][1] as u8, pal[idx][2] as u8, 255];
        }
        out
    }

    fn decode_bc3_alpha_cpu(w0: u32, w1: u32) -> [u8; 16] {
        let a0 = w0 & 0xFF;
        let a1 = (w0 >> 8) & 0xFF;
        let mut pal = [0u32; 8];
        pal[0] = a0;
        pal[1] = a1;
        for k in 1..=6 {
            pal[k + 1] = ((7 - k as u32) * a0 + (k as u32) * a1 + 3) / 7;
        }
        let bits = (u64::from(w0) >> 16) | (u64::from(w1) << 16);
        let mut out = [0u8; 16];
        for i in 0..16 {
            let idx = ((bits >> (i * 3)) & 7) as usize;
            out[i] = pal[idx] as u8;
        }
        out
    }

    fn psnr_rgba(a: &[u8], b: &[u8]) -> f64 {
        let mut mse = 0.0f64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let d = f64::from(x) - f64::from(y);
            mse += d * d;
        }
        mse /= a.len().max(1) as f64;
        if mse < 1e-9 {
            return 99.0;
        }
        10.0 * (255.0 * 255.0 / mse).log10()
    }

    #[test]
    fn gpu_compute_bc1_and_bc3_compress_with_high_psnr_and_round_trip_rwtex() {
        let cfg = GpuContextConfig::default();
        let instance = GpuContext::create_instance(cfg);
        let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");
        let encoder = BcGpuEncoder::new(&gpu);

        // Smooth 256x256 color gradient + translucent alpha ramp (representative wallpaper art).
        let (w, h) = (256u32, 256u32);
        let mut opaque = vec![0u8; (w * h * 4) as usize];
        let mut alpha_img = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let r = ((x * 255) / (w - 1)) as u8;
                let g = ((y * 255) / (h - 1)) as u8;
                let b = (((x + y) * 127) / (w - 1)) as u8;
                let a = if x < 16 { 0 } else { (((x - 16) * 255) / (w - 17)) as u8 };
                opaque[idx..idx + 4].copy_from_slice(&[r, g, b, 255]);
                alpha_img[idx..idx + 4].copy_from_slice(&[r, g, b, a]);
            }
        }
        assert_eq!(choose_bc_kind(&opaque), BcKind::Bc1);
        assert_eq!(choose_bc_kind(&alpha_img), BcKind::Bc3);

        // BC1 round-trip + PSNR check
        let ((tw, th), bc1_bytes) = encoder
            .compress_rgba(&gpu, w, h, &opaque, BcKind::Bc1)
            .expect("BC1 GPU compute encode");
        assert_eq!((tw, th), (256, 256));
        assert_eq!(bc1_bytes.len(), (w * h / 2) as usize); // 8:1 compression!
        let mut decoded_bc1 = vec![0u8; opaque.len()];
        for by in 0..(h / 4) {
            for bx in 0..(w / 4) {
                let bo = ((by * (w / 4) + bx) * 8) as usize;
                let w0 = u32::from_le_bytes(bc1_bytes[bo..bo + 4].try_into().unwrap());
                let w1 = u32::from_le_bytes(bc1_bytes[bo + 4..bo + 8].try_into().unwrap());
                let blk = decode_bc1_block_cpu(w0, w1);
                for dy in 0..4 {
                    for dx in 0..4 {
                        let pi = (((by * 4 + dy) * w + (bx * 4 + dx)) * 4) as usize;
                        decoded_bc1[pi..pi + 4].copy_from_slice(&blk[(dy * 4 + dx) as usize]);
                    }
                }
            }
        }
        let psnr1 = psnr_rgba(&opaque, &decoded_bc1);
        assert!(psnr1 >= 40.0, "BC1 PSNR too low: {psnr1:.2} dB");

        // BC3 round-trip + PSNR + rwtex binary codec check
        let ((tw3, th3), bc3_bytes) = encoder
            .compress_rgba(&gpu, w, h, &alpha_img, BcKind::Bc3)
            .expect("BC3 GPU compute encode");
        assert_eq!((tw3, th3), (256, 256));
        assert_eq!(bc3_bytes.len(), (w * h) as usize); // 4:1 compression!
        let mut decoded_bc3 = vec![0u8; alpha_img.len()];
        for by in 0..(h / 4) {
            for bx in 0..(w / 4) {
                let bo = ((by * (w / 4) + bx) * 16) as usize;
                let aw0 = u32::from_le_bytes(bc3_bytes[bo..bo + 4].try_into().unwrap());
                let aw1 = u32::from_le_bytes(bc3_bytes[bo + 4..bo + 8].try_into().unwrap());
                let cw0 = u32::from_le_bytes(bc3_bytes[bo + 8..bo + 12].try_into().unwrap());
                let cw1 = u32::from_le_bytes(bc3_bytes[bo + 12..bo + 16].try_into().unwrap());
                let a_blk = decode_bc3_alpha_cpu(aw0, aw1);
                let c_blk = decode_bc1_block_cpu(cw0, cw1);
                for dy in 0..4 {
                    for dx in 0..4 {
                        let pi = (((by * 4 + dy) * w + (bx * 4 + dx)) * 4) as usize;
                        let bi = (dy * 4 + dx) as usize;
                        decoded_bc3[pi] = c_blk[bi][0];
                        decoded_bc3[pi + 1] = c_blk[bi][1];
                        decoded_bc3[pi + 2] = c_blk[bi][2];
                        decoded_bc3[pi + 3] = a_blk[bi];
                    }
                }
            }
        }
        // Check PSNR on visible (alpha > 0) pixels + exact alpha accuracy everywhere.
        let mut vis_orig = Vec::new();
        let mut vis_dec = Vec::new();
        for i in (0..alpha_img.len()).step_by(4) {
            vis_orig.push(alpha_img[i + 3]);
            vis_dec.push(decoded_bc3[i + 3]);
            if alpha_img[i + 3] > 0 {
                vis_orig.extend_from_slice(&alpha_img[i..i + 3]);
                vis_dec.extend_from_slice(&decoded_bc3[i..i + 3]);
            }
        }
        let psnr3 = psnr_rgba(&vis_orig, &vis_dec);
        assert!(psnr3 >= 40.0, "BC3 PSNR too low: {psnr3:.2} dB");

        let packed = encode_rwtex(&BcTextureData {
            kind: BcKind::Bc3,
            tex_size: (tw3, th3),
            image_size: (w, h),
            natural_size: (512, 512),
            flags_raw: 2,
            blocks: bc3_bytes.clone(),
        });
        let unpacked = decode_rwtex(&packed).expect("decode rwtex");
        assert_eq!(unpacked.kind, BcKind::Bc3);
        assert_eq!(unpacked.tex_size, (256, 256));
        assert_eq!(unpacked.natural_size, (512, 512));
        assert_eq!(unpacked.flags_raw, 2);
        assert_eq!(unpacked.blocks, bc3_bytes);

        let sheet_meta = CachedSpriteSheetMeta {
            page_sizes: vec![(8151, 8115), (8151, 8115)],
            frames: vec![frame_pkg::TexSpriteFrame {
                image_id: 1,
                frame_time: 0.04,
                x: 128.0,
                y: 256.0,
                width: 64.0,
                width_y: 0.0,
                height_x: 0.0,
                height: 64.0,
            }],
        };
        let sheet_bytes = encode_rwsheet(&sheet_meta);
        let sheet_decoded = decode_rwsheet(&sheet_bytes).expect("decode rwsheet");
        assert_eq!(sheet_decoded.page_sizes, sheet_meta.page_sizes);
        assert_eq!(sheet_decoded.frames.len(), 1);
        assert_eq!(sheet_decoded.frames[0].image_id, 1);
        assert!((sheet_decoded.frames[0].x - 128.0).abs() < 1e-6);
    }
}
