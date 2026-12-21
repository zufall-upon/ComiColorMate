//! Narrow evidence gate for a visible directional stream on a face crop.
use image::{RgbImage,imageops::{resize,FilterType}};
#[derive(Clone,Copy)]
struct Axis { c:[f32;2], v:[f32;2], length:f32, low:f32, high:f32, thin:f32, width:f32, fill:f32, bounded:bool, tinted:bool }
fn dot(a:[f32;2],b:[f32;2])->f32 { a[0]*b[0]+a[1]*b[1] }
fn sub(a:[f32;2],b:[f32;2])->[f32;2] { [a[0]-b[0],a[1]-b[1]] }
fn add(a:[f32;2],v:[f32;2],t:f32)->[f32;2] { [a[0]+v[0]*t,a[1]+v[1]*t] }
fn components(mut m:Vec<bool>,w:usize,h:usize,min:usize,max:usize)->Vec<Axis> {
    let mut out=Vec::new();
    let mut q=Vec::new();
    for k in 0..m.len(){
        if !m[k] {continue}
        m[k]=false; q.clear(); q.push(k);
        let mut i=0;
        while i<q.len() {
            let k=q[i]; i+=1;
            let (x,y)=(k%w,k/w);
            let mut push=|j:usize|{if m[j] {m[j]=false;q.push(j);}};
            if x>0 {push(k-1)} if x+1<w {push(k+1)} if y>0 {push(k-w)} if y+1<h {push(k+w)}
        }
        if !(min..=max).contains(&q.len()) {continue}
        let pt=|k|[(k%w) as f32,(k/w) as f32];
        let n=q.len() as f32;
        let c=q.iter().fold([0.,0.],|s,&k|{let a=pt(k);[s[0]+a[0]/n,s[1]+a[1]/n]});
        let [xx,yy,xy]=q.iter().fold([0.,0.,0.],|s,&k|{let [x,y]=sub(pt(k),c);[s[0]+x*x,s[1]+y*y,s[2]+x*y]});
        let theta=(2.*xy).atan2(xx-yy)/2.;
        let v=[theta.cos(),theta.sin()];
        let perp=[-v[1],v[0]];
        let (a,b,low,high)=q.iter().fold((0f32,0f32,f32::MAX,f32::MIN),|(a,b,lo,hi),&k|{
            let p=sub(pt(k),c);let s=dot(p,v);let t=dot(p,perp);(a+s*s,b+t*t,lo.min(s),hi.max(s))});
        let (l,r)=q.iter().map(|&k|dot(sub(pt(k),c),perp)).fold((f32::MAX,f32::MIN),|(lo,hi),t|(lo.min(t),hi.max(t)));
        let width=r-l;
        let bounded=q.iter().all(|&k|k%w>2 && k%w+3<w && k/w>2 && k/w+3<h);
        out.push(Axis {c,v,length:high-low,low,high,thin:(a/b.max(0.01)).sqrt(),width,
            fill:n/((high-low+1.)*(width+1.)),bounded,tinted:false});

    }
    out
}
pub struct Receiver {x0:f32,y0:f32,x1:f32,y1:f32}
fn red(p:&[u8])->bool { let (r,g,b)=(p[0] as i32,p[1] as i32,p[2] as i32);r>=95&&r-g>=45&&r-b>=40 }
pub fn detect(input:&RgbImage)->Option<Receiver>{
    let k=(352. / input.width().max(input.height()).max(1) as f32).min(1.);
    let (w,h)=((input.width() as f32*k).round() as usize,(input.height() as f32*k).round() as usize);
    if w<64||h<64{return None}
    let im=resize(input,w as u32,h as u32,FilterType::CatmullRom);
    let mut warm=Vec::with_capacity(w*h); let mut liquid=Vec::with_capacity(w*h); let mut dark=Vec::with_capacity(w*h); let mut tinted=Vec::with_capacity(w*h);
    for p in im.pixels(){
        let [r,g,b]=p.0.map(i32::from);
        let warm_base=(58..=246).contains(&r)&&(8..=105).contains(&(r-g))&&(4..=92).contains(&(g-b))
            &&(18..=155).contains(&(r-b))&&r-g<=2*(g-b)+34;
        // Pink and deeper red are candidate colors, never positive evidence alone.
        let rosy=(55..=250).contains(&r)&&(15..=150).contains(&(r-g))&&(12..=150).contains(&(r-b))
             &&(-32..=45).contains(&(g-b));
        warm.push(warm_base); tinted.push(rosy&&!warm_base);
        let hi=r.max(g).max(b); let lo=r.min(g).min(b);
        dark.push(hi<=52&&hi-lo<=22);
        liquid.push(r>=85&&(19..=96).contains(&(g.max(b)-r)));
    }
    let mut shafts=components(warm,w,h,40,4200);
    shafts.extend(components(tinted,w,h,40,4200).into_iter().map(|mut s|{s.tinted=true;s}));
    // Black ink must form an isolated solid shape with contrast on both sides;
    // a page border, dark field or a thin line cannot be a source.
    let level=|p:[f32;2]|->Option<i32>{
        let (x,y)=(p[0].round() as isize,p[1].round() as isize);
        if x<0||y<0||x>=w as isize||y>=h as isize{return None}
        im.get_pixel(x as u32,y as u32).0.into_iter().max().map(i32::from)
    };
    shafts.extend(components(dark,w,h,44,4200).into_iter().filter(|s|{
        if !s.bounded||!(6. ..=54.).contains(&s.width)||s.fill<0.40{return false}
        let side=[-s.v[1],s.v[0]];
        [0.30,0.47,0.65].into_iter().filter(|&t|{
            let pos=add(s.c,s.v,s.low+t*s.length);
            let Some(c)=level(pos) else{return false};
            c<=52&&[-1.,1.].into_iter().all(|sign|level(add(pos,side,sign*0.72*s.width)).is_some_and(|l|l-c>=38))
        }).count()>=2
    }));
    let streams=components(liquid,w,h,24,3000);
    let mut result=None;
    for s in shafts.into_iter().filter(|s| (12. ..=110.).contains(&s.length)&&s.thin>=1.5){
        for j in streams.iter().filter(|j|j.length>=22.&&j.thin>=2.2&&dot(s.v,j.v).abs()>=0.73){
            let sv=if dot(sub(j.c,s.c),s.v)>=0. {s.v} else {[-s.v[0],-s.v[1]]};
            let forward=dot(sv,s.v)>0.;
            let end=if forward {s.high} else {-s.low};
            let src=add(s.c,sv,end);
            let u=if dot(sub(j.c,src),j.v)>=0. {j.v} else {[-j.v[0],-j.v[1]]};
            let start=if dot(u,j.v)>0. {j.low} else {-j.high};
            let delta=sub(add(j.c,u,start),src);
            if dot(delta,delta)>16.*16.||dot(delta,sv)< -9.||dot(sub(j.c,src),sv)<12.{continue}
            // A red receiving region must be next to the stream; arbitrary red elsewhere is not selected.
            let (mut x0,mut y0,mut x1,mut y1,mut n)=(w,h,0,0,0);
            let normal=[-u[1],u[0]];
            for (x,y,p) in im.enumerate_pixels(){
                if !red(&p.0){continue}
                let d=sub([x as f32,y as f32],src);
                let along=dot(d,u);
                if along<j.length*0.35||along>j.length+55.||dot(d,normal).abs()>29.{continue}
                let (x,y)=(x as usize,y as usize);
                (x0,y0,x1,y1,n)=(x0.min(x),y0.min(y),x1.max(x),y1.max(y),n+1);
            }
            if n<18||x1-x0>86||y1-y0>78{continue}
            // A newly admitted rose/red blob is not a source unless it is
            // longer than the separate receiver; reject near-symmetric reversals.
            if s.tinted && s.length<(x1-x0).max(y1-y0) as f32*1.08{continue}
            if result.is_some(){return None}
            result=Some(Receiver{x0:x0.saturating_sub(10) as f32/w as f32,y0:y0.saturating_sub(10) as f32/h as f32,
               x1:(x1+12).min(w) as f32/w as f32,y1:(y1+12).min(h) as f32/h as f32});
        }
    }
    result
}
impl Receiver{
    pub fn apply(&self,frames:&mut [Vec<u8>],guide:&[RgbImage],reference:&RgbImage,w:usize,h:usize)->usize{
        let reference=resize(reference,w as u32,h as u32,FilterType::CatmullRom);
        let mut n=0;
        for (frame,g) in frames.iter_mut().zip(guide){
            if g.dimensions()!=(w as u32,h as u32) {continue}
            for y in (self.y0*h as f32) as usize..((self.y1*h as f32).ceil() as usize).min(h){
                for x in (self.x0*w as f32) as usize..((self.x1*w as f32).ceil() as usize).min(w){
                    let offs=(y*w+x)*3;
                    let out=&mut frame[offs..offs+3];
                    let p=g.get_pixel(x as u32,y as u32).0;
                    let orig=reference.get_pixel(x as u32,y as u32).0;
                    if (red(out)||red(&p)||red(&orig))&&out!=p{
                        out.copy_from_slice(&p);n+=1;
                    }
                }
            }
        }
        n
    }
}
