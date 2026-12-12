//! Draws egui's output with Direct3D 11 on the shared device, as egui_glow drew
//! it with OpenGL: premultiplied gamma-space colors, the same blending and clip
//! rounding, and textures that are not sRGB.
use crate::gpu::{Context as _, Gpu, GpuError};
use nfm_egui::egui;
use std::{collections::HashMap, sync::Arc};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::s;

// Compiled from shaders/egui.hlsl by build.rs.
const VERTEX_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/egui_vs.cso"));
const PIXEL_SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/egui_ps.cso"));

struct Texture {
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    options: egui::TextureOptions,
}

/// A growable dynamic buffer, refilled each frame.
struct Buffer {
    buffer: ID3D11Buffer,
    capacity: usize,
}

pub(crate) struct Renderer {
    gpu: Arc<Gpu>,
    vertex_shader: ID3D11VertexShader,
    pixel_shader: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    constants: ID3D11Buffer,
    blend: ID3D11BlendState,
    rasterizer: ID3D11RasterizerState,
    samplers: HashMap<egui::TextureOptions, ID3D11SamplerState>,
    vertices: Option<Buffer>,
    indices: Option<Buffer>,
    textures: HashMap<egui::TextureId, Texture>,
}

impl Renderer {
    pub(crate) fn new(gpu: Arc<Gpu>) -> Result<Self, GpuError> {
        let device = &gpu.device;
        unsafe {
            let mut vertex_shader = None;
            device
                .CreateVertexShader(VERTEX_SHADER, None, Some(&mut vertex_shader))
                .context("CreateVertexShader(egui)")?;
            let mut pixel_shader = None;
            device
                .CreatePixelShader(PIXEL_SHADER, None, Some(&mut pixel_shader))
                .context("CreatePixelShader(egui)")?;
            let element = |name, format, offset: usize| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: name,
                SemanticIndex: 0,
                Format: format,
                InputSlot: 0,
                AlignedByteOffset: offset as u32,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            };
            // epaint orders a vertex's fields differently in some builds.
            let elements = [
                element(
                    s!("POSITION"),
                    DXGI_FORMAT_R32G32_FLOAT,
                    std::mem::offset_of!(egui::epaint::Vertex, pos),
                ),
                element(
                    s!("TEXCOORD"),
                    DXGI_FORMAT_R32G32_FLOAT,
                    std::mem::offset_of!(egui::epaint::Vertex, uv),
                ),
                element(
                    s!("COLOR"),
                    DXGI_FORMAT_R8G8B8A8_UNORM,
                    std::mem::offset_of!(egui::epaint::Vertex, color),
                ),
            ];
            let mut layout = None;
            device
                .CreateInputLayout(&elements, VERTEX_SHADER, Some(&mut layout))
                .context("CreateInputLayout(egui)")?;
            let mut constants = None;
            device
                .CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: 16,
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut constants),
                )
                .context("CreateBuffer(egui constants)")?;
            let mut blend_description = D3D11_BLEND_DESC::default();
            blend_description.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                // egui's colors are premultiplied.
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                // What egui_glow uses, so the window's alpha composes correctly.
                SrcBlendAlpha: D3D11_BLEND_INV_DEST_ALPHA,
                DestBlendAlpha: D3D11_BLEND_ONE,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device
                .CreateBlendState(&blend_description, Some(&mut blend))
                .context("CreateBlendState(egui)")?;
            let mut rasterizer = None;
            device
                .CreateRasterizerState(
                    &D3D11_RASTERIZER_DESC {
                        FillMode: D3D11_FILL_SOLID,
                        // egui's meshes come in both windings.
                        CullMode: D3D11_CULL_NONE,
                        ScissorEnable: true.into(),
                        DepthClipEnable: true.into(),
                        ..Default::default()
                    },
                    Some(&mut rasterizer),
                )
                .context("CreateRasterizerState(egui)")?;
            Ok(Self {
                gpu: gpu.clone(),
                vertex_shader: vertex_shader.unwrap(),
                pixel_shader: pixel_shader.unwrap(),
                layout: layout.unwrap(),
                constants: constants.unwrap(),
                blend: blend.unwrap(),
                rasterizer: rasterizer.unwrap(),
                samplers: HashMap::new(),
                vertices: None,
                indices: None,
                textures: HashMap::new(),
            })
        }
    }

    /// Clears `view`, `size_px` pixels, to `clear` and draws `output` on it. Takes
    /// every texture change `output` carries, whether or not drawing succeeds.
    pub(crate) fn render(
        &mut self,
        context: &egui::Context,
        view: &ID3D11RenderTargetView,
        size_px: [u32; 2],
        clear: [f32; 4],
        output: &mut egui::FullOutput,
    ) -> Result<(), GpuError> {
        let primitives =
            context.tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point);
        let mut delta = std::mem::take(&mut output.textures_delta);
        let gpu = self.gpu.clone();
        let _lock = gpu.lock();
        let result = (|| {
            for (id, deltas) in &delta.set {
                for image in deltas {
                    self.set_texture(*id, image)?;
                }
            }
            self.draw(view, size_px, output.pixels_per_point, clear, &primitives)
        })();
        for id in &delta.free {
            self.textures.remove(id);
        }
        // Handled, applied or not: a failed frame's device is lost anyway.
        delta.clear();
        // Lets go of the target view, which a resize needs released, and leaves
        // the shared context as the next user expects to find it.
        unsafe { gpu.context.ClearState() };
        result
    }

    fn draw(
        &mut self,
        view: &ID3D11RenderTargetView,
        size_px: [u32; 2],
        pixels_per_point: f32,
        clear: [f32; 4],
        primitives: &[egui::ClippedPrimitive],
    ) -> Result<(), GpuError> {
        let context = self.gpu.context.clone();
        unsafe {
            context.ClearState();
            context.ClearRenderTargetView(view, &clear);
        }
        let meshes: Vec<(egui::Rect, &egui::Mesh)> = primitives
            .iter()
            .filter_map(|primitive| match &primitive.primitive {
                egui::epaint::Primitive::Mesh(mesh)
                    if !mesh.indices.is_empty() && self.textures.contains_key(&mesh.texture_id) =>
                {
                    Some((primitive.clip_rect, mesh))
                }
                _ => None,
            })
            .collect();
        if meshes.is_empty() {
            return Ok(());
        }
        let vertex_count: usize = meshes.iter().map(|(_, mesh)| mesh.vertices.len()).sum();
        let index_count: usize = meshes.iter().map(|(_, mesh)| mesh.indices.len()).sum();
        let vertices = Self::fill(
            &self.gpu,
            &mut self.vertices,
            D3D11_BIND_VERTEX_BUFFER,
            vertex_count * size_of::<egui::epaint::Vertex>(),
            meshes.iter().map(|(_, mesh)| as_bytes(&mesh.vertices)),
        )?;
        let indices = Self::fill(
            &self.gpu,
            &mut self.indices,
            D3D11_BIND_INDEX_BUFFER,
            index_count * size_of::<u32>(),
            meshes.iter().map(|(_, mesh)| as_bytes(&mesh.indices)),
        )?;
        let screen = [
            size_px[0] as f32 / pixels_per_point,
            size_px[1] as f32 / pixels_per_point,
            0.0,
            0.0,
        ];
        unsafe {
            context.UpdateSubresource(
                &self.constants,
                0,
                None,
                screen.as_ptr().cast(),
                0,
                0,
            );
            context.IASetInputLayout(&self.layout);
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            let stride = size_of::<egui::epaint::Vertex>() as u32;
            context.IASetVertexBuffers(0, 1, Some(&Some(vertices)), Some(&stride), Some(&0));
            context.IASetIndexBuffer(&indices, DXGI_FORMAT_R32_UINT, 0);
            context.VSSetShader(&self.vertex_shader, None);
            context.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            context.PSSetShader(&self.pixel_shader, None);
            context.RSSetState(&self.rasterizer);
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: size_px[0] as f32,
                Height: size_px[1] as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            context.OMSetBlendState(&self.blend, None, u32::MAX);
            context.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
        }
        let (mut first_index, mut first_vertex) = (0u32, 0i32);
        for (clip, mesh) in meshes {
            let texture = &self.textures[&mesh.texture_id];
            let (view, options) = (texture.view.clone(), texture.options);
            let sampler = self.sampler(options)?;
            let scissor = scissor(size_px, pixels_per_point, clip);
            if scissor.right > scissor.left && scissor.bottom > scissor.top {
                unsafe {
                    context.RSSetScissorRects(Some(&[scissor]));
                    context.PSSetShaderResources(0, Some(&[Some(view)]));
                    context.PSSetSamplers(0, Some(&[Some(sampler)]));
                    context.DrawIndexed(mesh.indices.len() as u32, first_index, first_vertex);
                }
            }
            first_index += mesh.indices.len() as u32;
            first_vertex += mesh.vertices.len() as i32;
        }
        Ok(())
    }

    /// `slot`'s buffer, grown to hold `bytes` if needed, holding `parts` in turn.
    fn fill<'a>(
        gpu: &Gpu,
        slot: &mut Option<Buffer>,
        bind: D3D11_BIND_FLAG,
        bytes: usize,
        parts: impl Iterator<Item = &'a [u8]>,
    ) -> Result<ID3D11Buffer, GpuError> {
        if slot.as_ref().is_none_or(|buffer| buffer.capacity < bytes) {
            let capacity = bytes.next_power_of_two().max(64 * 1024);
            let mut buffer = None;
            unsafe {
                gpu.device.CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: capacity as u32,
                        Usage: D3D11_USAGE_DYNAMIC,
                        BindFlags: bind.0 as u32,
                        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut buffer),
                )
            }
            .context("CreateBuffer(egui mesh)")?;
            *slot = Some(Buffer {
                buffer: buffer.unwrap(),
                capacity,
            });
        }
        let buffer = slot.as_ref().unwrap().buffer.clone();
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            gpu.context
                .Map(&buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .context("Map(egui mesh)")?;
            let mut at = mapped.pData.cast::<u8>();
            for part in parts {
                std::ptr::copy_nonoverlapping(part.as_ptr(), at, part.len());
                at = at.add(part.len());
            }
            gpu.context.Unmap(&buffer, 0);
        }
        Ok(buffer)
    }

    fn sampler(&mut self, options: egui::TextureOptions) -> Result<ID3D11SamplerState, GpuError> {
        if let Some(sampler) = self.samplers.get(&options) {
            return Ok(sampler.clone());
        }
        let linear = |filter| matches!(filter, egui::TextureFilter::Linear);
        let filter = (if linear(options.minification) { 0x10 } else { 0 })
            | (if linear(options.magnification) { 0x4 } else { 0 })
            | (if options.mipmap_mode.is_some_and(linear) { 0x1 } else { 0 });
        let address = match options.wrap_mode {
            egui::TextureWrapMode::ClampToEdge => D3D11_TEXTURE_ADDRESS_CLAMP,
            egui::TextureWrapMode::Repeat => D3D11_TEXTURE_ADDRESS_WRAP,
            egui::TextureWrapMode::MirroredRepeat => D3D11_TEXTURE_ADDRESS_MIRROR,
        };
        let mut sampler = None;
        unsafe {
            self.gpu.device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER(filter),
                    AddressU: address,
                    AddressV: address,
                    AddressW: address,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MinLOD: 0.0,
                    MaxLOD: if options.mipmap_mode.is_some() {
                        f32::MAX
                    } else {
                        0.0
                    },
                    ..Default::default()
                },
                Some(&mut sampler),
            )
        }
        .context("CreateSamplerState(egui)")?;
        let sampler = sampler.unwrap();
        self.samplers.insert(options, sampler.clone());
        Ok(sampler)
    }

    fn set_texture(
        &mut self,
        id: egui::TextureId,
        delta: &egui::epaint::ImageDelta,
    ) -> Result<(), GpuError> {
        #[allow(unreachable_patterns)]
        let image = match &delta.image {
            egui::ImageData::Color(image) => image,
            _ => return Ok(()),
        };
        let [width, height] = image.size;
        let data = as_bytes(&image.pixels);
        let mipmaps = delta.options.mipmap_mode.is_some();
        let device = &self.gpu.device;
        let context = &self.gpu.context;
        if let Some([x, y]) = delta.pos {
            let Some(texture) = self.textures.get_mut(&id) else {
                return Ok(());
            };
            texture.options = delta.options;
            unsafe {
                context.UpdateSubresource(
                    &texture.texture,
                    0,
                    Some(&D3D11_BOX {
                        left: x as u32,
                        top: y as u32,
                        front: 0,
                        right: (x + width) as u32,
                        bottom: (y + height) as u32,
                        back: 1,
                    }),
                    data.as_ptr().cast(),
                    (width * 4) as u32,
                    0,
                );
                if mipmaps {
                    context.GenerateMips(&texture.view);
                }
            }
            return Ok(());
        }
        let description = D3D11_TEXTURE2D_DESC {
            Width: width as u32,
            Height: height as u32,
            // A full chain to generate, or the image alone.
            MipLevels: if mipmaps { 0 } else { 1 },
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: if mipmaps {
                (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32
            } else {
                D3D11_BIND_SHADER_RESOURCE.0 as u32
            },
            CPUAccessFlags: 0,
            MiscFlags: if mipmaps {
                D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32
            } else {
                0
            },
        };
        let initial = D3D11_SUBRESOURCE_DATA {
            pSysMem: data.as_ptr().cast(),
            SysMemPitch: (width * 4) as u32,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        let mut view = None;
        unsafe {
            device
                .CreateTexture2D(
                    &description,
                    (!mipmaps).then_some(&initial as *const _),
                    Some(&mut texture),
                )
                .context("CreateTexture2D(egui)")?;
            let texture = texture.as_ref().unwrap();
            device
                .CreateShaderResourceView(texture, None, Some(&mut view))
                .context("CreateShaderResourceView(egui)")?;
            if mipmaps {
                context.UpdateSubresource(texture, 0, None, initial.pSysMem, initial.SysMemPitch, 0);
                context.GenerateMips(view.as_ref().unwrap());
            }
        }
        self.textures.insert(
            id,
            Texture {
                texture: texture.unwrap(),
                view: view.unwrap(),
                options: delta.options,
            },
        );
        Ok(())
    }
}

/// `clip`, in points, as a scissor rectangle in the target's pixels, rounded and
/// clamped the way egui_glow does it.
fn scissor(size_px: [u32; 2], pixels_per_point: f32, clip: egui::Rect) -> RECT {
    let [width, height] = size_px.map(|side| side as i32);
    let round = |value: f32| (value * pixels_per_point).round() as i32;
    let left = round(clip.min.x).clamp(0, width);
    let top = round(clip.min.y).clamp(0, height);
    RECT {
        left,
        top,
        right: round(clip.max.x).clamp(left, width),
        bottom: round(clip.max.y).clamp(top, height),
    }
}

fn as_bytes<T: Copy>(items: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(items.as_ptr().cast(), std::mem::size_of_val(items)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_rectangles_round_and_clamp_like_egui_glow() {
        let clip = egui::Rect::from_min_max(egui::pos2(-3.0, 1.26), egui::pos2(50.2, 900.0));
        let rect = scissor([100, 40], 2.0, clip);
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (0, 3, 100, 40)
        );
        let outside = egui::Rect::from_min_max(egui::pos2(80.0, 0.0), egui::pos2(90.0, 10.0));
        let rect = scissor([100, 40], 2.0, outside);
        assert_eq!(rect.left, rect.right, "a clip past the edge is empty");
    }
}
