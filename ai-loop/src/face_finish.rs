use crate::animeface::{AnimeFace, Face, Rect};
use image::{RgbImage, imageops};
use std::path::Path;

fn mid(r: Rect) -> (f32,f32) { (r.x as f32+r.w as f32*0.5, r.y as f32+r.h as f32*0.5) }
fn lum(v: &[u8]) -> f32 { 0.2126*v[0] as f32+0.7152*v[1] as f32+0.0722*v[2] as f32 }
fn high(x: &RgbImage) -> Vec<f32> {
    let b=imageops::blur(x,2.2);
    x.as_raw().chunks_exact(3).zip(b.as_raw().chunks_exact(3)).map(|(a,b)| lum(a)-lum(b)).collect()
}
#[derive(Clone)]
struct Patch { x:i32,y:i32,r:i32, ref_vals:Vec<f32> }
fn patch(reference:&[f32],w:usize,h:usize,c:(f32,f32),r:i32,margin:i32) -> Option<Patch> {
    let (x,y)=(c.0.round() as i32,c.1.round() as i32);
    if x-r-margin<0 || y-r-margin<0 || x+r+margin>=w as i32 || y+r+margin>=h as i32 {return None}
    let mut v=Vec::new();
    for dy in -r..=r { for dx in -r..=r { v.push(reference[(y+dy) as usize*w+(x+dx) as usize]); } }
    let mean=v.iter().sum::<f32>()/v.len() as f32;
    v.iter_mut().for_each(|f| *f-=mean);
    let energy=v.iter().map(|v|v*v).sum::<f32>().sqrt();
    if energy < 2.0*(v.len() as f32).sqrt() {return None}
    v.iter_mut().for_each(|f| *f/=energy);
    Some(Patch{x,y,r,ref_vals:v})
}
fn match_patch(p:&Patch, frame:&[f32],w:usize,range:i32) -> Option<(i32,i32,f32)> {
    let mut best=(0i32,0i32,0.43f32);
    for y in -range..=range { for x in -range..=range {
        let (mut sum,mut sq,mut dot)=(0.,0.,0.);
        let mut i=0;
        for dy in -p.r..=p.r { for dx in -p.r..=p.r {
            let v=frame[(p.y+y+dy) as usize*w+(p.x+x+dx) as usize];
            sum+=v; sq+=v*v; dot+=v*p.ref_vals[i]; i+=1;
        }}
        let z=(sq-sum*sum/i as f32).max(1.).sqrt();
        let s=dot/z - 0.002*((x*x+y*y) as f32);
        if s>best.2 {best=(x,y,s)}
    }}
    (best.0.abs()<range && best.1.abs()<range && best.2>0.43).then_some(best)
}
fn ellipse(x:f32,y:f32,c:(f32,f32),rx:f32,ry:f32)->f32 {
    let s=(((x-c.0)/rx.max(1.)).powi(2)+((y-c.1)/ry.max(1.)).powi(2)).sqrt();
    ((1.-s)/0.26).clamp(0.,1.)
}
fn single_face(model:&AnimeFace,im:&RgbImage)->Option<Face>{
    let bgra:Vec<u8>=im.as_raw().chunks_exact(3).flat_map(|p|[p[2],p[1],p[0],255]).collect();
    let (w,h)=im.dimensions();let faces=model.detect(&bgra,w as usize,h as usize);
    let mut faces=faces.into_iter().filter(|f|f.eyes.iter().all(|r|r.w>=5 && r.h>=4)
        && f.eyes[0].x<f.eyes[1].x && f.mouth.w>=4 && f.mouth.y>=f.eyes[0].y);
    let f=faces.next()?;
    if faces.next().is_some(){None}else{Some(f)}
}
pub fn finish(frames:&mut [Vec<u8>],source:&RgbImage,guide:&[RgbImage],w:usize,h:usize,model_path:&Path)->Option<(usize,usize)> {
    if frames.len()<3 || guide.len()<frames.len() || guide.iter().any(|g| g.dimensions()!=(w as u32,h as u32)) || w<64 || h<64 || frames.iter().any(|f| f.len()!=w*h*3){return None}
    let cg=imageops::resize(source,w as u32,h as u32,imageops::FilterType::CatmullRom);
    let face=single_face(&AnimeFace::load(model_path).ok()?,&cg)?;
    let (a,b,n,m)=(mid(face.eyes[0]),mid(face.eyes[1]),mid(face.nose),mid(face.mouth));
    let span=b.0-a.0; if span<12. || span>w as f32*0.65 {return None}
    let d=span*0.19;let r=(span*0.13).round().clamp(3.,8.) as i32;
    let range=(span*0.16).round().clamp(3.,7.) as i32;
    let ref_frame=RgbImage::from_raw(w as u32,h as u32,frames[0].clone())?;
    let ref_hi=high(&ref_frame);
    let anchors=[(a.0-d,a.1-d),(b.0+d,b.1-d),(a.0-d,a.1+d),(b.0+d,b.1+d),
        (n.0,n.1),(n.0,n.1-d),(m.0-d*1.5,m.1),(m.0+d*1.5,m.1)]
        .into_iter().filter_map(|c|patch(&ref_hi,w,h,c,r,range)).collect::<Vec<_>>();
    if anchors.len()<3{return None}
    let alpha:Vec<f32>=(0..w*h).map(|i|{
        let (x,y)=((i%w) as f32,(i/w) as f32);
        ellipse(x,y,a,face.eyes[0].w as f32*0.76,face.eyes[0].h as f32*0.89)
        .max(ellipse(x,y,b,face.eyes[1].w as f32*0.76,face.eyes[1].h as f32*0.89))
        .max(ellipse(x,y,m,(face.mouth.w as f32*0.85).max(span*0.18),(face.mouth.h as f32*0.9).max(span*0.13)))
    }).collect();
    let guide_ref=high(&guide[0]);
    let guide_anchors=[(a.0-d,a.1-d),(b.0+d,b.1-d),(a.0-d,a.1+d),(b.0+d,b.1+d),
        (n.0,n.1),(n.0,n.1-d),(m.0-d*1.5,m.1),(m.0+d*1.5,m.1)]
        .into_iter().filter_map(|c|patch(&guide_ref,w,h,c,r,range)).collect::<Vec<_>>();
    let track=|patches:&[Patch],im:&RgbImage| {
        let feat=high(im);
        let mut hits:Vec<_>=patches.iter().filter_map(|p|match_patch(p,&feat,w,range)).collect();
        if hits.len()<3{return None}
        hits.sort_by_key(|r|r.0);
        let dx=hits[hits.len()/2].0;
        hits.sort_by_key(|r|r.1);
        let dy=hits[hits.len()/2].1;
        (hits.iter().filter(|r|(r.0-dx).abs()<=2 && (r.1-dy).abs()<=2).count()>=3).then_some((dx,dy))
    };
    let (count,mut aligned,mut moving)=(frames.len(),0,0);
    for (i,raw) in frames.iter_mut().enumerate() {
        let base=&guide[i];
        if base!=&guide[0] {moving+=1;}
        if i==0 {*raw=base.as_raw().clone();continue}
        let im=RgbImage::from_raw(w as u32,h as u32,raw.clone())?;
        // Keep the draft wherever either pose cannot be established.
        let (Some((ax,ay)),Some((gx,gy)))=(track(&anchors,&im),track(&guide_anchors,base)) else {
            *raw=base.as_raw().clone(); continue;
        };
        aligned+=1;
        let moved=RgbImage::from_fn(w as u32,h as u32,|x,y|{
            *im.get_pixel((x as i32+ax-gx).clamp(0,w as i32-1) as u32,(y as i32+ay-gy).clamp(0,h as i32-1) as u32)
        });
        let low=imageops::blur(&moved,9.);
        let low_base=imageops::blur(base,9.);
        let fade=((i.min(count-i) as f32)/2.).min(1.);
        raw.copy_from_slice(base.as_raw());
        for j in 0..w*h {
            let (x,y)=((j%w) as i32-gx,(j/w) as i32-gy);
            if x<0 || y<0 || x>=w as i32 || y>=h as i32 {continue}
            let k=alpha[y as usize*w+x as usize]*fade;
            if k<=0. {continue}
            let old=&base.as_raw()[j*3..j*3+3];
            let shift=0.88*(lum(&low.as_raw()[j*3..j*3+3])-lum(&low_base.as_raw()[j*3..j*3+3])).clamp(-75.,75.);
            for c in 0..3 {
                let v=(moved.as_raw()[j*3+c] as f32-shift).clamp(0.,255.);
                raw[j*3+c]=(old[c] as f32+(v-old[c] as f32)*k).round() as u8;
            }
        }
    }
    Some((aligned,moving))
}
