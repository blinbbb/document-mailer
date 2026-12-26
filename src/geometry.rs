//! Visible ink geometry of the same WordCraft display list used for PDF export.
use kurbo::{Affine, Rect, Shape};
use wordcraft_doc::Document;
use wordcraft_layout::{DocLayout, Placed, display::{Draw, DisplayOptions, page_layers}};
use wordcraft_fonts::math::glyph_bounds;

#[derive(Clone, Debug)]
pub struct PageLayout {
    pub pages: Vec<PageGeometry>,
}

/// Rectangles in normalized page coordinates, not raster pixels; survive zoom and DPI.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Zone { pub page: usize, pub x0: f32, pub y0: f32, pub x1: f32, pub y1: f32 }
impl Zone {
    pub fn new(page: usize, a: [f32; 2], b: [f32; 2]) -> Self {
        Self { page, x0:a[0].min(b[0]).clamp(0.0,1.0), y0:a[1].min(b[1]).clamp(0.0,1.0),
            x1:a[0].max(b[0]).clamp(0.0,1.0), y1:a[1].max(b[1]).clamp(0.0,1.0) }
    }
    pub fn valid(self) -> bool {
        [self.x0,self.y0,self.x1,self.y1].iter().all(|v|v.is_finite() && (0.0..=1.0).contains(v))
            && self.x1-self.x0 > 0.001 && self.y1-self.y0 > 0.0005
    }
    pub fn overlap(self, other: Self) -> f32 {
        if self.page != other.page { return 0.0; }
        (self.x1.min(other.x1)-self.x0.max(other.x0)).max(0.0)
         * (self.y1.min(other.y1)-self.y0.max(other.y0)).max(0.0)
    }
}
#[derive(Clone, Debug, Default)]
pub struct PageGeometry {
    pub text: Vec<Zone>,
    pub objects: Vec<Zone>,
    /// A font/glyph identity parallel to the visible text boxes; precise matching ignores
    /// unchanged decoration, but not a new character occupying previously empty space.
    pub text_ids: Vec<Option<(u32,u32)>>,
}


/// Rendered body ink only: header/footer designs (including the signature underneath a seal)
/// are not incoming text from above. Read individual glyph outlines rather than line metrics;
/// an ascender/descender allowance, blank glyph or transparent text cannot enter a zone.
pub fn geometry(doc: &Document, layout: &DocLayout) -> PageLayout {
    let opts=DisplayOptions { marks:false, dim_header:false, dim_body:false, markup:false, placeholders:false, ..Default::default() };
    let pages=layout.pages.iter().enumerate().map(|(index,page)| {
        let mut out=PageGeometry::default();
        let [_, (_, body)]=page_layers(doc,page,&opts);
        let clip=Rect::new(0.0,0.0,f64::from(page.w),f64::from(page.h));
        visit_ink(&body,Affine::IDENTITY,clip,index,(page.w,page.h),&mut out);
        let zone=|x:f32,y:f32,w:f32,h:f32| Zone::new(index,[x/page.w,y/page.h],[(x+w)/page.w,(y+h)/page.h]);
        for item in page.items.iter().chain(&page.header).chain(&page.footer) {
            match item {
                Placed::Image { rect, spin, .. } | Placed::Shape { rect, spin, .. } | Placed::Graphic { rect, spin, .. } => {
                    let r=spin.bounds(*rect);
                    let z=zone(r.x,r.y,r.w,r.h);
                    if z.valid() && z.x1-z.x0<0.95 && z.y1-z.y0<0.85 && (z.x1-z.x0)*(z.y1-z.y0)<0.45 { out.objects.push(z); }
                }
                Placed::Rule { x0,y0,x1,y1,.. } if (x1-x0).abs()>15.0 && (y1-y0).abs()<3.0 => {
                    let z=zone(x0.min(*x1),y0.min(*y1)-1.5,(x1-x0).abs(),(y1-y0).abs()+3.0);
                    if z.valid() { out.objects.push(z); }
                }
                _ => {}
            }
        }
        out
    }).collect();
    PageLayout { pages }
}

fn intersection(a:Rect,b:Rect)->Rect {
    // Do not reorder negative extents: they represent disjoint rectangles.
    Rect::new(a.x0.max(b.x0),a.y0.max(b.y0),a.x1.min(b.x1),a.y1.min(b.y1))
}
fn record(rect:Rect, transform:Affine, clip:Rect, index:usize, size:(f32,f32), id:Option<(u32,u32)>, out:&mut PageGeometry) {
    let r=intersection(transform.transform_rect_bbox(rect),clip);
    if !(r.x1>r.x0 && r.y1>r.y0) { return; }
    let z=Zone::new(index,[r.x0 as f32/size.0,r.y0 as f32/size.1],[r.x1 as f32/size.0,r.y1 as f32/size.1]);
    if z.valid() { out.text.push(z); out.text_ids.push(id); }
}
fn visit_ink(draws:&[Draw], transform:Affine, clip:Rect, index:usize, size:(f32,f32), out:&mut PageGeometry) {
    if !(clip.x1>clip.x0 && clip.y1>clip.y0) { return; }
    for draw in draws {
        match draw {
            Draw::Glyphs { face, size:font_size, glyphs, alpha, synth_bold, synth_italic, x_scale, .. } if *alpha>0.0 => {
                let k=f64::from(*font_size)/face.units_per_em().max(1.0);
                let scale=if x_scale.is_finite() && *x_scale>0.0 { f64::from(*x_scale) } else { 1.0 };
                let italic=if *synth_italic { 0.21 } else { 0.0 };
                let grow=if *synth_bold { f64::from(*font_size)*0.015 } else { 0.0 };
                for &(gid,x,y) in glyphs {
                    let Some((x0,y0,x1,y1))=glyph_bounds(face.get(),gid) else { continue };
                    // Font units are y-up; positioned glyphs use their baseline in page points.
                    let t=Affine::new([k*scale,0.0,-k*scale*italic,k,f64::from(x),f64::from(y)]);
                    let r=t.transform_rect_bbox(Rect::new(f64::from(x0),-f64::from(y1),f64::from(x1),-f64::from(y0)));
                    let r=Rect::new(r.x0-grow,r.y0-grow,r.x1+grow,r.y1+grow);
                    record(r,transform,clip,index,size,Some((face.id(),gid)),out);
                }
            }
            Draw::Art { path, alpha, .. } if *alpha>0.0 => {
                if !path.elements().is_empty() { record(path.bounding_box(),transform,clip,index,size,None,out); }
            }
            Draw::Figure { draws, .. } => visit_ink(draws,transform,clip,index,size,out),
            Draw::Turned { x,y,turn,items } => visit_ink(items,transform*Affine::new(Draw::turn_matrix(*turn,*x,*y).map(f64::from)),clip,index,size,out),
            Draw::Rotated { cx,cy,spin,items } => visit_ink(items,transform*Affine::new(spin.matrix(*cx,*cy).map(f64::from)),clip,index,size,out),
            Draw::Clip { rect,items } => {
                let r=transform.transform_rect_bbox(Rect::new(f64::from(rect.x),f64::from(rect.y),f64::from(rect.right()),f64::from(rect.bottom())));
                visit_ink(items,transform,intersection(clip,r),index,size,out);
            }
            _ => {}
        }
    }
}

/// Only new/moved visible body glyphs may collide with a hand-drawn zone. Keep existing
/// fixed text that already grazed a zone's lower boundary out of the review queue.
pub fn manual_collision(old:&PageGeometry,new:&PageGeometry,z:Zone)->bool {
    let eps=0.0007; // sub-point rounding of the output coordinates, not a row-height allowance
    new.text.iter().enumerate().any(|(i,&t)| {
        let width=(t.x1.min(z.x1)-t.x0.max(z.x0)).max(0.0);
        let height=(t.y1.min(z.y1)-t.y0.max(z.y0)).max(0.0);
        if width<0.00055 || height<0.00065 || width*height<0.0000015 { return false; }
        !old.text.iter().enumerate().any(|(j,prior)| {
            let same=match (new.text_ids.get(i).copied().flatten(),old.text_ids.get(j).copied().flatten()) {
                (Some(a),Some(b)) => a==b,
                (None,None) => true,
                _ => false,
            };
            same && (t.x0-prior.x0).abs()<eps && (t.y0-prior.y0).abs()<eps && (t.x1-prior.x1).abs()<eps && (t.y1-prior.y1).abs()<eps
        })
    })
}
