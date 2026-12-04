//! X4: Foundations `.xmf` (XUMF v3) binary mesh parser.
//!
//! Decodes Egosoft XUMF version 3 meshes into flat Left-Handed Y-up triangle
//! meshes (`ModelMesh`) with exact recomputed AABBs and strict safety bounds
//! against malformed or oversized modded assets.

use std::io::Read;

use flate2::read::ZlibDecoder;
use glam::Vec3;

const XUMF_MAGIC: &[u8; 4] = b"XUMF";
const XUMF_VERSION: u8 = 3;

const MIN_HEADER_SIZE: usize = 0x1A;
const MIN_DESC_SIZE: usize = 0x38;
const V3_DESC_SIZE: usize = 0xBC;
const MAX_VERTEX_ELEMENTS: usize = 16;

const BUFFER_TYPE_INDEX: u32 = 30;
const INDEX_FORMAT_U16: u32 = 30;
const INDEX_FORMAT_U32: u32 = 31;

const PRIMITIVE_TRIANGLELIST: u32 = 4;
const PRIMITIVE_TRIANGLESTRIP: u32 = 5;

const USAGE_POSITION: u8 = 0;
const USAGE_NORMAL: u8 = 3;
const USAGE_PSIZE: u8 = 4;
const USAGE_TEXCOORD: u8 = 5;
const USAGE_TANGENT: u8 = 6;
const USAGE_BINORMAL: u8 = 7;
const USAGE_COLOR: u8 = 10;

const DECLTYPE_FLOAT1: u32 = 0;
const DECLTYPE_FLOAT2: u32 = 1;
const DECLTYPE_FLOAT3: u32 = 2;
const DECLTYPE_FLOAT4: u32 = 3;
const DECLTYPE_D3DCOLOR: u32 = 4;
const DECLTYPE_UBYTE4: u32 = 5;
const DECLTYPE_SHORT2: u32 = 6;
const DECLTYPE_SHORT4: u32 = 7;
const DECLTYPE_UBYTE4N: u32 = 8;
const DECLTYPE_SHORT2N: u32 = 9;
const DECLTYPE_SHORT4N: u32 = 10;
const DECLTYPE_USHORT2N: u32 = 11;
const DECLTYPE_USHORT4N: u32 = 12;
const DECLTYPE_UDEC3: u32 = 13;
const DECLTYPE_DEC3N: u32 = 14;
const DECLTYPE_FLOAT16_2: u32 = 15;
const DECLTYPE_FLOAT16_4: u32 = 16;

/// Safety cap for any single uncompressed vertex/index buffer (64 MiB).
const MAX_UNCOMPRESSED_BUFFER_BYTES: usize = 64 * 1024 * 1024;
/// Safety cap for vertex count per `.xmf` mesh.
const MAX_VERTICES: usize = 500_000;
/// Safety cap for triangle index count per `.xmf` mesh.
const MAX_INDICES: usize = 1_500_000;

/// A single decoded 3D mesh vertex in Left-Handed Y-up space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
}

/// Decoded triangle mesh ready for GPU preview upload.
#[derive(Debug, Clone)]
pub struct ModelMesh {
    pub vertices: Vec<ModelVertex>,
    pub indices: Vec<u32>,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
struct XmfVertexElement {
    decl_type: u32,
    usage: u8,
    usage_index: u8,
}

#[derive(Debug, Clone)]
struct DataBufferDesc {
    buffer_type: u32,
    data_offset: u32,
    compressed: u32,
    format: u32,
    compressed_data_size: u32,
    item_size: u32,
    total_items: usize,
    uncompressed_size: usize,
    elements: Vec<XmfVertexElement>,
}

#[inline]
fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| format!("unexpected EOF reading u16 at offset {offset}"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_i16_le(bytes: &[u8], offset: usize) -> Result<i16, String> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| format!("unexpected EOF reading i16 at offset {offset}"))?;
    Ok(i16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| format!("unexpected EOF reading u32 at offset {offset}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_f32_le(bytes: &[u8], offset: usize) -> Result<f32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| format!("unexpected EOF reading f32 at offset {offset}"))?;
    Ok(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Pure-Rust IEEE-754 binary16 to `f32` conversion handling zero, subnormals,
/// normals, infinities, and NaNs.
#[inline]
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = (bits >> 10) & 0x1F;
    let frac = (bits & 0x03FF) as u32;

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal: (-1)^sign * 2^-14 * (frac / 2^10)
        let mut mantissa = frac;
        let mut f32_exp: u32 = 127 - 14;
        while (mantissa & 0x0400) == 0 {
            mantissa <<= 1;
            f32_exp -= 1;
        }
        mantissa &= 0x03FF;
        f32::from_bits(sign | (f32_exp << 23) | (mantissa << 13))
    } else if exp == 31 {
        // Infinity or NaN
        f32::from_bits(sign | 0x7F80_0000 | (frac << 13))
    } else {
        // Normal: bias 15 -> bias 127 (+112)
        let f32_exp = ((exp as u32) + 112) << 23;
        f32::from_bits(sign | f32_exp | (frac << 13))
    }
}

fn decl_type_size(decl_type: u32) -> Result<usize, String> {
    match decl_type {
        DECLTYPE_FLOAT1 => Ok(4),
        DECLTYPE_FLOAT2 => Ok(8),
        DECLTYPE_FLOAT3 => Ok(12),
        DECLTYPE_FLOAT4 => Ok(16),
        DECLTYPE_D3DCOLOR => Ok(4),
        DECLTYPE_UBYTE4 => Ok(4),
        DECLTYPE_SHORT2 => Ok(4),
        DECLTYPE_SHORT4 => Ok(8),
        DECLTYPE_UBYTE4N => Ok(4),
        DECLTYPE_SHORT2N => Ok(4),
        DECLTYPE_SHORT4N => Ok(8),
        DECLTYPE_USHORT2N => Ok(4),
        DECLTYPE_USHORT4N => Ok(8),
        DECLTYPE_UDEC3 => Ok(4),
        DECLTYPE_DEC3N => Ok(4),
        DECLTYPE_FLOAT16_2 => Ok(4),
        DECLTYPE_FLOAT16_4 => Ok(8),
        other => Err(format!("unsupported D3DDECLTYPE {other}")),
    }
}

fn decode_vec3_attr(slice: &[u8], decl_type: u32, is_normal: bool) -> Result<[f32; 3], String> {
    match decl_type {
        DECLTYPE_FLOAT3 | DECLTYPE_FLOAT4 => Ok([
            read_f32_le(slice, 0)?,
            read_f32_le(slice, 4)?,
            read_f32_le(slice, 8)?,
        ]),
        DECLTYPE_D3DCOLOR => {
            // Direct3D D3DCOLOR memory layout is BGRA ([z, y, x, w]).
            if slice.len() < 4 {
                return Err("truncated D3DCOLOR attribute".to_string());
            }
            let x = slice[2] as f32 / 255.0;
            let y = slice[1] as f32 / 255.0;
            let z = slice[0] as f32 / 255.0;
            if is_normal {
                Ok([x * 2.0 - 1.0, y * 2.0 - 1.0, z * 2.0 - 1.0])
            } else {
                Ok([x, y, z])
            }
        }
        DECLTYPE_UBYTE4N => {
            if slice.len() < 4 {
                return Err("truncated UBYTE4N attribute".to_string());
            }
            let x = slice[0] as f32 / 255.0;
            let y = slice[1] as f32 / 255.0;
            let z = slice[2] as f32 / 255.0;
            if is_normal {
                Ok([x * 2.0 - 1.0, y * 2.0 - 1.0, z * 2.0 - 1.0])
            } else {
                Ok([x, y, z])
            }
        }
        DECLTYPE_SHORT4N => {
            let x = (read_i16_le(slice, 0)? as f32 / 32767.0).clamp(-1.0, 1.0);
            let y = (read_i16_le(slice, 2)? as f32 / 32767.0).clamp(-1.0, 1.0);
            let z = (read_i16_le(slice, 4)? as f32 / 32767.0).clamp(-1.0, 1.0);
            Ok([x, y, z])
        }
        DECLTYPE_USHORT4N => {
            let x = read_u16_le(slice, 0)? as f32 / 65535.0;
            let y = read_u16_le(slice, 2)? as f32 / 65535.0;
            let z = read_u16_le(slice, 4)? as f32 / 65535.0;
            if is_normal {
                Ok([x * 2.0 - 1.0, y * 2.0 - 1.0, z * 2.0 - 1.0])
            } else {
                Ok([x, y, z])
            }
        }
        DECLTYPE_DEC3N => {
            let raw = read_u32_le(slice, 0)?;
            let sx = (((raw << 22) as i32 >> 22) as f32 / 511.0).clamp(-1.0, 1.0);
            let sy = (((raw << 12) as i32 >> 22) as f32 / 511.0).clamp(-1.0, 1.0);
            let sz = (((raw << 2) as i32 >> 22) as f32 / 511.0).clamp(-1.0, 1.0);
            Ok([sx, sy, sz])
        }
        DECLTYPE_FLOAT16_4 => Ok([
            f16_to_f32(read_u16_le(slice, 0)?),
            f16_to_f32(read_u16_le(slice, 2)?),
            f16_to_f32(read_u16_le(slice, 4)?),
        ]),
        other => Err(format!(
            "unsupported D3DDECLTYPE {other} for vec3 attribute"
        )),
    }
}

fn read_buffer_bytes(
    file_bytes: &[u8],
    data_section_start: usize,
    desc: &DataBufferDesc,
) -> Result<Vec<u8>, String> {
    let start = data_section_start
        .checked_add(desc.data_offset as usize)
        .ok_or_else(|| "buffer data_offset overflow".to_string())?;
    let end = start
        .checked_add(desc.compressed_data_size as usize)
        .ok_or_else(|| "buffer compressed_data_size overflow".to_string())?;
    let stored = file_bytes
        .get(start..end)
        .ok_or_else(|| "buffer payload extends past EOF".to_string())?;

    if desc.compressed == 0 {
        if stored.len() < desc.uncompressed_size {
            return Err(format!(
                "uncompressed buffer too short: {} < {}",
                stored.len(),
                desc.uncompressed_size
            ));
        }
        Ok(stored[..desc.uncompressed_size].to_vec())
    } else {
        // Guard against zip bombs by capping reads to uncompressed_size + 1 bytes.
        let cap_limit = (desc.uncompressed_size as u64).saturating_add(1);
        let mut decoder = ZlibDecoder::new(stored).take(cap_limit);
        let mut out = Vec::with_capacity(desc.uncompressed_size);
        decoder
            .read_to_end(&mut out)
            .map_err(|e| format!("zlib decompression failed: {e}"))?;
        if out.len() != desc.uncompressed_size {
            return Err(format!(
                "decompressed buffer size mismatch: got {}, expected {}",
                out.len(),
                desc.uncompressed_size
            ));
        }
        Ok(out)
    }
}

/// Compute area-weighted smooth vertex normals from a Left-Handed triangle list.
fn compute_smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut accum = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let p0 = Vec3::from_array(positions[i0]);
        let p1 = Vec3::from_array(positions[i1]);
        let p2 = Vec3::from_array(positions[i2]);
        let face_normal = (p1 - p0).cross(p2 - p0);
        if face_normal.is_finite() {
            accum[i0] += face_normal;
            accum[i1] += face_normal;
            accum[i2] += face_normal;
        }
    }
    accum
        .into_iter()
        .map(|n| {
            let unit = n.normalize_or_zero();
            if unit.length_squared() > 0.0 {
                unit.to_array()
            } else {
                [0.0, 1.0, 0.0]
            }
        })
        .collect()
}

/// Compute exact axis-aligned bounding box from vertex positions.
pub(crate) fn compute_bounds(vertices: &[ModelVertex]) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for v in vertices {
        for axis in 0..3 {
            if v.pos[axis] < min[axis] {
                min[axis] = v.pos[axis];
            }
            if v.pos[axis] > max[axis] {
                max[axis] = v.pos[axis];
            }
        }
    }
    (min, max)
}

#[derive(Debug, Clone)]
struct XmfMaterial {
    first_index: usize,
    num_indices: usize,
    name_lc: String,
}

/// Returns true when an embedded XMF material name belongs to a non-solid
/// volumetric/billboard FX, exhaust plume, lightcone, HUD overlay, or floating
/// decal that would otherwise render as solid opaque triangles in the untextured
/// 3D preview.
pub(crate) fn is_xmf_excluded_fx_material(mat_lc: &str) -> bool {
    // Engine exhaust & RCS thruster plumes
    if mat_lc.contains("thruster")
        || mat_lc.contains("engine_fx")
        || mat_lc.contains("enginefx")
        || mat_lc.contains("exhaust")
        || mat_lc.contains("afterburner")
    {
        return true;
    }
    // Volumetric headlight cones & flares
    if mat_lc.contains("lightcone") || mat_lc.contains("light_cone") {
        return true;
    }
    // Transparent HUD/screen/window trim overlays (keep actual cockpit glass
    // geometry such as `cockpitglassoutside` / `cockpitglassinside` so canopies
    // render solidly alongside hull parts instead of leaving holes).
    if mat_lc.contains("hudframework")
        || mat_lc.contains("screeneffect")
        || mat_lc.contains("windowtrim")
        || mat_lc.contains("modetrim")
        || mat_lc.contains("chair_ui")
    {
        return true;
    }
    // Floating decal / logo / tailnumber quads
    if mat_lc.contains("decal")
        || mat_lc.contains("tailnumber")
        || mat_lc.contains("paint_logo")
        || mat_lc.contains("paint_idcode")
        || mat_lc.contains("pnt_p2_logo")
        || mat_lc.contains("pnt_p2_tailnumber")
    {
        return true;
    }
    false
}

fn parse_xmf_materials(
    bytes: &[u8],
    desc_table_end: usize,
    num_materials: usize,
    material_size: usize,
) -> Vec<XmfMaterial> {
    if num_materials == 0 || material_size < 12 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(num_materials);
    for m in 0..num_materials {
        let base = desc_table_end + m * material_size;
        let Ok(first_index) = read_u32_le(bytes, base) else {
            break;
        };
        let Ok(num_indices) = read_u32_le(bytes, base + 4) else {
            break;
        };
        let name_slice = &bytes[base + 8..base + material_size];
        let nul_pos = name_slice
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(name_slice.len());
        let name_lc = String::from_utf8_lossy(&name_slice[..nul_pos])
            .trim()
            .to_ascii_lowercase();
        out.push(XmfMaterial {
            first_index: first_index as usize,
            num_indices: num_indices as usize,
            name_lc,
        });
    }
    out
}

/// Compact vertices and remap indices so unused vertices from stripped material
/// ranges do not inflate memory or skew the recomputed AABB.
fn compact_mesh_vertices(
    positions: Vec<[f32; 3]>,
    normals: Option<Vec<[f32; 3]>>,
    indices: &mut [u32],
) -> (Vec<[f32; 3]>, Option<Vec<[f32; 3]>>) {
    let mut remap = vec![u32::MAX; positions.len()];
    let mut new_positions = Vec::new();
    let mut new_normals = normals.as_ref().map(|_| Vec::new());

    for idx in indices.iter_mut() {
        let old = *idx as usize;
        let mapped = if remap[old] == u32::MAX {
            let next = new_positions.len() as u32;
            remap[old] = next;
            new_positions.push(positions[old]);
            if let (Some(src_n), Some(dst_n)) = (normals.as_ref(), new_normals.as_mut()) {
                dst_n.push(src_n[old]);
            }
            next
        } else {
            remap[old]
        };
        *idx = mapped;
    }

    (new_positions, new_normals)
}

/// Parse an X4: Foundations `.xmf` (XUMF v3) binary buffer into a [`ModelMesh`].
pub fn parse_xmf(bytes: &[u8]) -> Result<ModelMesh, String> {
    parse_xmf_filtered(bytes, false)
}

/// Parse an X4: Foundations `.xmf` (XUMF v3) binary buffer into a [`ModelMesh`],
/// optionally stripping index ranges belonging to non-solid FX/exhaust/lightcone/
/// decal/HUD materials recorded in the XMF material table.
pub fn parse_xmf_filtered(bytes: &[u8], strip_fx_materials: bool) -> Result<ModelMesh, String> {
    if bytes.len() < MIN_HEADER_SIZE {
        return Err(format!("XMF too small for header ({} bytes)", bytes.len()));
    }
    if &bytes[0..4] != XUMF_MAGIC {
        return Err("invalid XMF magic (expected XUMF)".to_string());
    }
    let version = bytes[0x04];
    if version != XUMF_VERSION {
        return Err(format!("unsupported XMF version {version} (expected 3)"));
    }
    let is_big_endian = bytes[0x05];
    if is_big_endian != 0 {
        return Err("big-endian XMF files are not supported".to_string());
    }

    let size_of_header = bytes[0x06] as usize;
    if size_of_header < MIN_HEADER_SIZE || size_of_header > bytes.len() {
        return Err(format!("invalid XMF header size {size_of_header}"));
    }

    let num_data_buffers = bytes[0x08] as usize;
    let data_buffer_desc_size = bytes[0x09] as usize;
    let num_materials = bytes[0x0A] as usize;
    let material_size = bytes[0x0B] as usize;
    let right_hand = bytes[0x0D];
    let primitive_type = read_u32_le(bytes, 0x16)?;

    if primitive_type != PRIMITIVE_TRIANGLELIST && primitive_type != PRIMITIVE_TRIANGLESTRIP {
        return Err(format!("unsupported XMF primitive type {primitive_type}"));
    }
    if num_data_buffers == 0 {
        return Err("XMF contains zero data buffers".to_string());
    }
    if data_buffer_desc_size < MIN_DESC_SIZE {
        return Err(format!(
            "invalid XMF data_buffer_desc_size {data_buffer_desc_size} (min {MIN_DESC_SIZE})"
        ));
    }

    let desc_table_bytes = num_data_buffers
        .checked_mul(data_buffer_desc_size)
        .ok_or_else(|| "descriptor table size overflow".to_string())?;
    let materials_bytes = num_materials
        .checked_mul(material_size)
        .ok_or_else(|| "material table size overflow".to_string())?;
    let desc_table_end = size_of_header
        .checked_add(desc_table_bytes)
        .ok_or_else(|| "descriptor table end overflow".to_string())?;
    let data_section_start = desc_table_end
        .checked_add(materials_bytes)
        .ok_or_else(|| "data_section_start overflow".to_string())?;

    if data_section_start > bytes.len() {
        return Err("XMF header/descriptors/materials extend past EOF".to_string());
    }

    // Parse all DataBufferDesc entries.
    let mut descs = Vec::with_capacity(num_data_buffers);
    for idx in 0..num_data_buffers {
        let base = size_of_header + idx * data_buffer_desc_size;
        let d = &bytes[base..base + data_buffer_desc_size];

        let buffer_type = read_u32_le(d, 0x00)?;
        let usage_index = read_u32_le(d, 0x04)?;
        let data_offset = read_u32_le(d, 0x08)?;
        let compressed = read_u32_le(d, 0x0C)?;
        let format = read_u32_le(d, 0x14)?;
        let compressed_data_size = read_u32_le(d, 0x18)?;
        let num_items_per_section = read_u32_le(d, 0x1C)?;
        let item_size = read_u32_le(d, 0x20)?;
        let num_sections = read_u32_le(d, 0x24)?;

        let total_items_u64 = (num_sections as u64)
            .checked_mul(num_items_per_section as u64)
            .ok_or_else(|| "buffer item count overflow".to_string())?;
        let total_items = usize::try_from(total_items_u64)
            .map_err(|_| "buffer item count exceeds platform usize".to_string())?;
        let uncompressed_size_u64 = total_items_u64
            .checked_mul(item_size as u64)
            .ok_or_else(|| "buffer uncompressed size overflow".to_string())?;
        let uncompressed_size = usize::try_from(uncompressed_size_u64)
            .map_err(|_| "buffer uncompressed size exceeds platform usize".to_string())?;

        if uncompressed_size > MAX_UNCOMPRESSED_BUFFER_BYTES {
            return Err(format!(
                "XMF buffer exceeds 64 MiB safety cap ({uncompressed_size} bytes)"
            ));
        }

        // Validate payload slice fits in file even for buffers we may skip decoding.
        let payload_end = data_section_start
            .checked_add(data_offset as usize)
            .and_then(|s| s.checked_add(compressed_data_size as usize))
            .ok_or_else(|| "buffer payload range overflow".to_string())?;
        if payload_end > bytes.len() {
            return Err(format!("XMF buffer #{idx} payload extends past EOF"));
        }

        let mut elements = Vec::new();
        if buffer_type != BUFFER_TYPE_INDEX {
            if data_buffer_desc_size >= V3_DESC_SIZE {
                let num_vertex_elements = read_u32_le(d, 0x38)? as usize;
                if num_vertex_elements > MAX_VERTEX_ELEMENTS {
                    return Err(format!(
                        "XMF buffer #{idx} has invalid num_vertex_elements {num_vertex_elements}"
                    ));
                }
                for e_idx in 0..num_vertex_elements {
                    let e_off = 0x3C + e_idx * 8;
                    let decl_type = read_u32_le(d, e_off)?;
                    let usage = d[e_off + 4];
                    let elem_usage_index = d[e_off + 5];
                    elements.push(XmfVertexElement {
                        decl_type,
                        usage,
                        usage_index: elem_usage_index,
                    });
                }
            }

            // Single-attribute normalization for split-stream and 56-byte legacy descriptors.
            if elements.is_empty() {
                let usage = match buffer_type {
                    0 | 1 => USAGE_POSITION,
                    2 | 3 => USAGE_NORMAL,
                    4 => USAGE_TANGENT,
                    5 => USAGE_BINORMAL,
                    8 => USAGE_COLOR,
                    20 => USAGE_PSIZE,
                    _ => USAGE_TEXCOORD,
                };
                elements.push(XmfVertexElement {
                    decl_type: format,
                    usage,
                    usage_index: usage_index as u8,
                });
            }
        }

        descs.push(DataBufferDesc {
            buffer_type,
            data_offset,
            compressed,
            format,
            compressed_data_size,
            item_size,
            total_items,
            uncompressed_size,
            elements,
        });
    }

    // Decode vertex streams (POSITION and optional NORMAL across one or more vertex buffers).
    let mut vertex_count: Option<usize> = None;
    let mut positions: Option<Vec<[f32; 3]>> = None;
    let mut normals: Option<Vec<[f32; 3]>> = None;

    for desc in &descs {
        if desc.buffer_type >= BUFFER_TYPE_INDEX {
            continue;
        }
        if desc.total_items == 0 {
            continue;
        }
        if desc.total_items > MAX_VERTICES {
            return Err(format!(
                "XMF vertex count {} exceeds safety cap {MAX_VERTICES}",
                desc.total_items
            ));
        }

        let stride = desc.item_size as usize;
        if stride == 0 {
            return Err("XMF vertex buffer has zero item_size".to_string());
        }

        // Locate POSITION (usage 0, index 0) and NORMAL (usage 3, index 0) offsets.
        let mut pos_attr: Option<(usize, u32)> = None;
        let mut norm_attr: Option<(usize, u32)> = None;
        let mut elem_offset: usize = 0;

        for elem in &desc.elements {
            let elem_size = decl_type_size(elem.decl_type)?;
            let elem_end = elem_offset
                .checked_add(elem_size)
                .ok_or_else(|| "vertex element offset overflow".to_string())?;
            if elem_end > stride {
                return Err(format!(
                    "vertex element exceeds item_size stride ({elem_end} > {stride})"
                ));
            }
            if elem.usage == USAGE_POSITION && elem.usage_index == 0 && pos_attr.is_none() {
                pos_attr = Some((elem_offset, elem.decl_type));
            } else if elem.usage == USAGE_NORMAL && elem.usage_index == 0 && norm_attr.is_none() {
                norm_attr = Some((elem_offset, elem.decl_type));
            }
            elem_offset = elem_end;
        }

        if pos_attr.is_none() && norm_attr.is_none() {
            continue;
        }

        if let Some(prev_count) = vertex_count {
            if prev_count != desc.total_items {
                return Err(format!(
                    "mismatched vertex counts across XMF buffers ({prev_count} vs {})",
                    desc.total_items
                ));
            }
        } else {
            vertex_count = Some(desc.total_items);
        }

        let buf = read_buffer_bytes(bytes, data_section_start, desc)?;
        let count = desc.total_items;

        if let Some((attr_off, decl_type)) = pos_attr {
            let mut decoded = Vec::with_capacity(count);
            for v in 0..count {
                let start = v * stride + attr_off;
                let p = decode_vec3_attr(&buf[start..], decl_type, false)?;
                if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
                    return Err(format!("non-finite vertex position at vertex {v}"));
                }
                decoded.push(p);
            }
            positions = Some(decoded);
        }

        if let Some((attr_off, decl_type)) = norm_attr {
            let mut decoded = Vec::with_capacity(count);
            for v in 0..count {
                let start = v * stride + attr_off;
                let raw_n = decode_vec3_attr(&buf[start..], decl_type, true)?;
                let n = Vec3::from_array(raw_n);
                let unit = if n.is_finite() {
                    n.normalize_or_zero()
                } else {
                    Vec3::ZERO
                };
                decoded.push(unit.to_array());
            }
            normals = Some(decoded);
        }
    }

    let mut positions = positions.ok_or_else(|| "XMF contains no POSITION stream".to_string())?;
    let v_count = positions.len();
    if v_count == 0 {
        return Err("XMF contains zero vertices".to_string());
    }

    // Decode index buffer (`buffer_type == 30`).
    let idx_desc = descs
        .iter()
        .find(|d| d.buffer_type == BUFFER_TYPE_INDEX)
        .ok_or_else(|| "XMF contains no index buffer".to_string())?;

    if idx_desc.total_items == 0 {
        return Err("XMF index buffer is empty".to_string());
    }
    if idx_desc.total_items > MAX_INDICES {
        return Err(format!(
            "XMF index count {} exceeds safety cap {MAX_INDICES}",
            idx_desc.total_items
        ));
    }

    let idx_buf = read_buffer_bytes(bytes, data_section_start, idx_desc)?;
    let mut raw_indices = Vec::with_capacity(idx_desc.total_items);
    match idx_desc.format {
        INDEX_FORMAT_U16 => {
            if idx_desc.item_size != 2 {
                return Err(format!(
                    "INDEX16 buffer has invalid item_size {}",
                    idx_desc.item_size
                ));
            }
            for i in 0..idx_desc.total_items {
                let idx = read_u16_le(&idx_buf, i * 2)? as u32;
                if (idx as usize) >= v_count {
                    return Err(format!(
                        "XMF index {idx} out of bounds for {v_count} vertices"
                    ));
                }
                raw_indices.push(idx);
            }
        }
        INDEX_FORMAT_U32 => {
            if idx_desc.item_size != 4 {
                return Err(format!(
                    "INDEX32 buffer has invalid item_size {}",
                    idx_desc.item_size
                ));
            }
            for i in 0..idx_desc.total_items {
                let idx = read_u32_le(&idx_buf, i * 4)?;
                if (idx as usize) >= v_count {
                    return Err(format!(
                        "XMF index {idx} out of bounds for {v_count} vertices"
                    ));
                }
                raw_indices.push(idx);
            }
        }
        other => {
            return Err(format!("unsupported XMF index buffer format {other}"));
        }
    }

    // Assemble triangle list from TRIANGLELIST (4) or TRIANGLESTRIP (5),
    // optionally stripping excluded FX/exhaust/lightcone/decal material ranges.
    let mut filtered_indices = false;
    let mut indices = match primitive_type {
        PRIMITIVE_TRIANGLELIST => {
            let tri_count = raw_indices.len() / 3;
            raw_indices.truncate(tri_count * 3);

            if strip_fx_materials {
                let mats = parse_xmf_materials(bytes, desc_table_end, num_materials, material_size);
                let has_excluded = mats
                    .iter()
                    .any(|m| !m.name_lc.is_empty() && is_xmf_excluded_fx_material(&m.name_lc));
                if has_excluded {
                    let all_excluded = mats
                        .iter()
                        .all(|m| !m.name_lc.is_empty() && is_xmf_excluded_fx_material(&m.name_lc));
                    if all_excluded {
                        return Err("XMF contains only excluded FX/decal materials".to_string());
                    }
                    let mut kept = Vec::with_capacity(raw_indices.len());
                    let mut valid_ranges = true;
                    for m in &mats {
                        let Some(end) = m.first_index.checked_add(m.num_indices) else {
                            valid_ranges = false;
                            break;
                        };
                        if end > raw_indices.len() {
                            valid_ranges = false;
                            break;
                        }
                        if m.name_lc.is_empty() || !is_xmf_excluded_fx_material(&m.name_lc) {
                            let aligned_count = (m.num_indices / 3) * 3;
                            kept.extend_from_slice(
                                &raw_indices[m.first_index..m.first_index + aligned_count],
                            );
                        }
                    }
                    if valid_ranges {
                        filtered_indices = kept.len() != raw_indices.len();
                        raw_indices = kept;
                    }
                }
            }

            raw_indices
        }
        PRIMITIVE_TRIANGLESTRIP => {
            if strip_fx_materials {
                let mats = parse_xmf_materials(bytes, desc_table_end, num_materials, material_size);
                if !mats.is_empty()
                    && mats
                        .iter()
                        .all(|m| !m.name_lc.is_empty() && is_xmf_excluded_fx_material(&m.name_lc))
                {
                    return Err("XMF contains only excluded FX/decal materials".to_string());
                }
            }
            if raw_indices.len() < 3 {
                return Err("XMF triangle strip has fewer than 3 indices".to_string());
            }
            let max_tris = raw_indices.len() - 2;
            let mut out = Vec::with_capacity(max_tris.min(MAX_INDICES / 3) * 3);
            for i in 0..max_tris {
                let a = raw_indices[i];
                let b = raw_indices[i + 1];
                let c = raw_indices[i + 2];
                if a == b || b == c || a == c {
                    continue;
                }
                if out.len() + 3 > MAX_INDICES {
                    return Err(format!(
                        "triangulated XMF strip exceeds safety cap {MAX_INDICES} indices"
                    ));
                }
                if i % 2 == 0 {
                    out.push(a);
                    out.push(b);
                    out.push(c);
                } else {
                    out.push(a);
                    out.push(c);
                    out.push(b);
                }
            }
            out
        }
        _ => unreachable!(),
    };

    if indices.is_empty() {
        return Err("XMF produced zero valid triangles".to_string());
    }

    if filtered_indices {
        let (compacted_pos, compacted_norm) =
            compact_mesh_vertices(positions, normals, &mut indices);
        positions = compacted_pos;
        normals = compacted_norm;
    }

    // Preserve Left-Handed Y-up when `right_hand == 0`; convert if `right_hand != 0`.
    if right_hand != 0 {
        for p in &mut positions {
            p[0] = -p[0];
        }
        if let Some(ref mut norms) = normals {
            for n in norms.iter_mut() {
                n[0] = -n[0];
            }
        }
        for tri in indices.as_chunks_mut::<3>().0 {
            tri.swap(1, 2);
        }
    }

    let final_normals = match normals {
        Some(n) => n,
        None => compute_smooth_normals(&positions, &indices),
    };

    let vertices: Vec<ModelVertex> = positions
        .into_iter()
        .zip(final_normals)
        .map(|(pos, normal)| ModelVertex { pos, normal })
        .collect();

    let (bounds_min, bounds_max) = compute_bounds(&vertices);

    Ok(ModelMesh {
        vertices,
        indices,
        bounds_min,
        bounds_max,
    })
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    pub struct SynthElement {
        pub decl_type: u32,
        pub usage: u8,
        pub usage_index: u8,
    }

    pub struct SynthBuffer {
        pub buffer_type: u32,
        pub usage_index: u32,
        pub compressed: bool,
        pub format: u32,
        pub num_items: u32,
        pub item_size: u32,
        pub num_sections: u32,
        pub elements: Vec<SynthElement>,
        pub raw_data: Vec<u8>,
    }

    pub struct SynthXmfOptions {
        pub version: u8,
        pub is_big_endian: u8,
        pub desc_size: u8,
        pub num_materials: u8,
        pub material_size: u8,
        pub right_hand: u8,
        pub primitive_type: u32,
    }

    impl Default for SynthXmfOptions {
        fn default() -> Self {
            Self {
                version: 3,
                is_big_endian: 0,
                desc_size: 0xBC,
                num_materials: 1,
                material_size: 0x88,
                right_hand: 0,
                primitive_type: 4,
            }
        }
    }

    pub fn build_synthetic_xmf(opts: &SynthXmfOptions, buffers: &[SynthBuffer]) -> Vec<u8> {
        let mut out = Vec::new();

        // Header (0x40 = 64 bytes)
        let mut header = [0u8; 0x40];
        header[0..4].copy_from_slice(b"XUMF");
        header[0x04] = opts.version;
        header[0x05] = opts.is_big_endian;
        header[0x06] = 0x40;
        header[0x08] = buffers.len() as u8;
        header[0x09] = opts.desc_size;
        header[0x0A] = opts.num_materials;
        header[0x0B] = opts.material_size;
        header[0x0D] = opts.right_hand;
        header[0x16..0x1A].copy_from_slice(&opts.primitive_type.to_le_bytes());
        out.extend_from_slice(&header);

        // Prepare payloads & compute data_offsets relative to data_section_start
        let mut payloads: Vec<(u32, Vec<u8>)> = Vec::with_capacity(buffers.len());
        let mut cur_offset: u32 = 0;
        for b in buffers {
            let stored = if b.compressed {
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
                enc.write_all(&b.raw_data).unwrap();
                enc.finish().unwrap()
            } else {
                b.raw_data.clone()
            };
            payloads.push((cur_offset, stored));
            cur_offset += payloads.last().unwrap().1.len() as u32;
        }

        // Write descriptors
        let desc_stride = opts.desc_size as usize;
        for (b, (data_offset, stored)) in buffers.iter().zip(&payloads) {
            let mut desc = vec![0u8; desc_stride];
            desc[0x00..0x04].copy_from_slice(&b.buffer_type.to_le_bytes());
            desc[0x04..0x08].copy_from_slice(&b.usage_index.to_le_bytes());
            desc[0x08..0x0C].copy_from_slice(&data_offset.to_le_bytes());
            let comp_flag: u32 = if b.compressed { 1 } else { 0 };
            desc[0x0C..0x10].copy_from_slice(&comp_flag.to_le_bytes());
            desc[0x14..0x18].copy_from_slice(&b.format.to_le_bytes());
            desc[0x18..0x1C].copy_from_slice(&(stored.len() as u32).to_le_bytes());
            desc[0x1C..0x20].copy_from_slice(&b.num_items.to_le_bytes());
            desc[0x20..0x24].copy_from_slice(&b.item_size.to_le_bytes());
            desc[0x24..0x28].copy_from_slice(&b.num_sections.to_le_bytes());

            if desc_stride >= 0xBC {
                desc[0x38..0x3C].copy_from_slice(&(b.elements.len() as u32).to_le_bytes());
                for (i, el) in b.elements.iter().enumerate() {
                    let eo = 0x3C + i * 8;
                    desc[eo..eo + 4].copy_from_slice(&el.decl_type.to_le_bytes());
                    desc[eo + 4] = el.usage;
                    desc[eo + 5] = el.usage_index;
                }
            }
            out.extend_from_slice(&desc);
        }

        // Write dummy material records
        let mat_total = (opts.num_materials as usize) * (opts.material_size as usize);
        out.extend(std::iter::repeat_n(0u8, mat_total));

        // Write data section
        for (_, stored) in payloads {
            out.extend_from_slice(&stored);
        }

        out
    }

    pub fn build_simple_triangle_xmf(positions: [[f32; 3]; 3], compressed: bool) -> Vec<u8> {
        let mut vb = Vec::new();
        for p in positions {
            for c in p {
                vb.extend_from_slice(&c.to_le_bytes());
            }
            // D3DCOLOR BGRA normal pointing +Y: (x=0, y=1, z=0) -> R=128, G=255, B=128 -> [B, G, R, A]
            vb.extend_from_slice(&[128u8, 255, 128, 255]);
        }
        let mut ib = Vec::new();
        for idx in [0u16, 1, 2] {
            ib.extend_from_slice(&idx.to_le_bytes());
        }

        build_synthetic_xmf(
            &SynthXmfOptions::default(),
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed,
                    format: 32,
                    num_items: 3,
                    item_size: 16,
                    num_sections: 1,
                    elements: vec![
                        SynthElement {
                            decl_type: 2, // FLOAT3
                            usage: 0,     // POSITION
                            usage_index: 0,
                        },
                        SynthElement {
                            decl_type: 4, // D3DCOLOR
                            usage: 3,     // NORMAL
                            usage_index: 0,
                        },
                    ],
                    raw_data: vb,
                },
                SynthBuffer {
                    buffer_type: 30,
                    usage_index: 0,
                    compressed,
                    format: 30, // INDEX16
                    num_items: 3,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib,
                },
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::*;
    use super::*;

    fn f32_to_f16(val: f32) -> u16 {
        let bits = val.to_bits();
        let sign = ((bits >> 16) & 0x8000) as u16;
        let exp = ((bits >> 23) & 0xFF) as i32;
        let frac = bits & 0x007F_FFFF;

        if exp == 0 {
            return sign;
        }
        if exp == 255 {
            return sign | 0x7C00 | ((frac >> 13) as u16);
        }
        let new_exp = exp - 127 + 15;
        if new_exp >= 31 {
            return sign | 0x7C00;
        }
        if new_exp <= 0 {
            if new_exp < -10 {
                return sign;
            }
            let mant = (frac | 0x0080_0000) >> (1 - new_exp + 13);
            return sign | (mant as u16);
        }
        sign | ((new_exp as u16) << 10) | ((frac >> 13) as u16)
    }

    fn pack_dec3n(x: f32, y: f32, z: f32) -> u32 {
        let q = |v: f32| -> u32 { ((v.clamp(-1.0, 1.0) * 511.0).round() as i32 & 0x3FF) as u32 };
        q(x) | (q(y) << 10) | (q(z) << 20)
    }

    #[test]
    fn f16_to_f32_handles_zero_subnormals_normals_inf_nan() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!(f16_to_f32(0x8000).is_sign_negative() && f16_to_f32(0x8000) == 0.0);
        assert!((f16_to_f32(0x3C00) - 1.0).abs() < 1e-6);
        assert!((f16_to_f32(0xC000) - (-2.0)).abs() < 1e-6);
        assert!((f16_to_f32(0x3E00) - 1.5).abs() < 1e-6);
        // Smallest subnormal = 2^-24
        let smallest_sub = f16_to_f32(0x0001);
        assert!((smallest_sub - 2.0f32.powi(-24)).abs() < 1e-12);
        // Largest subnormal = 1023 * 2^-24
        let largest_sub = f16_to_f32(0x03FF);
        assert!((largest_sub - 1023.0 * 2.0f32.powi(-24)).abs() < 1e-10);
        // Infinities and NaN
        assert!(f16_to_f32(0x7C00).is_infinite() && f16_to_f32(0x7C00).is_sign_positive());
        assert!(f16_to_f32(0xFC00).is_infinite() && f16_to_f32(0xFC00).is_sign_negative());
        assert!(f16_to_f32(0x7E00).is_nan());
    }

    #[test]
    fn parses_uncompressed_and_zlib_float3_d3dcolor_u16() {
        for compressed in [false, true] {
            let mut vb = Vec::new();
            let verts = [
                ([1.0f32, 2.0, 3.0], [0u8, 128, 255, 255]), // BGRA -> x=+1, y~0, z=-1
                ([-2.0, 0.0, 4.0], [255, 128, 128, 255]),   // BGRA -> x~0, y~0, z=+1
                ([0.0, -3.0, 1.0], [128, 255, 128, 255]),   // BGRA -> x~0, y=+1, z~0
            ];
            for (p, bgra) in verts {
                for c in p {
                    vb.extend_from_slice(&c.to_le_bytes());
                }
                vb.extend_from_slice(&bgra);
            }
            let mut ib = Vec::new();
            for i in [0u16, 1, 2] {
                ib.extend_from_slice(&i.to_le_bytes());
            }

            let raw = build_synthetic_xmf(
                &SynthXmfOptions::default(),
                &[
                    SynthBuffer {
                        buffer_type: 0,
                        usage_index: 0,
                        compressed,
                        format: 32,
                        num_items: 3,
                        item_size: 16,
                        num_sections: 1,
                        elements: vec![
                            SynthElement {
                                decl_type: DECLTYPE_FLOAT3,
                                usage: USAGE_POSITION,
                                usage_index: 0,
                            },
                            SynthElement {
                                decl_type: DECLTYPE_D3DCOLOR,
                                usage: USAGE_NORMAL,
                                usage_index: 0,
                            },
                        ],
                        raw_data: vb,
                    },
                    SynthBuffer {
                        buffer_type: BUFFER_TYPE_INDEX,
                        usage_index: 0,
                        compressed,
                        format: INDEX_FORMAT_U16,
                        num_items: 3,
                        item_size: 2,
                        num_sections: 1,
                        elements: Vec::new(),
                        raw_data: ib,
                    },
                ],
            );

            let mesh = parse_xmf(&raw).unwrap();
            assert_eq!(mesh.vertices.len(), 3);
            assert_eq!(mesh.indices, vec![0, 1, 2]);
            // Left-Handed preserved (no X flip when right_hand == 0).
            assert_eq!(mesh.vertices[0].pos, [1.0, 2.0, 3.0]);
            assert_eq!(mesh.vertices[1].pos, [-2.0, 0.0, 4.0]);
            assert_eq!(mesh.bounds_min, [-2.0, -3.0, 1.0]);
            assert_eq!(mesh.bounds_max, [1.0, 2.0, 4.0]);

            // Verify BGRA normal decoding:
            // v0: R=255 (+X), G=128 (~0), B=0 (-Z) -> normalized (+0.707, 0, -0.707)
            assert!(mesh.vertices[0].normal[0] > 0.69);
            assert!(mesh.vertices[0].normal[2] < -0.69);
            // v1: R=128 (~0), G=128 (~0), B=255 (+Z) -> (0, 0, +1)
            assert!(mesh.vertices[1].normal[2] > 0.99);
            // v2: R=128 (~0), G=255 (+Y), B=128 (~0) -> (0, +1, 0)
            assert!(mesh.vertices[2].normal[1] > 0.99);
        }
    }

    #[test]
    fn parses_float16_4_positions_dec3n_normals_and_u32_indices_split_streams() {
        let mut pos_vb = Vec::new();
        for p in [[1.5f32, -0.5, 2.0], [0.0, 3.0, -1.0], [-4.0, 0.0, 0.5]] {
            pos_vb.extend_from_slice(&f32_to_f16(p[0]).to_le_bytes());
            pos_vb.extend_from_slice(&f32_to_f16(p[1]).to_le_bytes());
            pos_vb.extend_from_slice(&f32_to_f16(p[2]).to_le_bytes());
            pos_vb.extend_from_slice(&f32_to_f16(1.0).to_le_bytes());
        }

        let mut norm_vb = Vec::new();
        for n in [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]] {
            norm_vb.extend_from_slice(&pack_dec3n(n[0], n[1], n[2]).to_le_bytes());
        }

        let mut ib = Vec::new();
        for i in [0u32, 1, 2] {
            ib.extend_from_slice(&i.to_le_bytes());
        }

        // Also test 56-byte legacy descriptor stride (`0x38`) with single-attribute normalization!
        let opts = SynthXmfOptions {
            desc_size: 0x38,
            num_materials: 0,
            ..Default::default()
        };
        let raw = build_synthetic_xmf(
            &opts,
            &[
                SynthBuffer {
                    buffer_type: 0, // POSITION
                    usage_index: 0,
                    compressed: true,
                    format: DECLTYPE_FLOAT16_4,
                    num_items: 3,
                    item_size: 8,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: pos_vb,
                },
                SynthBuffer {
                    buffer_type: 2, // NORMAL
                    usage_index: 0,
                    compressed: true,
                    format: DECLTYPE_DEC3N,
                    num_items: 3,
                    item_size: 4,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: norm_vb,
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U32,
                    num_items: 3,
                    item_size: 4,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib,
                },
            ],
        );

        let mesh = parse_xmf(&raw).unwrap();
        assert_eq!(mesh.vertices.len(), 3);
        assert!((mesh.vertices[0].pos[0] - 1.5).abs() < 1e-3);
        assert!((mesh.vertices[0].pos[1] - (-0.5)).abs() < 1e-3);
        assert!((mesh.vertices[0].pos[2] - 2.0).abs() < 1e-3);
        assert!((mesh.vertices[0].normal[0] - 1.0).abs() < 1e-2);
        assert!((mesh.vertices[1].normal[1] - (-1.0)).abs() < 1e-2);
        assert!((mesh.vertices[2].normal[2] - 1.0).abs() < 1e-2);
    }

    #[test]
    fn parses_ubyte4n_short4n_ushort4n_and_missing_normal_fallback() {
        // 1. UBYTE4N normal (RGBA order: [x, y, z, w])
        let mut vb = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for c in p {
                vb.extend_from_slice(&c.to_le_bytes());
            }
            // RGBA: R=255 (+X), G=128 (0), B=128 (0), A=255
            vb.extend_from_slice(&[255u8, 128, 128, 255]);
        }
        let ib: Vec<u8> = [0u16, 1, 2]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();

        let raw = build_synthetic_xmf(
            &SynthXmfOptions::default(),
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed: false,
                    format: 32,
                    num_items: 3,
                    item_size: 16,
                    num_sections: 1,
                    elements: vec![
                        SynthElement {
                            decl_type: DECLTYPE_FLOAT3,
                            usage: USAGE_POSITION,
                            usage_index: 0,
                        },
                        SynthElement {
                            decl_type: DECLTYPE_UBYTE4N,
                            usage: USAGE_NORMAL,
                            usage_index: 0,
                        },
                    ],
                    raw_data: vb,
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U16,
                    num_items: 3,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib.clone(),
                },
            ],
        );
        let mesh = parse_xmf(&raw).unwrap();
        assert!(mesh.vertices[0].normal[0] > 0.99);

        // 2. Missing NORMAL attribute -> smooth area-weighted normal fallback.
        let mut pos_only_vb = Vec::new();
        // Triangle in XY plane: v0=(0,1,0), v1=(1,0,0), v2=(0,0,0) -> (v1-v0)x(v2-v0) = (0,0,-1)
        for p in [[0.0f32, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]] {
            for c in p {
                pos_only_vb.extend_from_slice(&c.to_le_bytes());
            }
        }
        let raw_no_norm = build_synthetic_xmf(
            &SynthXmfOptions::default(),
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed: false,
                    format: 32,
                    num_items: 3,
                    item_size: 12,
                    num_sections: 1,
                    elements: vec![SynthElement {
                        decl_type: DECLTYPE_FLOAT3,
                        usage: USAGE_POSITION,
                        usage_index: 0,
                    }],
                    raw_data: pos_only_vb,
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U16,
                    num_items: 3,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib,
                },
            ],
        );
        let mesh_no_norm = parse_xmf(&raw_no_norm).unwrap();
        for v in &mesh_no_norm.vertices {
            assert!((v.normal[2] - (-1.0)).abs() < 1e-5);
        }

        // 3. Direct check of SHORT4N and USHORT4N decoders.
        let mut short4n_bytes = Vec::new();
        short4n_bytes.extend_from_slice(&0i16.to_le_bytes());
        short4n_bytes.extend_from_slice(&(-32767i16).to_le_bytes());
        short4n_bytes.extend_from_slice(&0i16.to_le_bytes());
        short4n_bytes.extend_from_slice(&0i16.to_le_bytes());
        let s4 = decode_vec3_attr(&short4n_bytes, DECLTYPE_SHORT4N, true).unwrap();
        assert!((s4[1] - (-1.0)).abs() < 1e-5);

        let mut ushort4n_bytes = Vec::new();
        ushort4n_bytes.extend_from_slice(&32768u16.to_le_bytes());
        ushort4n_bytes.extend_from_slice(&32768u16.to_le_bytes());
        ushort4n_bytes.extend_from_slice(&65535u16.to_le_bytes());
        ushort4n_bytes.extend_from_slice(&0u16.to_le_bytes());
        let u4 = decode_vec3_attr(&ushort4n_bytes, DECLTYPE_USHORT4N, true).unwrap();
        assert!((u4[2] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn triangulates_strip_and_flips_right_hand_meshes() {
        let mut vb = Vec::new();
        for p in [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
        ] {
            for c in p {
                vb.extend_from_slice(&c.to_le_bytes());
            }
        }
        // Strip with degenerate restart (0,1,2,3 -> tris (0,1,2) and (1,3,2))
        let ib: Vec<u8> = [0u16, 1, 2, 3]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();

        let opts = SynthXmfOptions {
            primitive_type: PRIMITIVE_TRIANGLESTRIP,
            right_hand: 1,
            ..Default::default()
        };
        let raw = build_synthetic_xmf(
            &opts,
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed: false,
                    format: 32,
                    num_items: 4,
                    item_size: 12,
                    num_sections: 1,
                    elements: vec![SynthElement {
                        decl_type: DECLTYPE_FLOAT3,
                        usage: USAGE_POSITION,
                        usage_index: 0,
                    }],
                    raw_data: vb,
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U16,
                    num_items: 4,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib,
                },
            ],
        );

        let mesh = parse_xmf(&raw).unwrap();
        // right_hand == 1 negates X and flips each triangle's (i1, i2)
        assert_eq!(mesh.vertices[1].pos[0], -1.0);
        assert_eq!(mesh.indices, vec![0, 2, 1, 1, 2, 3]);
    }

    #[test]
    fn rejects_malformed_big_endian_oob_and_oversized_inputs() {
        // Truncated
        assert!(parse_xmf(b"XUMF").is_err());

        // Bad magic
        let mut bad_magic =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], false);
        bad_magic[0] = b'Z';
        assert!(parse_xmf(&bad_magic).is_err());

        // Big endian
        let mut big_end =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], false);
        big_end[0x05] = 1;
        assert!(parse_xmf(&big_end).is_err());

        // Out-of-bounds index (index 99 on 3-vertex mesh)
        let vb: Vec<u8> = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        let bad_ib: Vec<u8> = [0u16, 1, 99]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let oob_raw = build_synthetic_xmf(
            &SynthXmfOptions::default(),
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed: false,
                    format: 32,
                    num_items: 3,
                    item_size: 12,
                    num_sections: 1,
                    elements: vec![SynthElement {
                        decl_type: DECLTYPE_FLOAT3,
                        usage: USAGE_POSITION,
                        usage_index: 0,
                    }],
                    raw_data: vb.clone(),
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U16,
                    num_items: 3,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: bad_ib,
                },
            ],
        );
        assert!(parse_xmf(&oob_raw).is_err());

        // Oversized vertex count (> 500k cap) declared in descriptor
        let mut oversized =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], true);
        // Descriptor 0 starts at 0x40; num_items_per_section is at +0x1C
        let huge_verts: u32 = 600_000;
        oversized[0x40 + 0x1C..0x40 + 0x20].copy_from_slice(&huge_verts.to_le_bytes());
        assert!(parse_xmf(&oversized).is_err());

        // Oversized uncompressed buffer (> 64 MiB cap): 100k items * 1024 B = 100 MB
        let mut huge_buf =
            build_simple_triangle_xmf([[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], true);
        huge_buf[0x40 + 0x1C..0x40 + 0x20].copy_from_slice(&100_000u32.to_le_bytes());
        huge_buf[0x40 + 0x20..0x40 + 0x24].copy_from_slice(&1024u32.to_le_bytes());
        assert!(parse_xmf(&huge_buf).is_err());
    }

    #[test]
    fn parses_float4_short4n_skips_uv_stream_and_handles_multiple_sections() {
        // Interleaved FLOAT4 pos (16B) + FLOAT2 uv (8B) + SHORT4N normal (8B) = 32B stride
        // Split across 2 sections of 2 vertices = 4 vertices total, plus a separate unused UV stream.
        let mut vb = Vec::new();
        for p in [
            [1.0f32, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 3.0],
            [1.0, 1.0, 1.0],
        ] {
            for c in p {
                vb.extend_from_slice(&c.to_le_bytes());
            }
            vb.extend_from_slice(&1.0f32.to_le_bytes()); // w
            vb.extend_from_slice(&0.5f32.to_le_bytes()); // u
            vb.extend_from_slice(&0.5f32.to_le_bytes()); // v
            vb.extend_from_slice(&0i16.to_le_bytes()); // nx
            vb.extend_from_slice(&32767i16.to_le_bytes()); // ny (+1)
            vb.extend_from_slice(&0i16.to_le_bytes()); // nz
            vb.extend_from_slice(&0i16.to_le_bytes()); // nw
        }
        let uv_only_vb = vec![0u8; 4 * 8];
        let ib: Vec<u8> = [0u16, 1, 2, 1, 2, 3]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();

        let opts = SynthXmfOptions {
            num_materials: 2,
            material_size: 0x90, // non-default dynamic material stride
            ..Default::default()
        };
        let raw = build_synthetic_xmf(
            &opts,
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed: true,
                    format: 32,
                    num_items: 2,
                    item_size: 32,
                    num_sections: 2,
                    elements: vec![
                        SynthElement {
                            decl_type: DECLTYPE_FLOAT4,
                            usage: USAGE_POSITION,
                            usage_index: 0,
                        },
                        SynthElement {
                            decl_type: DECLTYPE_FLOAT2,
                            usage: USAGE_TEXCOORD,
                            usage_index: 0,
                        },
                        SynthElement {
                            decl_type: DECLTYPE_SHORT4N,
                            usage: USAGE_NORMAL,
                            usage_index: 0,
                        },
                    ],
                    raw_data: vb,
                },
                SynthBuffer {
                    buffer_type: 6, // TEXCOORD-only stream (skipped cleanly)
                    usage_index: 1,
                    compressed: false,
                    format: DECLTYPE_FLOAT2,
                    num_items: 4,
                    item_size: 8,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: uv_only_vb,
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U16,
                    num_items: 6,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib,
                },
            ],
        );

        let mesh = parse_xmf(&raw).unwrap();
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);
        assert_eq!(mesh.vertices[2].pos, [0.0, 0.0, 3.0]);
        assert!((mesh.vertices[0].normal[1] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn parse_xmf_filtered_strips_fx_materials_and_compacts_bounds() {
        // Two triangles: tri 0 = solid hull near origin; tri 1 = huge thruster cone at z = -100.
        let mut vb = Vec::new();
        for p in [
            [0.0f32, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, -50.0],
            [5.0, 0.0, -100.0],
            [-5.0, 0.0, -100.0],
        ] {
            for f in p {
                vb.extend_from_slice(&f.to_le_bytes());
            }
        }
        let mut ib = Vec::new();
        for i in 0u16..6 {
            ib.extend_from_slice(&i.to_le_bytes());
        }

        let opts = SynthXmfOptions {
            num_materials: 2,
            material_size: 0x88,
            ..Default::default()
        };
        let mut raw = build_synthetic_xmf(
            &opts,
            &[
                SynthBuffer {
                    buffer_type: 0,
                    usage_index: 0,
                    compressed: false,
                    format: DECLTYPE_FLOAT3,
                    num_items: 6,
                    item_size: 12,
                    num_sections: 1,
                    elements: vec![SynthElement {
                        decl_type: DECLTYPE_FLOAT3,
                        usage: USAGE_POSITION,
                        usage_index: 0,
                    }],
                    raw_data: vb,
                },
                SynthBuffer {
                    buffer_type: BUFFER_TYPE_INDEX,
                    usage_index: 0,
                    compressed: false,
                    format: INDEX_FORMAT_U16,
                    num_items: 6,
                    item_size: 2,
                    num_sections: 1,
                    elements: Vec::new(),
                    raw_data: ib,
                },
            ],
        );

        // Populate material table at desc_table_end = 0x40 + 2 * 0xBC.
        let mat_table = 0x40 + 2 * 0xBC;
        // Material 0: solid hull (first_index=0, num_indices=3)
        raw[mat_table..mat_table + 4].copy_from_slice(&0u32.to_le_bytes());
        raw[mat_table + 4..mat_table + 8].copy_from_slice(&3u32.to_le_bytes());
        let hull_name = b"p2generic.gen_p2_hulltexture_01";
        raw[mat_table + 8..mat_table + 8 + hull_name.len()].copy_from_slice(hull_name);
        // Material 1: exhaust thruster plume (first_index=3, num_indices=3)
        let m1 = mat_table + 0x88;
        raw[m1..m1 + 4].copy_from_slice(&3u32.to_le_bytes());
        raw[m1 + 4..m1 + 8].copy_from_slice(&3u32.to_le_bytes());
        let fx_name = b"p2fx.fx_p2_thruster_01";
        raw[m1 + 8..m1 + 8 + fx_name.len()].copy_from_slice(fx_name);

        // Unfiltered parse keeps both triangles and z_min = -100.
        let unfiltered = parse_xmf(&raw).unwrap();
        assert_eq!(unfiltered.indices.len(), 6);
        assert!((unfiltered.bounds_min[2] - (-100.0)).abs() < 1e-4);

        // Filtered parse strips the thruster range, compacts to 3 vertices, and tightens bounds.
        let filtered = parse_xmf_filtered(&raw, true).unwrap();
        assert_eq!(filtered.vertices.len(), 3);
        assert_eq!(filtered.indices.len(), 3);
        assert!((filtered.bounds_min[2] - 0.0).abs() < 1e-4);
        assert!((filtered.bounds_max[0] - 2.0).abs() < 1e-4);

        // If all materials are excluded FX (e.g. lightcone), filtered parse rejects cleanly.
        let lc_name = b"p2fx.fx_p2_lightcones_01_a\0\0\0\0\0";
        raw[mat_table + 8..mat_table + 8 + lc_name.len()].copy_from_slice(lc_name);
        assert!(parse_xmf_filtered(&raw, true).is_err());
    }
}
