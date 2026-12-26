//! Test-only CPU rendering of egui's actual tessellated meshes. Produces screenshots without a
//! desktop session or GPU on CI, using the same page textures, fonts and clip rects as the app.
use eframe::egui::{self, epaint::{ImageData, Primitive}, Color32, TextureId};
use std::{collections::HashMap, path::Path};

struct Texture { size: [usize; 2], pixels: Vec<Color32> }
#[derive(Default)]
pub struct Capture { textures: HashMap<TextureId, Texture> }

impl Capture {
    pub fn update(&mut self, delta: &egui::TexturesDelta) {
        for (id, patch) in &delta.set {
            let size = patch.image.size();
            let pixels = match &patch.image {
                ImageData::Color(image) => image.pixels.clone(),
                ImageData::Font(image) => image.srgba_pixels(None).collect(),
            };
            if let Some([x, y]) = patch.pos {
                if let Some(texture) = self.textures.get_mut(id) {
                    for row in 0..size[1] {
                        let offset = (y + row) * texture.size[0] + x;
                        if offset + size[0] <= texture.pixels.len() {
                            texture.pixels[offset..offset+size[0]].copy_from_slice(&pixels[row*size[0]..(row+1)*size[0]]);
                        }
                    }
                }
            } else { self.textures.insert(*id, Texture { size, pixels }); }
        }
    }

    pub fn free(&mut self, delta: &egui::TexturesDelta) {
        for id in &delta.free { self.textures.remove(id); }
    }

    pub fn save(&self, ctx: &egui::Context, output: &egui::FullOutput, size: [u32; 2], path: &Path) -> anyhow::Result<()> {
        let mut pixels = vec![255_u8; size[0] as usize * size[1] as usize * 4];
        let ppp = output.pixels_per_point;
        let edge = |a: egui::Pos2, b: egui::Pos2, c: egui::Pos2| (b.x-a.x)*(c.y-a.y)-(b.y-a.y)*(c.x-a.x);
        for clipped in ctx.tessellate(output.shapes.clone(), ppp) {
            let Primitive::Mesh(mesh) = clipped.primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            let clip = egui::Rect::from_min_max(clipped.clip_rect.min * ppp, clipped.clip_rect.max * ppp);
            for triangle in mesh.indices.chunks_exact(3) {
                let a = mesh.vertices[triangle[0] as usize]; let b = mesh.vertices[triangle[1] as usize]; let c = mesh.vertices[triangle[2] as usize];
                let a_pos = a.pos * ppp; let b_pos = b.pos * ppp; let c_pos = c.pos * ppp;
                let area = edge(a_pos, b_pos, c_pos);
                if area.abs() < 0.0001 { continue; }
                let min_x = a_pos.x.min(b_pos.x).min(c_pos.x).max(clip.min.x).floor().max(0.0) as u32;
                let max_x = a_pos.x.max(b_pos.x).max(c_pos.x).min(clip.max.x).ceil().min(size[0] as f32).max(0.0) as u32;
                let min_y = a_pos.y.min(b_pos.y).min(c_pos.y).max(clip.min.y).floor().max(0.0) as u32;
                let max_y = a_pos.y.max(b_pos.y).max(c_pos.y).min(clip.max.y).ceil().min(size[1] as f32).max(0.0) as u32;
                let colors = [a.color.to_array(), b.color.to_array(), c.color.to_array()];
                for y in min_y..max_y { for x in min_x..max_x {
                    let p = egui::pos2(x as f32+0.5, y as f32+0.5);
                    if !clip.contains(p) { continue; }
                    let w0 = edge(b_pos, c_pos, p)/area; let w1 = edge(c_pos, a_pos, p)/area; let w2 = 1.0-w0-w1;
                    if w0 < -0.0001 || w1 < -0.0001 || w2 < -0.0001 { continue; }
                    let u = a.uv.x*w0+b.uv.x*w1+c.uv.x*w2; let v = a.uv.y*w0+b.uv.y*w1+c.uv.y*w2;
                    let tx=(u*texture.size[0] as f32-0.5).clamp(0.0,(texture.size[0]-1) as f32);
                    let ty=(v*texture.size[1] as f32-0.5).clamp(0.0,(texture.size[1]-1) as f32);
                    let (x0,y0)=(tx.floor() as usize,ty.floor() as usize);
                    let (x1,y1)=((x0+1).min(texture.size[0]-1),(y0+1).min(texture.size[1]-1));
                    let (fx,fy)=(tx.fract(),ty.fract());
                    let texels=[texture.pixels[y0*texture.size[0]+x0].to_array(),
                        texture.pixels[y0*texture.size[0]+x1].to_array(),
                        texture.pixels[y1*texture.size[0]+x0].to_array(),
                        texture.pixels[y1*texture.size[0]+x1].to_array()];
                    let sample:[f32;4]=std::array::from_fn(|c|
                        (texels[0][c] as f32*(1.0-fx)+texels[1][c] as f32*fx)*(1.0-fy)
                        +(texels[2][c] as f32*(1.0-fx)+texels[3][c] as f32*fx)*fy);
                    let mut src = [0_f32; 4];
                    for channel in 0..4 {
                        src[channel] = (colors[0][channel] as f32*w0 + colors[1][channel] as f32*w1 + colors[2][channel] as f32*w2) * sample[channel] / 255.0;
                    }
                    let offset = (y as usize * size[0] as usize + x as usize)*4;
                    let inv = 1.0-src[3]/255.0;
                    for channel in 0..3 { pixels[offset+channel] = (src[channel] + pixels[offset+channel] as f32 * inv).clamp(0.0,255.0) as u8; }
                } }
            }
        }
        std::fs::create_dir_all(path.parent().unwrap_or_else(|| Path::new(".")))?;
        image::save_buffer(path, &pixels, size[0], size[1], image::ColorType::Rgba8)?;
        Ok(())
    }
}
